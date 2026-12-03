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
            XmodemRequest::Send(size) => (rfd::FileDialog::new().pick_file(), Some(size)),
            XmodemRequest::Receive => (rfd::FileDialog::new().set_file_name("received.bin").save_file(), None),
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

    pub(super) fn show_xmodem_progress(&mut self, ctx: &egui::Context, use_zh: bool) {
        let Some((id, transfer)) = self.active.as_ref().and_then(|id| self.xmodem.get(id).map(|transfer| (id, transfer))) else { return; };
        let mut cancel = false;
        egui::Window::new(if use_zh { "XMODEM 传输" } else { "XMODEM transfer" })
            .collapsible(false).anchor(egui::Align2::RIGHT_BOTTOM, [-16.0, -36.0]).show(ctx, |ui| {
                ui.label(&transfer.name);
                if let Some(total) = transfer.total.filter(|total| *total > 0) {
                    ui.add(egui::ProgressBar::new((transfer.transferred as f32 / total as f32).min(1.0))
                        .text(format!("{} / {total} bytes", transfer.transferred)));
                } else {
                    ui.label(format!("{} bytes", transfer.transferred));
                }
                cancel = ui.add_enabled(transfer.accepts_input(), egui::Button::new(if use_zh { "取消传输" } else { "Cancel transfer" })).clicked();
            });
        if cancel {
            let id = id.clone();
            if let Some(transfer) = self.xmodem.get_mut(&id) {
                let actions = transfer.protocol.cancel();
                self.apply_xmodem_actions(&id, actions);
            }
        }
    }
}
