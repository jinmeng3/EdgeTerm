use eframe::egui;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::model::{DirListing, FileEntry};
use crate::native_panel_style::{self as chrome, Icon};

/// Popup menus share a fixed width; clipped values expose their full value on hover.
 const MENU_WIDTH: f32 = 224.0;
/// The Filer only spends width on the SIZE column when the panel is this wide.
 const SIZE_COLUMN_MIN_WIDTH: f32 = 300.0;

#[derive(Default)]
pub(crate) struct FileTypeahead {
    prefix: String,
    last_key: f64,
}

impl FileTypeahead {
    pub(crate) fn select<'a>(
        &mut self,
        ui: &egui::Ui,
        anchor: Option<usize>,
        names: impl Iterator<Item = &'a str> + Clone,
    ) -> Option<usize> {
        ui.input(|input| {
            if input.modifiers.ctrl || input.modifiers.command || input.modifiers.alt { return None; }
            let mut anchor = anchor;
            let mut selected = None;
            for event in &input.events {
                let egui::Event::Text(text) = event else { continue; };
                let Some(key) = text.chars().next().filter(|_| text.chars().count() == 1) else { continue; };
                if key.is_control() { continue; }
                if input.time - self.last_key >= 1.0 { self.prefix.clear(); }
                let continuing = !self.prefix.is_empty();
                if !continuing && key == ' ' { continue; }
                self.prefix.extend(key.to_lowercase());
                self.last_key = input.time;

                let find = |prefix: &str, start: usize| {
                    names.clone().enumerate().skip(start).chain(names.clone().enumerate().take(start))
                        .find_map(|(index, name)| name.to_lowercase().starts_with(prefix).then_some(index))
                };
                let after_anchor = anchor.map_or(0, |index| index + 1);
                let start = if continuing { anchor.unwrap_or(0) } else { after_anchor };
                let found = find(&self.prefix, start).or_else(|| {
                    let mut letters = self.prefix.chars();
                    let first = letters.next()?;
                    (self.prefix.len() > first.len_utf8() && letters.all(|letter| letter == first))
                        .then(|| find(&self.prefix[..first.len_utf8()], after_anchor)).flatten()
                });
                if found.is_some() {
                    anchor = found;
                    selected = found;
                }
            }
            selected
        })
    }

    pub(crate) fn reset(&mut self) { self.prefix.clear(); }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransferKind {
    Upload,
    Download,
    Sync,
    Copy,
    Stage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransferStatus {
    Running,
    Complete,
    Error,
    Cancelled,
}

pub(crate) struct FilerTransfer {
    pub kind: TransferKind,
    pub name: String,
    pub transferred: u64,
    pub total: u64,
    pub bytes_per_second: u64,
    pub status: TransferStatus,
    pub cancellable: bool,
}

impl FilerTransfer {
    fn label(&self, chinese: bool) -> &'static str {
        use TransferKind::*;
        use TransferStatus::*;
        let (en, zh) = match (self.kind, self.status) {
            (Upload, Running) => ("Uploading", "正在上传"),
            (Upload, Complete) => ("Upload complete", "上传完成"),
            (Upload, Error) => ("Upload failed", "上传失败"),
            (Upload, Cancelled) => ("Upload cancelled", "已取消上传"),
            (Download, Running) => ("Downloading", "正在下载"),
            (Download, Complete) => ("Download complete", "下载完成"),
            (Download, Error) => ("Download failed", "下载失败"),
            (Download, Cancelled) => ("Download cancelled", "已取消下载"),
            (Sync, Running) => ("Syncing", "正在同步"),
            (Sync, Complete) => ("Synced", "已同步"),
            (Sync, Error) => ("Sync failed", "同步失败"),
            (Sync, Cancelled) => ("Sync cancelled", "已取消同步"),
            (Copy, Running) => ("Copying", "正在复制"),
            (Copy, Complete) => ("Copy complete", "复制完成"),
            (Copy, Error) => ("Copy failed", "复制失败"),
            (Copy, Cancelled) => ("Copy cancelled", "已取消复制"),
            (Stage, Running) => ("Preparing to drag", "正在准备拖动"),
            (Stage, Complete) => ("Ready to drop", "可以放置"),
            (Stage, Error) => ("Could not prepare the drag", "无法准备拖动操作"),
            (Stage, Cancelled) => ("Drag cancelled", "已取消拖动"),
        };
        if chinese { zh } else { en }
    }

    fn show(&self, ui: &mut egui::Ui) -> bool {
        let chinese = chrome::is_chinese(ui.ctx());
        let running = self.status == TransferStatus::Running;
        let fraction = if self.status == TransferStatus::Complete {
            Some(1.0)
        } else if self.total > 0 {
            Some((self.transferred as f32 / self.total as f32).min(1.0))
        } else {
            None
        };
        let mut cancelled = false;
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if running && self.cancellable {
                    cancelled = chrome::action(ui, Icon::Close, chrome::tr(ui.ctx(), "Cancel transfer"), true).clicked();
                }
                let value = match self.status {
                    TransferStatus::Error => if chinese { "失败" } else { "Failed" }.to_owned(),
                    TransferStatus::Cancelled => if chinese { "已取消" } else { "Cancelled" }.to_owned(),
                    _ => fraction.map_or_else(|| format_bytes(self.transferred), |fraction| format!("{:.0}%", fraction * 100.0)),
                };
                ui.small(value);
                let name = format!("{}: {}", self.label(chinese), self.name);
                ui.add(egui::Label::new(&name).truncate()).on_hover_text(name);
            });
        });
        let fill = match self.status {
            TransferStatus::Error => ui.visuals().error_fg_color,
            TransferStatus::Cancelled => ui.visuals().weak_text_color(),
            _ => ui.visuals().selection.bg_fill,
        };
        ui.add(egui::ProgressBar::new(fraction.unwrap_or(0.0)).fill(fill)
            .animate(running && fraction.is_none()).desired_height(5.0));
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            let mut bytes = format_bytes(self.transferred);
            if self.total > 0 {
                bytes.push_str(" / ");
                bytes.push_str(&format_bytes(self.total));
            }
            ui.small(bytes);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.small(format!("{}/s", format_bytes(self.bytes_per_second)))
                    .on_hover_text(if chinese { "传输速度" } else { "Transfer speed" });
            });
        });
        cancelled
    }
}

/// Operations the owner of the panel can carry out against its file service.
pub enum NativeFilerAction {
    Navigate(String),
    Parent,
    RevealTerminalFolder,
    Refresh,
    CreateFile { path: String },
    CreateFolder { path: String },
    Rename { path: String, new_name: String },
    Remove { path: String },
    Open { path: String },
    OpenWith { path: String, application: Option<PathBuf> },
    CalculateSize(FileEntry),
    CopyText(String),
    Upload { directory: String },
    UploadFolder { directory: String },
    Download(Vec<FileEntry>),
    DragOut { path: String, is_dir: bool },
    Cancel,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NameDialogKind {
    CreateFile,
    CreateFolder,
    Rename,
}

struct NameDialog {
    kind: NameDialogKind,
    source_path: Option<String>,
    value: String,
    autofocus: bool,
}

#[derive(Default)]
pub struct NativeFilerPanel {
    selection: HashSet<String>,
    anchor: Option<String>,
    active_path: Option<String>,
    typeahead: FileTypeahead,
    name_dialog: Option<NameDialog>,
    filter: String,
    show_filter: bool,
    sort: FilerSort,
    descending: bool,
    source_label: Option<String>,
    path: String,
    path_draft: String,
    entries_cache: Vec<(usize, String)>,
    cache_listing: usize,
    cache_listing_len: usize,
    cache_filter: String,
    cache_sort: FilerSort,
    cache_descending: bool,
    cache_sizes: Vec<Option<u64>>,
}

pub(super) struct CachedDirectorySize {
    bytes: u64,
    expires: std::time::Instant,
}

impl CachedDirectorySize {
    pub(super) fn new(bytes: u64, now: std::time::Instant) -> Self {
        Self { bytes, expires: now + std::time::Duration::from_secs(60) }
    }

    pub(super) fn at(&self, now: std::time::Instant) -> Option<u64> {
        (now < self.expires).then_some(self.bytes)
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum FilerSort {
    #[default]
    Name,
    Size,
    Modified,
}

impl NativeFilerPanel {
    /// Uses the protocol of the current Filer target, or Local for the local machine.
    pub fn set_source_label(&mut self, label: &str) {
        if self.source_label.as_deref() != Some(label) {
            self.source_label = Some(label.to_owned());
            self.clear_selection();
            self.typeahead.reset();
            self.name_dialog = None;
        }
    }

    /// Draws the panel and returns at most one requested backend operation.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        current_path: &str,
        listing: Option<&DirListing>,
        loading: bool,
        offline: bool,
        error: Option<&str>,
        transfer: Option<&FilerTransfer>,
        directory_sizes: Option<&HashMap<String, CachedDirectorySize>>,
        calculating_size: bool,
        open_with_apps: &[PathBuf],
    ) -> Option<NativeFilerAction> {
        let t = chrome::translator(ui.ctx());
        if self.path != current_path {
            self.path.clear();
            self.path.push_str(current_path);
            self.path_draft.clone_from(&self.path);
            self.clear_selection();
            self.typeahead.reset();
            self.name_dialog = None;
        }
        let mut action = None;
        let busy = offline || loading || transfer.is_some_and(|transfer| {
            transfer.status == TransferStatus::Running && transfer.kind != TransferKind::Sync
        });
        let has_path = !current_path.is_empty();
        let drives_root = current_path == "This PC";
        let writable = has_path && !drives_root && !busy;
        let remote = self.source_label.as_deref().is_some_and(|source| source != "Local");
        let can_calculate_size = self.source_label.as_deref() == Some("ssh");
        let now = std::time::Instant::now();
        let size = |entry: &FileEntry| {
            if entry.is_symlink { None }
            else if entry.is_dir { directory_sizes?.get(&entry.path)?.at(now) }
            else { Some(entry.size) }
        };
        let query = self.filter.to_lowercase();
        let listing_entries = listing.map_or(&[][..], |listing| listing.entries.as_slice());
        let listing_id = listing_entries.as_ptr() as usize;
        let current_sizes = if self.sort == FilerSort::Size {
            listing_entries.iter().map(|entry| size(entry)).collect::<Vec<_>>()
        } else { Vec::new() };
        if self.cache_listing != listing_id || self.cache_listing_len != listing_entries.len()
            || self.cache_filter != self.filter || self.cache_sort != self.sort
            || self.cache_descending != self.descending || self.cache_sizes != current_sizes {
            self.cache_listing = listing_id;
            self.cache_listing_len = listing_entries.len();
            self.cache_filter.clone_from(&self.filter);
            self.cache_sort = self.sort;
            self.cache_descending = self.descending;
            self.cache_sizes.clone_from(&current_sizes);
            self.entries_cache.clear();
            self.entries_cache.extend(listing_entries.iter().enumerate().filter_map(|(index, entry)| {
                let name = entry.name.to_lowercase();
                name.contains(&query).then_some((index, name))
            }));
            self.entries_cache.sort_unstable_by(|(left_index, left_name), (right_index, right_name)| {
                let left = &listing_entries[*left_index];
                let right = &listing_entries[*right_index];
                right.is_dir.cmp(&left.is_dir).then_with(|| {
                    let names = || natural_cmp(left_name, right_name).then_with(|| left.name.cmp(&right.name));
                    match self.sort {
                        FilerSort::Name => direction(names(), self.descending),
                        FilerSort::Size => optional_cmp(size(left), size(right), self.descending).then_with(names),
                        FilerSort::Modified => optional_cmp(left.modified, right.modified, self.descending).then_with(names),
                    }
                })
            });
        }
        let entries: Vec<_> = self.entries_cache.iter().map(|(index, name)| (&listing_entries[*index], name.as_str())).collect();
        let show_size = directory_sizes.is_some() && entries.iter().any(|(entry, _)| entry.is_dir && size(entry).is_some());
        let row_height = filer_row_height(ui);
        let (first, selected) = {
            let picked = chosen(&entries, &self.selection);
            let first = picked.first().copied();
            (first, first.filter(|_| picked.len() == 1))
        };
        let mut name_dialog = self.name_dialog.take();
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(3.0, 1.0);
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                chrome::title(ui, Icon::Folder, t("FILER"), Some(t(self.source_label.as_deref().unwrap_or("Local"))));
            });
            ui.horizontal(|ui| {
                ui.set_min_height(30.0);
                ui.add_space(4.0);
                let narrow = ui.available_width() < 9.0 * 27.0 + 8.0;
                if !narrow || ui.available_width() >= 2.0 * 27.0 + 8.0 {
                    if chrome::action(ui, Icon::NewFile, t("New file"), writable).clicked() { name_dialog = Some(new_name_dialog(NameDialogKind::CreateFile, None)); }
                    if chrome::action(ui, Icon::NewFolder, t("New folder"), writable).clicked() { name_dialog = Some(new_name_dialog(NameDialogKind::CreateFolder, None)); }
                }
                if !narrow {
                    if chrome::action(ui, Icon::Upload, t("Upload files or folders"), writable).clicked() { action = Some(NativeFilerAction::Upload { directory: current_path.to_owned() }); }
                    if chrome::action(ui, Icon::Download, t("Download file or folder"), first.is_some() && !busy).clicked() { action = Some(NativeFilerAction::Download(chosen(&entries, &self.selection).into_iter().cloned().collect())); }
                    if chrome::action(ui, Icon::Refresh, t("Refresh"), !busy).clicked() { action = Some(NativeFilerAction::Refresh); }
                    let sort = chrome::action(ui, Icon::Sort, t("Sort files"), true);
                    egui::Popup::from_toggle_button_response(&sort).show(|ui| {
                        let mut next_sort = None;
                        let mut next_direction = None;
                        sort_menu(ui, self.sort, self.descending, |key| t(key).to_owned(),
                            |key| next_sort = Some(key), |descending| next_direction = Some(descending));
                        if let Some(key) = next_sort {
                            self.descending = if self.sort == key { !self.descending } else { key != FilerSort::Name };
                            self.sort = key;
                        }
                        if let Some(descending) = next_direction { self.descending = descending; }
                    });
                    if chrome::action(ui, Icon::Trash, t("Delete"), selected.is_some() && writable).clicked() { action = selected.map(|entry| NativeFilerAction::Remove { path: entry.path.clone() }); }
                    if chrome::action(ui, Icon::Search, t("Filter files"), listing.is_some()).clicked() { self.show_filter = !self.show_filter; if !self.show_filter { self.filter.clear(); } }
                } else {
                    let overflow = chrome::quick_button(ui, t("More"), false, true);
                    egui::Popup::from_toggle_button_response(&overflow).show(|ui| {
                        ui.set_width(MENU_WIDTH);
                        if menu_action_icon(ui, t("Upload files or folders"), writable, Icon::Upload) { action = Some(NativeFilerAction::Upload { directory: current_path.to_owned() }); }
                        if menu_action_icon(ui, t("Download file or folder"), first.is_some() && !busy, Icon::Download) { action = Some(NativeFilerAction::Download(chosen(&entries, &self.selection).into_iter().cloned().collect())); }
                        if menu_action_icon(ui, t("Refresh"), !busy, Icon::Refresh) { action = Some(NativeFilerAction::Refresh); }
                        let mut next_sort = None;
                        let mut next_direction = None;
                        sort_menu(ui, self.sort, self.descending, |key| t(key).to_owned(),
                            |key| next_sort = Some(key), |descending| next_direction = Some(descending));
                        if let Some(key) = next_sort {
                            self.descending = if self.sort == key { !self.descending } else { key != FilerSort::Name };
                            self.sort = key;
                        }
                        if let Some(descending) = next_direction { self.descending = descending; }
                        if menu_action_icon(ui, t("Delete"), selected.is_some() && writable, Icon::Trash) { action = selected.map(|entry| NativeFilerAction::Remove { path: entry.path.clone() }); }
                        if menu_action_icon(ui, t("Filter files"), listing.is_some(), Icon::Search) { self.show_filter = !self.show_filter; if !self.show_filter { self.filter.clear(); } }
                    });
                }
            });
            ui.separator();
            ui.add_space(3.0);
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), row_height + 10.0),
                egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.add_space(4.0);
                if chrome::action(ui, Icon::Up, t("Parent folder"), has_path && !drives_root && !busy).clicked() {
                    action = Some(NativeFilerAction::Parent);
                }
                if chrome::action(ui, Icon::Target, t("Terminal folder"), !busy).clicked() {
                    action = Some(NativeFilerAction::RevealTerminalFolder);
                }
                ui.add_space(1.0);
                let width = (ui.available_width() - 8.0).max(1.0);
                let font_size = chrome::text_size(ui, 0.0);
                let visuals = ui.visuals();
                let field = ui.add_enabled(!busy, egui::TextEdit::singleline(&mut self.path_draft)
                    .font(egui::FontId::monospace(font_size - 1.0))
                    .align(egui::Align2::LEFT_CENTER)
                    .frame(egui::Frame::NONE.fill(visuals.extreme_bg_color).corner_radius(5)
                        .inner_margin(egui::Margin::symmetric(6, 0)))
                    .desired_width(width).min_size(egui::vec2(width, row_height)));
                field.clone().on_hover_text(current_path);
                let border = if field.has_focus() { ui.visuals().selection.stroke.color }
                    else if field.hovered() { ui.visuals().widgets.inactive.bg_stroke.color }
                    else { egui::Color32::TRANSPARENT };
                ui.painter().rect_stroke(field.rect, 5, egui::Stroke::new(1.0, border), egui::StrokeKind::Inside);
                if (field.has_focus() || field.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.path_draft.clone_from(&self.path);
                    field.surrender_focus();
                }
                if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.path_draft.trim().is_empty() {
                    action = Some(NativeFilerAction::Navigate(self.path_draft.clone()));
                }
                field.context_menu(|ui| {
                    ui.set_width(MENU_WIDTH);
                    for (label, path) in breadcrumbs(current_path) {
                        let label = if drives_root && path == current_path { t("This PC") } else { &label };
                        if menu_action_tooltip(ui, label, &path, !busy) {
                            action = Some(NativeFilerAction::Navigate(path));
                        }
                    }
                });
            });
            if self.show_filter {
                ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text(t("Filter files")).desired_width(f32::INFINITY));
            }
            Self::draw_columns(ui, show_size && ui.available_width() >= SIZE_COLUMN_MIN_WIDTH, row_height, &mut self.sort, &mut self.descending);
            ui.separator();
            if let Some(error) = error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            } else if loading {
                ui.horizontal(|ui| { ui.spinner(); ui.weak(t("Loading…")); });
            } else if calculating_size {
                ui.horizontal(|ui| { ui.spinner(); ui.weak(t("Calculating size…")); });
            }

            let footer_height = if transfer.is_some() { 53.0 } else { 25.0 };
            let list_height = (ui.available_height() - footer_height - 4.0).max(0.0);
            let list_id = ui.make_persistent_id("native-filer-list-focus");
            egui::ScrollArea::vertical().id_salt("native-filer-entries")
                .max_height(list_height).auto_shrink([false, false])
                .show_rows(ui, row_height, entries.len(), |ui, visible| {

                    let background = ui.interact(ui.max_rect(), list_id, egui::Sense::click());
                    background.context_menu(|ui| {
                        ui.set_width(MENU_WIDTH);
                        let mut next_sort = None;
                        let mut next_direction = None;
                        sort_menu(ui, self.sort, self.descending, |key| t(key).to_owned(),
                            |key| next_sort = Some(key), |descending| next_direction = Some(descending));
                        if let Some(key) = next_sort {
                            self.descending = if self.sort == key { !self.descending } else { key != FilerSort::Name };
                            self.sort = key;
                        }
                        if let Some(descending) = next_direction { self.descending = descending; }
                        ui.separator();
                        if menu_action(ui, t("New File…"), writable) {
                            name_dialog = Some(new_name_dialog(NameDialogKind::CreateFile, None));
                        }
                        if menu_action(ui, t("New Folder…"), writable) {
                            name_dialog = Some(new_name_dialog(NameDialogKind::CreateFolder, None));
                        }
                        if remote {
                            ui.separator();
                            if menu_action(ui, t("Upload Files…"), has_path && !busy) {
                                action = Some(NativeFilerAction::Upload { directory: current_path.to_owned() });
                            }
                            if menu_action(ui, t("Upload Folder…"), has_path && !busy) {
                                action = Some(NativeFilerAction::UploadFolder { directory: current_path.to_owned() });
                            }
                        }
                        ui.separator();
                        if menu_action(ui, t("Copy Folder Path"), has_path && !drives_root) {
                            action = Some(NativeFilerAction::CopyText(current_path.to_owned()));
                        }
                        if menu_action(ui, t("Refresh"), !busy) {
                            action = Some(NativeFilerAction::Refresh);
                        }
                    });
                        if entries.is_empty() && !loading && error.is_none() {
                            chrome::empty(ui, if listing.is_none() { t("No directory is open") }
                                else if query.is_empty() { t("This folder is empty") }
                                else { t("No files match the filter") });
                        }
                        let focused = ui.memory(|mem| mem.has_focus(list_id));
                        let mut reveal_index = None;
                        let mut reveal_selection = false;
                        if focused && !busy && !entries.is_empty() {
                            let current = entries.iter().position(|(entry, _)| self.active_path.as_deref() == Some(&entry.path));
                            let anchor = entries.iter().position(|(entry, _)| self.anchor.as_deref() == Some(&entry.path));
                            let next = ui.input(|i| {
                                if i.key_pressed(egui::Key::ArrowDown) { Some(current.map_or(0, |n| (n + 1).min(entries.len() - 1))) }
                                else if i.key_pressed(egui::Key::ArrowUp) { Some(current.map_or(entries.len() - 1, |n| n.saturating_sub(1))) }
                                else if i.key_pressed(egui::Key::Home) { Some(0) }
                                else if i.key_pressed(egui::Key::End) { Some(entries.len() - 1) }
                                else { None }
                            });
                            let typed = self.typeahead.select(ui, anchor, entries.iter().map(|(entry, _)| entry.name.as_str()));
                            if let Some(index) = next.or(typed) {
                                Self::select(&mut self.selection, &mut self.anchor, &mut self.active_path, &entries, index, false, ui.input(|i| next.is_some() && i.modifiers.shift));
                                reveal_selection = true;
                                reveal_index = Some(index);
                            } else if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::A)) {
                                self.selection = entries.iter().map(|(entry, _)| entry.path.clone()).collect();
                            } else if let Some(index) = current {
                                let entry = entries[index].0;
                                if ui.input(|i| i.key_pressed(egui::Key::Space)) { Self::select(&mut self.selection, &mut self.anchor, &mut self.active_path, &entries, index, true, false); }
                                if ui.input(|i| i.key_pressed(egui::Key::Enter)) { action = Some(open_entry(entry)); }
                                if writable && selected.is_some_and(|picked| picked.path == entry.path) {
                                    if ui.input(|i| i.key_pressed(egui::Key::F2)) { name_dialog = Some(new_name_dialog(NameDialogKind::Rename, Some(entry))); }
                                    if ui.input(|i| i.key_pressed(egui::Key::Delete)) { action = Some(NativeFilerAction::Remove { path: entry.path.clone() }); }
                                }
                            }
                        }
                        if let Some(index) = reveal_index.filter(|index| !visible.contains(index)) {
                            let step = row_height + ui.spacing().item_spacing.y;
                            let y = ui.max_rect().top() + (index as f32 - visible.start as f32) * step;
                            ui.scroll_to_rect(egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), y..=y + row_height), None);
                        }
                        for index in visible {
                            let (entry, _) = &entries[index];
                            let selected = self.selection.contains(&entry.path);
                            let row = draw_entry(ui, entry, selected, busy, show_size && ui.max_rect().width() >= SIZE_COLUMN_MIN_WIDTH, size(entry), row_height);
                            if reveal_selection && self.active_path.as_deref() == Some(&entry.path) { row.scroll_to_me(None); }
                            let modifiers = ui.input(|i| i.modifiers);
                            if row.clicked() && !(cfg!(target_os = "macos") && modifiers.ctrl) {
                                ui.memory_mut(|mem| mem.request_focus(list_id));
                                Self::select(&mut self.selection, &mut self.anchor, &mut self.active_path, &entries, index, modifiers.command, modifiers.shift);
                                self.typeahead.reset();
                            } else if row.secondary_clicked() || (cfg!(target_os = "macos") && modifiers.ctrl && row.clicked()) {
                                ui.memory_mut(|mem| mem.request_focus(list_id));
                                if !selected { Self::select(&mut self.selection, &mut self.anchor, &mut self.active_path, &entries, index, false, false); }
                                self.typeahead.reset();
                            }
                            if !busy && row.double_clicked() { action = Some(open_entry(entry)); }
                            if !busy && row.drag_started() { action = Some(NativeFilerAction::DragOut { path: entry.path.clone(), is_dir: entry.is_dir }); }
                            row.context_menu(|ui| {
                                ui.set_width(MENU_WIDTH);
                                let picked = chosen(&entries, &self.selection);
                                if picked.len() > 1 {
                                    if remote && menu_action_icon(ui, &t("Download {count} items").replace("{count}", &picked.len().to_string()), !busy, Icon::Download) {
                                        action = Some(NativeFilerAction::Download(picked.iter().map(|entry| (*entry).clone()).collect()));
                                    }
                                    if remote { ui.separator(); }
                                    for (label, names, icon) in [
                                        (t("Copy Paths"), false, Icon::Copy),
                                        (t("Copy Names"), true, Icon::Tag),
                                    ] {
                                        if menu_action_icon(ui, label, true, icon) {
                                            let text = picked.iter().map(|entry| if names { entry.name.as_str() } else { entry.path.as_str() }).collect::<Vec<_>>().join("\n");
                                            action = Some(NativeFilerAction::CopyText(text));
                                        }
                                    }
                                    return;
                                }
                                if menu_action_icon(ui, t("Open"), !busy, Icon::FolderOpen) { action = Some(open_entry(entry)); }
                                if !entry.is_dir {
                                    let mut open_with = |application| { action = Some(NativeFilerAction::OpenWith { path: entry.path.clone(), application }); };
                                    if open_with_apps.is_empty() {
                                        if menu_action_icon(ui, t("Open With…"), !busy, Icon::ExternalLink) { open_with(None); }
                                    } else {
                                        ui.add_enabled_ui(!busy, |ui| crate::native_titlebar::menu_submenu_icon(ui, t("Open With"), Icon::ExternalLink, |ui| {
                                            ui.set_width(MENU_WIDTH);
                                            for application in open_with_apps {
                                                let label = application_label(application);
                                                let response = crate::native_titlebar::menu_action(ui, &label, None, !busy);
                                                response.clone().on_hover_text(application.display().to_string());
                                                if response.clicked() { ui.close(); open_with(Some(application.clone())); }
                                            }
                                            ui.separator();
                                            if menu_action(ui, t("Other…"), !busy) { open_with(None); }
                                        }));
                                    }
                                }
                                if remote && menu_action_icon(ui, t("Download…"), !busy, Icon::Download) { action = Some(NativeFilerAction::Download(vec![(*entry).clone()])); }
                                if can_calculate_size && !entry.is_symlink && menu_action_icon(ui, t("Calculate Size"), !busy && !calculating_size, Icon::PieChart) { action = Some(NativeFilerAction::CalculateSize((*entry).clone())); }
                                ui.separator();
                                if menu_action_icon(ui, t("Copy Path"), true, Icon::Copy) { action = Some(NativeFilerAction::CopyText(entry.path.clone())); }
                                if menu_action_icon(ui, t("Copy Name"), true, Icon::Tag) { action = Some(NativeFilerAction::CopyText(entry.name.clone())); }
                                ui.separator();
                                if menu_action_icon(ui, t("Rename…"), writable, Icon::Edit) { name_dialog = Some(new_name_dialog(NameDialogKind::Rename, Some(entry))); }
                                if menu_action_icon(ui, t("Delete…"), writable, Icon::Trash) { action = Some(NativeFilerAction::Remove { path: entry.path.clone() }); }
                            });
                        }
                    });
            ui.separator();
            if let Some(transfer) = transfer {
                if transfer.show(ui) { action = Some(NativeFilerAction::Cancel); }
            } else if listing.is_some() {
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    ui.weak(entry_summary(ui.ctx(), &entries));
                    let count = chosen(&entries, &self.selection).len();
                    if count > 1 {
                        ui.weak(format!("· {count} {}", chrome::tr(ui.ctx(), "selected")));
                    }
                });
            }
        });

        if let Some(mut dialog) = name_dialog {
            let (title, verb) = match dialog.kind {
                NameDialogKind::CreateFile => (t("New File"), t("Create")),
                NameDialogKind::CreateFolder => (t("New Folder"), t("Create")),
                NameDialogKind::Rename => (t("Rename"), t("Rename")),
            };
            let modal = egui::Modal::new(egui::Id::unique("native-filer-name-dialog")).show(ui.ctx(), |ui| {
                ui.heading(title);
                ui.set_width(420.0);
                let (valid, submit_enter) = egui::ScrollArea::vertical().max_height(220.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.weak(t("Location"));
                    ui.add(egui::Label::new(current_path).wrap());
                    if dialog.kind == NameDialogKind::Rename {
                        if let Some(path) = &dialog.source_path {
                            ui.weak(t("Source path"));
                            ui.add(egui::Label::new(path).wrap());
                        }
                    }
                    ui.add_space(8.0);
                    let entry = ui.add(egui::TextEdit::singleline(&mut dialog.value)
                        .hint_text(t("Name")).desired_width(f32::INFINITY));
                    if std::mem::take(&mut dialog.autofocus) { entry.request_focus(); }
                    let name = dialog.value.trim();
                    let valid = !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0']);
                    if !valid {
                        ui.colored_label(ui.visuals().error_fg_color,
                            t("Name is required, cannot be . or .., and cannot contain /, \\, or NUL."));
                    }
                    (valid, entry.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                }).inner;
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let submit = chrome::primary(ui, verb, valid).clicked() || submit_enter;
                    if submit { Some(true) }
                    else if chrome::secondary_button(ui, t("Cancel"), true).clicked() { Some(false) }
                    else { None }
                }).inner
            });
            match modal.inner.or_else(|| modal.should_close().then_some(false)) {
                Some(true) => {
                    let name = dialog.value.trim();
                    action = match dialog.kind {
                        NameDialogKind::CreateFile => Some(NativeFilerAction::CreateFile { path: child_path(current_path, name) }),
                        NameDialogKind::CreateFolder => Some(NativeFilerAction::CreateFolder { path: child_path(current_path, name) }),
                        NameDialogKind::Rename => dialog.source_path.map(|path| NativeFilerAction::Rename { path, new_name: name.to_owned() }),
                    };
                }
                Some(false) => {}
                None => self.name_dialog = Some(dialog),
            }
        }
        action
    }

    fn clear_selection(&mut self) {
        self.selection.clear();
        self.anchor = None;
        self.active_path = None;
    }

    fn select(
        selection: &mut HashSet<String>,
        anchor: &mut Option<String>,
        active_path: &mut Option<String>,
        entries: &[(&FileEntry, &str)],
        index: usize,
        toggle: bool,
        range: bool,
    ) {
        let path = &entries[index].0.path;
        *active_path = Some(path.clone());
        if range {
            if let Some(anchor_index) = entries.iter().position(|(entry, _)| anchor.as_deref() == Some(&entry.path)) {
                *selection = entries[anchor_index.min(index)..=anchor_index.max(index)].iter()
                    .map(|(entry, _)| entry.path.clone()).collect();
                return;
            }
        }
        *anchor = Some(path.clone());
        if toggle {
            if !selection.remove(path) { selection.insert(path.clone()); }
        } else {
            selection.clear();
            selection.insert(path.clone());
        }
    }

    fn draw_columns(ui: &mut egui::Ui, show_size: bool, row_height: f32, sort: &mut FilerSort, descending: &mut bool) {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row_height), egui::Sense::hover());
        let (name, size, modified) = columns(rect, show_size);
        for (key, cell, label) in [(FilerSort::Name, name, "NAME"), (FilerSort::Size, size, "SIZE"), (FilerSort::Modified, modified, "MODIFIED")] {
            if cell.width() <= 0.0 { continue; }
            let response = ui.interact(cell, ui.make_persistent_id(("file-column", label)), egui::Sense::click());
            let active = *sort == key;
            let (text, faint, accent, _) = filer_text_colors(ui);
            let color = if active { accent } else if response.hovered() { text } else { faint };
            let label = chrome::tr(ui.ctx(), label);
            let text = if active { format!("{label} {}", if *descending { "↓" } else { "↑" }) } else { label.to_owned() };
            chrome::row_text(ui, cell, &text, chrome::text_size(ui, -3.0), color, key != FilerSort::Name);
            if response.clicked() {
                *descending = if *sort == key { !*descending } else { key != FilerSort::Name };
                *sort = key;
            }
        }
    }
}

fn entry_summary(ctx: &egui::Context, entries: &[(&FileEntry, &str)]) -> String {
    let (mut folders, mut files, mut links) = (0, 0, 0);
    for (entry, _) in entries {
        if entry.is_symlink { links += 1; }
        else if entry.is_dir { folders += 1; }
        else { files += 1; }
    }
    let part = |count: u32, singular: &str, plural: &str| (count > 0).then(|| {
        format!("{count} {}", chrome::tr(ctx, if count == 1 { singular } else { plural }))
    });
    let parts: Vec<String> = [part(folders, "folder", "folders"), part(files, "file", "files"),
        part(links, "link", "links")].into_iter().flatten().collect();
    if parts.is_empty() { chrome::tr(ctx, "0 items").to_owned() } else { parts.join(" · ") }
}

fn chosen<'a>(entries: &'a [(&'a FileEntry, &'a str)], selection: &HashSet<String>) -> Vec<&'a FileEntry> {
    entries.iter().filter(|(entry, _)| selection.contains(&entry.path)).map(|(entry, _)| *entry).collect()
}

fn new_name_dialog(kind: NameDialogKind, entry: Option<&FileEntry>) -> NameDialog {
    NameDialog {
        kind,
        source_path: entry.map(|entry| entry.path.clone()),
        value: entry.map_or_else(String::new, |entry| entry.name.clone()),
        autofocus: true,
    }
}

fn menu_action(ui: &mut egui::Ui, label: &str, enabled: bool) -> bool {
    let clicked = crate::native_titlebar::menu_action(ui, label, None, enabled).clicked();
    if clicked { ui.close(); }
    clicked
}
fn menu_action_tooltip(ui: &mut egui::Ui, label: &str, tooltip: &str, enabled: bool) -> bool {
    let response = crate::native_titlebar::menu_action(ui, label, None, enabled);
    response.clone().on_hover_text(tooltip);
    if response.clicked() { ui.close(); }
    response.clicked()
}
fn menu_action_icon(ui: &mut egui::Ui, label: &str, enabled: bool, icon: Icon) -> bool {
    let clicked = crate::native_titlebar::menu_action_icon(ui, label, None, enabled, icon).clicked();
    if clicked { ui.close(); }
    clicked
}
fn sort_menu(ui: &mut egui::Ui, sort: FilerSort, descending: bool, t: impl Fn(&str) -> String,
    mut set_sort: impl FnMut(FilerSort), mut set_direction: impl FnMut(bool)) {
    ui.set_width(MENU_WIDTH);
    ui.weak(t("Sort by"));
    for (key, label) in [(FilerSort::Name, t("Name")), (FilerSort::Size, t("Size")), (FilerSort::Modified, t("Modified"))] {
        if crate::native_titlebar::menu_radio(ui, sort == key, &label).clicked() { set_sort(key); ui.close(); }
    }
    ui.separator();
    for (direction, label) in [(false, t("Ascending")), (true, t("Descending"))] {
        if crate::native_titlebar::menu_radio(ui, descending == direction, &label).clicked() { set_direction(direction); ui.close(); }
    }
}

fn application_label(application: &Path) -> String {
    let filename = application.file_name().unwrap_or(application.as_os_str());
    if application.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("app")) {
        application.file_stem().unwrap_or(filename).to_string_lossy().into_owned()
    } else {
        filename.to_string_lossy().into_owned()
    }
}

fn open_entry(entry: &FileEntry) -> NativeFilerAction {
    if entry.is_dir { NativeFilerAction::Navigate(entry.path.clone()) }
    else { NativeFilerAction::Open { path: entry.path.clone() } }
}

fn columns(rect: egui::Rect, show_size: bool) -> (egui::Rect, egui::Rect, egui::Rect) {
    let content = rect.shrink2(egui::vec2(12.0, 0.0));
    let date_width = 74.0_f32.min((content.width() - 49.0).max(0.0));
    let size_width = if show_size { 56.0_f32.min((content.width() - 49.0).max(0.0)) } else { 0.0 };
    let date = egui::Rect::from_min_max(egui::pos2(content.right() - date_width, content.top()), content.max);
    let size = egui::Rect::from_min_max(egui::pos2(date.left() - size_width, content.top()), egui::pos2(date.left() - size_width.min(7.0), content.bottom()));
    let name = egui::Rect::from_min_max(content.min, egui::pos2(size.left() - 6.0, content.bottom()));
    (name, size, date)
}
fn filer_text_colors(ui: &egui::Ui) -> (egui::Color32, egui::Color32, egui::Color32, egui::Color32) {
    if ui.visuals().dark_mode {
        (chrome::color(0xcccccc), chrome::color(0x6e7681), chrome::color(0x0078d4), chrome::color(0xc586c0))
    } else {
        (chrome::color(0x3b3b3b), chrome::color(0x616161), chrome::color(0x005fb8), chrome::color(0x652d90))
    }
}

fn filer_row_height(ui: &egui::Ui) -> f32 {
    ui.style().text_styles.get(&egui::TextStyle::Body).map_or(12.0, |font| font.size).max(14.0) + 10.0
}

fn draw_entry(ui: &mut egui::Ui, entry: &FileEntry, selected: bool, busy: bool, show_size: bool, bytes: Option<u64>, row_height: f32) -> egui::Response {
    let panel_font_size = ui.style().text_styles.get(&egui::TextStyle::Body).map_or(12.0, |font| font.size);
    let metadata_font_size = (panel_font_size - 2.0).max(8.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row_height), egui::Sense::hover());
    let response = ui.interact(rect.shrink2(egui::vec2(4.0, 0.0)), ui.make_persistent_id(("native-filer-entry", &entry.path)),
        if busy { egui::Sense::click() } else { egui::Sense::click_and_drag() });
    if !ui.is_rect_visible(rect) { return response; }
    chrome::row_background(ui, &response, response.rect, selected);
    let (mut name, size, date) = columns(rect, show_size && rect.width() >= SIZE_COLUMN_MIN_WIDTH);
    let (text, faint, _, symlink) = filer_text_colors(ui);
    let icon_center = egui::pos2(name.left() + 8.0, name.center().y);
    crate::native_file_icons::draw(ui, icon_center, entry);
    name.min.x += 23.0;
    let name_color = if entry.is_symlink { symlink } else { text };
    chrome::row_text(ui, name, &entry.name, panel_font_size, name_color, false);
    if size.width() > 0.0 {
        if let Some(bytes) = bytes {
            chrome::row_text(ui, size, &format_bytes(bytes), metadata_font_size, faint, true);
        }
    }
    let modified = entry.modified.filter(|&seconds| seconds != 0)
        .and_then(|seconds| chrono::DateTime::<chrono::Utc>::from_timestamp(seconds, 0))
        .map(|time| time.with_timezone(&chrono::Local));
    if let Some(time) = &modified {
        chrome::row_text(ui, date, &time.format("%Y/%m/%d").to_string(), metadata_font_size, faint, true);
        response.on_hover_text(format!("{}\n{}", entry.name, time.format("%Y-%m-%d %H:%M:%S %Z")))
    } else {
        chrome::row_text(ui, date, "", metadata_font_size, faint, true);
        response.on_hover_text(&entry.name)
    }
}

fn direction(order: Ordering, descending: bool) -> Ordering {
    if descending { order.reverse() } else { order }
}

fn optional_cmp<T: Ord>(left: Option<T>, right: Option<T>, descending: bool) -> Ordering {
    match (left, right) {
        (Some(left), Some(right)) => direction(left.cmp(&right), descending),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn natural_cmp(left: &str, right: &str) -> Ordering {
    let (mut left, mut right) = (left.as_bytes(), right.as_bytes());
    while let (Some(&a), Some(&b)) = (left.first(), right.first()) {
        if a.is_ascii_digit() && b.is_ascii_digit() {
            let (a_len, b_len) = (digit_len(left), digit_len(right));
            let a_number = without_leading_zeroes(&left[..a_len]);
            let b_number = without_leading_zeroes(&right[..b_len]);
            let order = a_number.len().cmp(&b_number.len()).then_with(|| a_number.cmp(b_number));
            if order != Ordering::Equal { return order; }
            left = &left[a_len..];
            right = &right[b_len..];
        } else {
            if a != b { return a.cmp(&b); }
            left = &left[1..];
            right = &right[1..];
        }
    }
    left.len().cmp(&right.len())
}

fn digit_len(value: &[u8]) -> usize {
    value.iter().position(|byte| !byte.is_ascii_digit()).unwrap_or(value.len())
}

fn without_leading_zeroes(value: &[u8]) -> &[u8] {
    &value[value.iter().position(|&byte| byte != b'0').unwrap_or(value.len())..]
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn child_path(parent: &str, name: &str) -> String {
    if parent.is_empty() || parent == "." {
        return name.to_owned();
    }
    if parent.ends_with('/') || parent.ends_with('\\') {
        format!("{parent}{name}")
    } else {
        let separator = if parent.contains('\\') && !parent.contains('/') {
            '\\'
        } else {
            '/'
        };
        format!("{parent}{separator}{name}")
    }
}

fn breadcrumbs(path: &str) -> Vec<(String, String)> {
    if path.is_empty() {
        return vec![(".".to_owned(), path.to_owned())];
    }
    if path == "This PC" {
        return vec![(path.to_owned(), path.to_owned())];
    }

    let separator = if path.contains('\\') && !path.contains('/') {
        '\\'
    } else {
        '/'
    };
    let mut result = Vec::new();
    let mut prefix = String::new();
    let normalized = path.replace('\\', "/");
    let mut components = normalized
        .split('/')
        .filter(|part| !part.is_empty())
        .peekable();

    if path.starts_with("\\\\") {
        prefix.push_str("\\\\");
        result.push(("\\\\".to_owned(), prefix.clone()));
    } else if path.starts_with('/') {
        prefix.push('/');
        result.push(("/".to_owned(), prefix.clone()));
    }

    while let Some(component) = components.next() {
        if prefix.is_empty() {
            prefix.push_str(component);
            if component.ends_with(':') {
                prefix.push(separator);
            }
        } else if prefix.ends_with('/') || prefix.ends_with('\\') {
            prefix.push_str(component);
        } else {
            prefix.push(separator);
            prefix.push_str(component);
        }
        result.push((component.to_owned(), prefix.clone()));
    }
    if result.is_empty() {
        result.push((path.to_owned(), path.to_owned()));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::CachedDirectorySize;
    use std::time::{Duration, Instant};

    #[test]
    fn native_filer_size_expires_after_sixty_seconds() {
        let now = Instant::now();
        let size = CachedDirectorySize::new(0, now);
        assert_eq!(size.at(now + Duration::from_secs(59)), Some(0));
        assert_eq!(size.at(now + Duration::from_secs(60)), None);
    }
}
