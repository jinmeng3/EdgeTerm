use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

use eframe::egui::{self, Rect, Sense};
use tokio::runtime::Handle;

use crate::error::Result;
use crate::model::{DirListing, FileEntry};
use crate::native_file_service::{self as files, TransferDirection};
use crate::native_filer::{format_bytes, FileTypeahead};
use crate::native_panel_style::{self as chrome, Icon};
use crate::native_services::AppState;
use crate::session::TransferProgress;

#[derive(Default)]
pub(super) struct FtpWorkspace {
    remote: Browser,
    local: Browser,
    show_local: bool,
    transfer: Option<Transfer>,
    confirmation: Option<(TransferPlan, String, bool)>,
    confirmation_focus_cancel: bool,
    status: Option<std::result::Result<TransferName, String>>,
}

#[derive(Default)]
struct Browser {
    listing: Option<DirListing>,
    draft: String,
    selection: HashSet<usize>,
    anchor: Option<usize>,
    typeahead: FileTypeahead,
    pending: Option<Receiver<Result<DirListing>>>,
    error: Option<String>,
    edit: Option<Edit>,
    edit_focus: bool,
}

struct Transfer {
    name: TransferName,
    progress: tokio::sync::mpsc::UnboundedReceiver<TransferProgress>,
    done: Receiver<Result<()>>,
    current: TransferProgress,
}

struct TransferPlan {
    direction: TransferDirection,
    name: TransferName,
    target: String,
    entries: Vec<(String, String, bool)>,
}

enum TransferName {
    Entry(String),
    Batch(usize),
}

impl TransferName {
    fn display(&self, use_zh: bool) -> std::borrow::Cow<'_, str> {
        match self {
            Self::Entry(name) => name.as_str().into(),
            Self::Batch(count) if use_zh => format!("{count} 个项目").into(),
            Self::Batch(count) => format!("{count} items").into(),
        }
    }
}

enum Operation {
    Home,
    List(String),
    Mkdir(String),
    Rename(String, String),
    Delete(String, bool),
}

enum Edit {
    Folder(String),
    Rename(String, String),
    Delete(String, String, bool),
}

impl FtpWorkspace {
    pub(super) fn show(&mut self, ui: &mut egui::Ui, id: &str, protocol: &str, address: &str,
        state: &Arc<AppState>, runtime: &Handle, use_zh: bool) {
        let label = |en: &'static str, zh: &'static str| if use_zh { zh } else { en };
        for (browser, target) in [(&mut self.remote, Some(id)), (&mut self.local, None)] {
            browser.poll();
            if browser.listing.is_none() && browser.pending.is_none() && browser.error.is_none() {
                browser.run(runtime, state, target, Operation::Home);
            }
        }
        if let Some(transfer) = &mut self.transfer {
            while let Ok(progress) = transfer.progress.try_recv() { transfer.current = progress; }
            if let Ok(result) = transfer.done.try_recv() {
                let transfer = self.transfer.take().expect("completed transfer exists");
                self.status = Some(result.map(|()| transfer.name).map_err(|error| error.to_string()));
                self.local.refresh(runtime, state, None);
                self.remote.refresh(runtime, state, Some(id));
            }
        }
        let area = ui.available_rect_before_wrap();
        let footer_height = if self.transfer.is_some() { 52.0 } else { 32.0 };
        let body = area.with_max_y((area.bottom() - footer_height).max(area.top()));
        let busy = self.transfer.is_some() || self.confirmation.is_some();
        let available = !busy && self.remote.pending.is_none() && self.local.pending.is_none()
            && !self.remote.path().is_empty() && !self.local.path().is_empty()
            && self.local.path() != "This PC";
        let narrow = body.width() < 680.0;
        let border = ui.visuals().widgets.noninteractive.bg_stroke;
        if narrow {
            let switch = Rect::from_min_size(area.min, egui::vec2(area.width(), 30.0));
            ui.scope_builder(egui::UiBuilder::new().id_salt("ftp-browser-switch").max_rect(switch), |ui| {
                ui.horizontal_centered(|ui| {
                    let remote = ui.selectable_label(!self.show_local, label("Remote", "远程"));
                    if remote.clicked() { self.show_local = false; }
                    let local = ui.selectable_label(self.show_local, label("Local Computer", "本地计算机"));
                    if local.clicked() { self.show_local = true; }
                });
            });
            let content_bottom = (body.bottom() - 38.0).max(body.top());
            let pane = body.with_min_y((body.top() + 32.0).min(content_bottom)).with_max_y(content_bottom);
            let (browser, target, title, subtitle) = if self.show_local {
                (&mut self.local, None, label("Local Computer", "本地计算机"), label("This device", "此设备"))
            } else {
                (&mut self.remote, Some(id), protocol, address)
            };
            ui.scope_builder(egui::UiBuilder::new().id_salt(if target.is_some() { "ftp-remote-browser" } else { "ftp-local-browser" }).max_rect(pane.shrink(5.0)), |ui| {
                ui.set_clip_rect(pane);
                if let Some(operation) = browser.show(ui, title, subtitle, busy, target.is_some(), use_zh) {
                    browser.run(runtime, state, target, operation);
                }
            });
            let actions = Rect::from_min_max(egui::pos2(area.left(), content_bottom), egui::pos2(area.right(), body.bottom()));
            ui.scope_builder(egui::UiBuilder::new().id_salt("ftp-transfer-actions").max_rect(actions), |ui| {
                ui.horizontal_centered(|ui| {
                    if chrome::primary(ui, label("← Upload", "← 上传"), available && !self.local.selection.is_empty()).clicked() {
                        self.request_transfer(runtime, state, id, TransferDirection::Upload, use_zh);
                    }
                    if chrome::primary(ui, label("Download →", "下载 →"), available && !self.remote.selection.is_empty()).clicked() {
                        self.request_transfer(runtime, state, id, TransferDirection::Download, use_zh);
                    }
                });
            });
        } else {
            let rail_width = (body.width() * 0.22).clamp(0.0, 104.0);
            let center = body.center().x;
            let rail = body.with_min_x(center - rail_width / 2.0).with_max_x(center + rail_width / 2.0);
            let remote_rect = body.with_max_x(rail.left());
            let local_rect = body.with_min_x(rail.right());
            for (browser, target, rect, title, subtitle) in [
                (&mut self.remote, Some(id), remote_rect, protocol, address),
                (&mut self.local, None, local_rect, label("Local Computer", "本地计算机"), label("This device", "此设备")),
            ] {
                ui.scope_builder(egui::UiBuilder::new().id_salt(target.is_some()).max_rect(rect.shrink(5.0)), |ui| {
                    ui.set_clip_rect(rect);
                    if let Some(operation) = browser.show(ui, title, subtitle, busy, target.is_some(), use_zh) {
                        browser.run(runtime, state, target, operation);
                    }
                });
            }
            let actions = Rect::from_center_size(rail.center(), egui::vec2(rail.width().max(1.0), 65.0));
            ui.scope_builder(egui::UiBuilder::new().id_salt("transfer").max_rect(actions), |ui| {
                ui.set_clip_rect(rail);
                ui.vertical_centered(|ui| {
                    if chrome::primary(ui, label("← Upload", "← 上传"), available && !self.local.selection.is_empty()).clicked() {
                        self.request_transfer(runtime, state, id, TransferDirection::Upload, use_zh);
                    }
                    if chrome::primary(ui, label("Download →", "下载 →"), available && !self.remote.selection.is_empty()).clicked() {
                        self.request_transfer(runtime, state, id, TransferDirection::Download, use_zh);
                    }
                });
            });
            ui.painter().vline(rail.left(), rail.y_range(), border);
            ui.painter().vline(rail.right(), rail.y_range(), border);
        }
        ui.painter().hline(area.x_range(), body.bottom(), border);
        let footer = area.with_min_y(body.bottom()).shrink(6.0);
        ui.scope_builder(egui::UiBuilder::new().id_salt("status").max_rect(footer), |ui| {
            if let Some(transfer) = &self.transfer {
                let TransferProgress { transferred, total } = transfer.current;
                ui.label(format!("{} · {} / {}", transfer.name.display(use_zh), format_bytes(transferred), format_bytes(total)));
                let fraction = if total == 0 { 0.0 } else { transferred as f32 / total as f32 };
                ui.add(egui::ProgressBar::new(fraction).animate(total == 0));
            } else {
                match &self.status {
                    Some(Ok(name)) => ui.weak(format!("{} · {}", label("Complete", "已完成"), name.display(use_zh))),
                    Some(Err(error)) => ui.weak(format!("{} · {error}", label("Failed", "传输失败"))),
                    None => ui.weak(label(
                        "Select local items to upload or remote items to download.",
                        "选择本地项目上传，或选择远程项目下载。",
                    )),
                };
            }
        });
        if let Some((plan, message, merge)) = self.confirmation.take() {
            let dialog = egui::Modal::new(ui.make_persistent_id("ftp-transfer-confirmation")).show(ui.ctx(), |ui| {
                chrome::dialog_shell(ui);
                ui.set_width(ui.available_width().min(420.0));
                ui.heading(match plan.direction {
                    TransferDirection::Upload => label("Upload", "上传"),
                    TransferDirection::Download => label("Download", "下载"),
                });
                egui::ScrollArea::vertical().max_height(220.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.weak(label("Destination", "目标位置"));
                    ui.add(egui::Label::new(plan.target.as_str()).wrap());
                    ui.add_space(8.0);
                    ui.add(egui::Label::new(message.as_str()).wrap());
                });
                ui.add_space(8.0);
                chrome::footer_row(ui, |ui| {
                    let action_label = if merge {
                        label("Merge folders", "合并文件夹")
                    } else {
                        label("Replace files and merge folders", "替换文件并合并文件夹")
                    };
                    let action = if merge {
                        chrome::primary(ui, action_label, true)
                    } else {
                        chrome::danger_button(ui, action_label, true)
                    };
                    let cancel = chrome::secondary_button(ui, label("Cancel", "取消"), true);
                    if std::mem::take(&mut self.confirmation_focus_cancel) { cancel.request_focus(); }
                    let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
                    if cancel.clicked() || (cancel.has_focus() && enter) { Some(false) }
                    else if action.clicked() || (action.has_focus() && enter) { Some(true) }
                    else { None }
                }).inner
            });
            if dialog.inner == Some(true) {
                self.start_transfer(runtime, state, id, plan);
            } else if dialog.inner.is_none() && !dialog.should_close() {
                self.confirmation = Some((plan, message, merge));
            }
        }
    }

    fn request_transfer(&mut self, runtime: &Handle, state: &Arc<AppState>, id: &str, direction: TransferDirection, use_zh: bool) {
        let (source, destination) = match direction {
            TransferDirection::Upload => (&self.local, &self.remote),
            TransferDirection::Download => (&self.remote, &self.local),
        };
        let selected = source.entries().iter().enumerate().filter_map(|(index, entry)| source.selection.contains(&index).then_some(entry));
        let mut entries = Vec::with_capacity(source.selection.len());
        for entry in selected.clone() {
            let (local, remote) = match direction {
                TransferDirection::Upload => (entry.path.clone(), super::join_path(destination.path(), &entry.name)),
                TransferDirection::Download => {
                    let path = match crate::session::transfer::safe_local_child(Path::new(destination.path()), &entry.name) {
                        Ok(path) => path,
                        Err(error) => { self.status = Some(Err(error.to_string())); return; }
                    };
                    (path.to_string_lossy().into_owned(), entry.path.clone())
                }
            };
            entries.push((local, remote, entry.is_dir));
        }
        let Some(first) = selected.clone().next() else { return; };
        let name = if entries.len() == 1 { TransferName::Entry(first.name.clone()) } else { TransferName::Batch(entries.len()) };
        let local = matches!(direction, TransferDirection::Download);
        let existing = match files::transfer_collisions(selected, destination.entries(), local,
            local && cfg!(any(windows, target_os = "macos")), use_zh) {
            Ok(existing) => existing,
            Err(error) => { self.status = Some(Err(error.to_string())); return; }
        };
        let plan = TransferPlan { direction, name, target: destination.path().to_owned(), entries };
        if let Some((message, merge)) = files::replace_prompt(&existing, local, use_zh) {
            self.confirmation_focus_cancel = true;
            self.confirmation = Some((plan, message, merge));
        } else {
            self.start_transfer(runtime, state, id, plan);
        }
    }

    fn start_transfer(&mut self, runtime: &Handle, state: &Arc<AppState>, id: &str, plan: TransferPlan) {
        let TransferPlan { direction, name, entries, .. } = plan;
        let (sender, progress) = tokio::sync::mpsc::unbounded_channel();
        let (result, done) = mpsc::channel();
        let state = Arc::clone(state);
        let id = id.to_owned();
        runtime.spawn(async move {
            let outcome = files::transfer_batch(&state, &id, direction, entries, sender).await;
            let _ = result.send(outcome);
        });
        self.transfer = Some(Transfer { name, progress, done, current: TransferProgress { transferred: 0, total: 0 } });
        self.status = None;
    }
}

impl Browser {
    fn path(&self) -> &str { self.listing.as_ref().map_or("", |listing| &listing.path) }
    fn entries(&self) -> &[FileEntry] { self.listing.as_ref().map_or(&[], |listing| &listing.entries) }

    fn poll(&mut self) {
        let Some(result) = self.pending.as_ref().and_then(|pending| pending.try_recv().ok()) else { return; };
        self.pending = None;
        match result {
            Ok(listing) => {
                self.draft.clone_from(&listing.path);
                self.listing = Some(listing);
                self.selection.clear();
                self.anchor = None;
                self.typeahead.reset();
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn refresh(&mut self, runtime: &Handle, state: &Arc<AppState>, target: Option<&str>) {
        let operation = if self.path().is_empty() { Operation::Home } else { Operation::List(self.path().to_owned()) };
        self.run(runtime, state, target, operation);
    }

    fn run(&mut self, runtime: &Handle, state: &Arc<AppState>, target: Option<&str>, operation: Operation) {
        let (sender, pending) = mpsc::channel();
        self.pending = Some(pending);
        self.error = None;
        let target = target.map(str::to_owned);
        let state = Arc::clone(state);
        let path = self.path().to_owned();
        runtime.spawn(async move {
            let target = target.as_deref();
            let result = async {
                let path = match operation {
                    Operation::Home => files::home(&state, target).await?,
                    Operation::List(path) => path,
                    Operation::Mkdir(child) => { files::create_folder(&state, target, &child).await?; path }
                    Operation::Rename(from, to) => { files::rename(&state, target, &from, &to).await?; path }
                    Operation::Delete(pathname, is_dir) => { files::remove(&state, target, &pathname, is_dir).await?; path }
                };
                files::list(&state, target, &path).await
            }.await;
            let _ = sender.send(result);
        });
    }

    fn show(&mut self, ui: &mut egui::Ui, title: &str, subtitle: &str, transferring: bool,
        remote: bool, use_zh: bool) -> Option<Operation> {
        let label = |en: &'static str, zh: &'static str| if use_zh { zh } else { en };
        let ready = self.pending.is_none() && !transferring;
        let writable = ready && !self.path().is_empty() && self.path() != "This PC";
        let selected = (self.selection.len() == 1).then(|| self.selection.iter().next().copied()).flatten();
        let mut operation = None;
        let heading = ui.horizontal(|ui| {
            chrome::title(ui, Icon::Folder, title, None);
            ui.add(egui::Label::new(subtitle).truncate());
        });
        heading.response.on_hover_text(subtitle);
        ui.horizontal(|ui| {
            if chrome::action(ui, Icon::Up, label("Parent folder", "上级目录"), writable).clicked() {
                let parent = if remote { self.path().rsplit_once('/').map_or("/", |(parent, _)| if parent.is_empty() { "/" } else { parent }).to_owned() }
                    else { crate::fs_local::parent_of(self.path()) };
                operation = Some(Operation::List(parent));
            }
            if chrome::action(ui, Icon::Folder, label("Home", "主目录"), ready).clicked() { operation = Some(Operation::Home); }
            if chrome::action(ui, Icon::Refresh, label("Refresh", "刷新"), ready).clicked() {
                operation = Some(if self.path().is_empty() { Operation::Home } else { Operation::List(self.path().to_owned()) });
            }
            if chrome::action(ui, Icon::NewFolder, label("New folder", "新建文件夹"), writable).clicked() {
                self.edit_focus = true;
                self.edit = Some(Edit::Folder(String::new()));
            }
            if chrome::action(ui, Icon::Edit, label("Rename", "重命名"), writable && selected.is_some()).clicked() {
                if let Some((path, name)) = selected.and_then(|index| self.entries().get(index)
                    .map(|entry| (entry.path.clone(), entry.name.clone()))) {
                    self.edit_focus = true;
                    self.edit = Some(Edit::Rename(path, name));
                }
            }
            if chrome::action(ui, Icon::Trash, label("Delete", "删除"), writable && selected.is_some()).clicked() {
                if let Some((path, name, is_dir)) = selected.and_then(|index| self.entries().get(index)
                    .map(|entry| (entry.path.clone(), entry.name.clone(), entry.is_dir))) {
                    self.edit_focus = true;
                    self.edit = Some(Edit::Delete(path, name, is_dir));
                }
            }
        });
        let path = ui.add_enabled(ready, egui::TextEdit::singleline(&mut self.draft).hint_text(label("Directory path", "目录路径")).desired_width(f32::INFINITY));
        path.clone().on_hover_text(self.path());
        if path.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) && !self.draft.trim().is_empty() {
            operation = Some(Operation::List(self.draft.trim().to_owned()));
        }
        ui.separator();
        if let Some(error) = &self.error { ui.colored_label(ui.visuals().error_fg_color, error); }
        if self.pending.is_some() { ui.spinner(); }
        let row_height = chrome::ROW_HEIGHT;
        let entries = self.listing.as_ref().map_or(&[][..], |listing| listing.entries.as_slice());
        let list_id = ui.make_persistent_id("ftp-file-list-focus");
        let typed = if ready && self.edit.is_none() && self.error.is_none() && ui.memory(|memory| memory.has_focus(list_id)) {
            self.typeahead.select(ui, self.anchor, entries.iter().map(|entry| entry.name.as_str()))
        } else { None };
        if let Some(index) = typed {
            self.selection.clear();
            self.selection.insert(index);
            self.anchor = Some(index);
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, row_height, entries.len(), |ui, visible| {
            ui.interact(ui.max_rect(), list_id, Sense::focusable_noninteractive());
            if let Some(index) = typed {
                let step = row_height + ui.spacing().item_spacing.y;
                let y = ui.max_rect().top() + (index as f32 - visible.start as f32) * step;
                ui.scroll_to_rect(Rect::from_x_y_ranges(ui.max_rect().x_range(), y..=y + row_height), None);
            }
            for index in visible {
                let entry = &entries[index];
                let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row_height), Sense::click());
                chrome::row_background(ui, &response, rect, self.selection.contains(&index));
                let color = if entry.is_dir { ui.visuals().selection.stroke.color } else { ui.visuals().text_color() };
                crate::native_file_icons::draw(ui, egui::pos2(rect.left() + 12.0, rect.center().y), entry);
                let split = rect.right() - rect.width().min(240.0) * 0.28;
                chrome::row_text(ui, rect.with_min_x(rect.left() + 27.0).with_max_x(split), &entry.name, chrome::text_size(ui, -1.0), color, false);
                if !entry.is_dir {
                    chrome::row_text(ui, rect.with_min_x(split).with_max_x(rect.right() - 4.0), &format_bytes(entry.size), chrome::text_size(ui, -2.0), ui.visuals().weak_text_color(), true);
                }
                if response.clicked() && ready {
                    ui.memory_mut(|memory| memory.request_focus(list_id));
                    self.typeahead.reset();
                    let modifiers = ui.input(|input| input.modifiers);
                    if modifiers.shift {
                        let anchor = self.anchor.unwrap_or(index);
                        if !modifiers.command { self.selection.clear(); }
                        self.selection.extend(anchor.min(index)..=anchor.max(index));
                    } else {
                        if !modifiers.command { self.selection.clear(); }
                        if !self.selection.insert(index) { self.selection.remove(&index); }
                        self.anchor = Some(index);
                    }
                }
                if response.double_clicked() && ready && entry.is_dir { operation = Some(Operation::List(entry.path.clone())); }
            }
        });
        if let Some(mut edit) = self.edit.take() {
            let title = match &edit {
                Edit::Folder(_) => label("New folder", "新建文件夹"),
                Edit::Rename(..) => label("Rename", "重命名"),
                Edit::Delete(..) => label("Delete", "删除"),
            };
            let path = self.path().to_owned();
            let dialog = egui::Modal::new(ui.make_persistent_id("file-operation")).show(ui.ctx(), |ui| {
                chrome::dialog_shell(ui);
                ui.set_width(ui.available_width().min(420.0));
                ui.heading(title);
                let (valid, submit_enter) = egui::ScrollArea::vertical().max_height(220.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.weak(label("Location", "位置"));
                     ui.add(egui::Label::new(path.as_str()).wrap());
                     if let Edit::Rename(source, _) = &edit {
                        ui.weak(label("Source path", "源路径"));
                         ui.add(egui::Label::new(source.as_str()).wrap());
                     }
                    ui.add_space(8.0);
                    match &mut edit {
                        Edit::Folder(name) | Edit::Rename(_, name) => {
                            let entry = ui.add(egui::TextEdit::singleline(name)
                                .hint_text(label("Name", "名称")).desired_width(f32::INFINITY));
                            if std::mem::take(&mut self.edit_focus) { entry.request_focus(); }
                            let valid = !matches!(name.trim(), "" | "." | "..") && !name.contains(['/', '\\', '\0']);
                            if !valid {
                                ui.colored_label(ui.visuals().error_fg_color, label(
                                    "Name is required and cannot be . or .., or contain /, \\, or NUL.",
                                    "名称不能为空，不能是 . 或 ..，也不能包含 /、\\ 或 NUL。"));
                            }
                            (valid, entry.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)))
                        }
                         Edit::Delete(_, name, _) => {
                            ui.weak(label("Item to delete", "要删除的项目"));
                             ui.add(egui::Label::new(name.as_str()).wrap());
                             (true, false)
                         }
                        }
                }).inner;
                ui.add_space(8.0);
                 chrome::footer_row(ui, |ui| {
                     let submit = if matches!(&edit, Edit::Delete(..)) {
                         chrome::danger_button(ui, title, valid).clicked()
                     } else {
                         chrome::primary(ui, title, valid).clicked()
                     } || (valid && submit_enter);
                    let cancel = chrome::secondary_button(ui, label("Cancel", "取消"), true);
                    if matches!(&edit, Edit::Delete(..)) && std::mem::take(&mut self.edit_focus) {
                        cancel.request_focus();
                    }
                    let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
                    if cancel.clicked() || (cancel.has_focus() && enter) { Some(false) }
                    else if submit { Some(true) }
                     else { None }
                 }).inner
            });
            if dialog.inner == Some(true) {
                let child = |name: &str| if remote { super::join_path(self.path(), name.trim()) }
                    else { Path::new(self.path()).join(name.trim()).to_string_lossy().into_owned() };
                operation = Some(match edit {
                    Edit::Folder(name) => Operation::Mkdir(child(&name)),
                    Edit::Rename(from, name) => Operation::Rename(from, child(&name)),
                    Edit::Delete(path, _, is_dir) => Operation::Delete(path, is_dir),
                });
            } else if dialog.inner.is_none() && !dialog.should_close() {
                self.edit = Some(edit);
            }
        }
        operation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, is_dir: bool, is_symlink: bool) -> FileEntry {
        FileEntry { name: name.into(), path: name.into(), is_dir, is_symlink, size: 0, modified: None,
            permissions: None, owner: None, group: None }
    }

    #[test]
    fn transfer_preflight_confirms_matches_and_blocks_the_entire_batch_on_conflict() {
        let source = [entry("report", false, false), entry("Folder", true, false)];
        let destination = [entry("REPORT", false, false), entry("Folder", true, false)];
        let remote = files::transfer_collisions(source.iter(), &destination, false, false, false).unwrap();
        assert_eq!(remote.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(), ["Folder"]);
        let local = files::transfer_collisions(source.iter(), &destination, true, true, false).unwrap();
        assert_eq!(local.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(), ["report", "Folder"]);

        for conflict in [entry("Folder", false, false), entry("Folder", true, true)] {
            let destination = [entry("report", false, false), conflict];
            let error = files::transfer_collisions(source.iter(), &destination, true, true, false).unwrap_err();
            assert!(error.to_string().contains("“Folder”"));
        }
    }
}
