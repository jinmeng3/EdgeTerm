use std::io;
use std::path::PathBuf;
use std::sync::mpsc::Sender;

use eframe::egui;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::NativeApp;
use crate::model::SessionKind;
use crate::native_xmodem::{Action, BlockSize, TransferError, Xmodem};
use crate::native_zmodem::ZmodemBridge;

pub(super) enum XmodemRequest {
    Send(BlockSize),
    Receive,
    Cancel,
}

pub(super) struct XmodemTransfer {
    pub(super) protocol: Xmodem,
    writer: Option<mpsc::UnboundedSender<Vec<u8>>>,
    result: Option<Result<u64, TransferError>>,
    generation: Uuid,
    transferred: u64,
    total: Option<u64>,
    name: String,
}

impl XmodemTransfer {
    pub(super) fn accepts_input(&self) -> bool {
        self.result.is_none()
    }
}

pub(super) struct XmodemWriteResult {
    id: String,
    generation: Uuid,
    result: crate::error::Result<()>,
}

impl NativeApp {
    pub(super) fn handle_xmodem_request(&mut self, request: XmodemRequest) {
        let Some(id) = self.active.clone() else { return; };
        if matches!(request, XmodemRequest::Cancel) {
            if let Some(transfer) = self.xmodem.get_mut(&id).filter(|transfer| transfer.accepts_input()) {
                let actions = transfer.protocol.cancel();
                self.apply_xmodem_actions(&id, actions);
            }
            return;
        }
        if !self.can_start_xmodem() { return; }
        let (path, send) = match request {
            XmodemRequest::Send(size) => (
                rfd::FileDialog::new()
                    .set_title("Select a file to send with XMODEM")
                    .add_filter("All files", &["*"])
                    .set_directory(".")
                    .pick_file(),
                Some(size),
            ),
            XmodemRequest::Receive => (
                rfd::FileDialog::new()
                    .set_title("Save received XMODEM file")
                    .add_filter("Binary files", &["bin"])
                    .set_directory(".")
                    .set_file_name("received.bin")
                    .save_file(),
                None,
            ),
            XmodemRequest::Cancel => unreachable!(),
        };
        let Some(path) = path else { return; };
        self.start_xmodem(id, path, send);
    }

    pub(super) fn can_start_xmodem(&self) -> bool {
        self.active.as_ref().is_some_and(|id| {
            !self.xmodem.contains_key(id)
                && !self.zmodem.get(id).is_some_and(ZmodemBridge::is_active)
                && self.terminals.get(id).is_some_and(|terminal| {
                    !terminal.tmux.is_active()
                        && !matches!(terminal.info.kind, SessionKind::Ftp | SessionKind::Sftp)
                        && terminal.status == "Connected"
                })
        })
    }

    fn start_xmodem(&mut self, id: String, path: PathBuf, send: Option<BlockSize>) {
        let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
        let protocol = match send {
            Some(size) => Xmodem::send(path, size),
            None => Xmodem::receive(path),
        };
        let protocol = match protocol {
            Ok(protocol) => protocol,
            Err(error) => {
                self.notice = Some(crate::native_app::NativeNotice::failure(format!("Could not start XMODEM: {error}")));
                return;
            }
        };
        let generation = Uuid::new_v4();
        let (writer, mut writes) = mpsc::unbounded_channel();
        let sender: Sender<XmodemWriteResult> = self.xmodem_tx.clone();
        let state = self.state.clone();
        let session = id.clone();
        self.runtime.spawn(async move {
            let result = async {
                while let Some(bytes) = writes.recv().await {
                    state.sessions.write_confirmed(&session, bytes).await?;
                }
                Ok(())
            }.await;
            let _ = sender.send(XmodemWriteResult { id: session, generation, result });
        });
        self.xmodem.insert(id.clone(), XmodemTransfer {
            protocol, writer: Some(writer), result: None, generation, transferred: 0, total: None, name,
        });
        let actions = self.xmodem.get_mut(&id).unwrap().protocol.tick();
        self.apply_xmodem_actions(&id, actions);
    }

    pub(super) fn poll_xmodem(&mut self) {
        while let Ok(write) = self.xmodem_rx.try_recv() {
            if self.xmodem.get(&write.id).is_none_or(|transfer| transfer.generation != write.generation) {
                continue;
            }
            let mut transfer = self.xmodem.remove(&write.id).unwrap();
            match write.result {
                Ok(()) => {
                    if let Some(result) = transfer.result.take() {
                        self.notice = Some(match result {
                            Ok(bytes) => crate::native_app::NativeNotice::success(format!("XMODEM transfer finished: {bytes} bytes")),
                            Err(error) => crate::native_app::NativeNotice::failure(format!("XMODEM: {error}")),
                        });
                    }
                }
                Err(error) => {
                    transfer.protocol.abandon(io::Error::other(error.to_string()));
                    self.notice = Some(crate::native_app::NativeNotice::failure(format!("XMODEM write failed: {error}")));
                }
            }
        }
        let actions: Vec<_> = self.xmodem.iter_mut().filter(|(_, transfer)| transfer.accepts_input())
            .filter_map(|(id, transfer)| {
                let actions = transfer.protocol.tick();
                (!actions.is_empty()).then(|| (id.clone(), actions))
            }).collect();
        for (id, actions) in actions { self.apply_xmodem_actions(&id, actions); }
    }

    pub(super) fn apply_xmodem_actions(&mut self, id: &str, actions: Vec<Action>) {
        for action in actions {
            let Some(transfer) = self.xmodem.get_mut(id) else { break; };
            match action {
                Action::WriteWire(bytes) => {
                    if let Some(writer) = &transfer.writer { let _ = writer.send(bytes); }
                }
                Action::Progress { transferred, total } => {
                    transfer.transferred = transferred;
                    transfer.total = total;
                }
                Action::Terminal(bytes) => self.handle_terminal_output(id, bytes),
                Action::Finished(result) => {
                    transfer.result = Some(result);
                    transfer.writer = None;
                }
            }
        }
    }

    pub(super) fn show_transfer_progress(&mut self, ctx: &egui::Context, use_zh: bool) {
        let mut transfers = self.xmodem.iter().map(|(id, transfer)| {
            (id.clone(), transfer.name.clone(), transfer.transferred, transfer.total, true, transfer.accepts_input())
        }).collect::<Vec<_>>();
        transfers.extend(self.zmodem_progress.iter().map(|(id, (name, transferred, total))| {
            (id.clone(), name.clone(), *transferred, Some(*total), false, true)
        }));
        if transfers.is_empty() { return; }
        transfers.sort_by(|left, right| left.0.cmp(&right.0));
        let mut cancel = None;
        let viewport = ctx.content_rect();
        let max_list_height = (viewport.height() * 0.62).min(320.0);
        egui::Window::new(if use_zh { "文件传输" } else { "File transfers" })
            .collapsible(false)
            .default_width((400.0_f32).min((viewport.width() - 32.0).max(180.0)))
            .max_width((viewport.width() - 32.0).max(180.0))
            .max_height(viewport.height() * 0.78)
            .anchor(egui::Align2::LEFT_BOTTOM, [16.0, -36.0])
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(max_list_height)
                    .show(ui, |ui| {
                        for (id, name, transferred, total, is_xmodem, can_cancel) in &transfers {
                            let session_name = self.terminals.get(id).map_or(id.as_str(), |terminal| terminal.info.name.as_str());
                            ui.group(|ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.strong(name);
                                    crate::native_panel_style::footer_row(ui, |ui| {
                                        if ui.add_enabled(*can_cancel, egui::Button::new(if use_zh { "取消传输" } else { "Cancel transfer" })).clicked() {
                                            cancel = Some((id.clone(), *is_xmodem));
                                        }
                                    });
                                });
                                ui.label(egui::RichText::new(session_name).small().weak());
                                let progress = total.filter(|total| *total > 0);
                                let bytes = progress.map_or_else(|| format_size(*transferred, use_zh), |total| {
                                    format!("{} / {}", format_size(*transferred, use_zh), format_size(total, use_zh))
                                });
                                if let Some(total) = progress {
                                    ui.add(egui::ProgressBar::new((*transferred as f32 / total as f32).min(1.0)).text(bytes));
                                } else {
                                    ui.label(bytes);
                                }
                            });
                        }
                    });
            });
        if let Some((id, is_xmodem)) = cancel {
            if is_xmodem {
                if let Some(transfer) = self.xmodem.get_mut(&id) {
                    let actions = transfer.protocol.cancel();
                    self.apply_xmodem_actions(&id, actions);
                }
            } else {
                self.cancel_zmodem(&id);
            }
        }
    }
}

fn format_size(bytes: u64, use_zh: bool) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 && use_zh { format!("{bytes} 字节") }
    else if unit == 0 { format!("{bytes} B") }
    else { format!("{value:.1} {}", UNITS[unit]) }
}
