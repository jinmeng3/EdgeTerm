use std::collections::{HashMap, HashSet};

use eframe::egui;

use crate::model::{AuthKind, CommandScope, SavedCommand, SerialPortDesc, SessionGroup, SessionKind, SessionProfile};
use crate::native_panel_style::{self as chrome, Icon, ROW_HEIGHT};

const DEFAULT_ENCODING: &str = "utf-8";
const TERMINAL_ENCODINGS: [(&str, &str); 10] = [
    (DEFAULT_ENCODING, "UTF-8"),
    ("gb18030", "GB18030 — Chinese (Simplified)"),
    ("gbk", "GBK — Chinese (Simplified)"),
    ("big5", "Big5 — Chinese (Traditional)"),
    ("shift_jis", "Shift_JIS — Japanese"),
    ("euc-jp", "EUC-JP — Japanese"),
    ("euc-kr", "EUC-KR — Korean"),
    ("windows-1252", "Windows-1252 / ISO-8859-1 — Western"),
    ("windows-1251", "Windows-1251 — Cyrillic"),
    ("koi8-r", "KOI8-R — Cyrillic"),
];
const LOCALE_SUGGESTIONS: [&str; 3] = ["en_US.UTF-8", "C.UTF-8", "zh_CN.UTF-8"];

/// Operations the host applies to its session store or connection layer.
#[derive(Debug, Clone)]
pub enum NativeSessionAction {
    Open { profile_id: String },
    Connect(SessionProfile),
    CreateAndConnect(SessionProfile),
    Create(SessionProfile),
    Update(SessionProfile),
    Delete { profile_id: String },
    Duplicate { profile_id: String },
    SaveGroup(SessionGroup),
    DeleteGroup { group_id: String },
    RefreshSerialPorts,
    ImportOpenSshConfig,
}

const CATEGORIES: [(&str, SessionKind); 4] = [
    ("SSH / Telnet", SessionKind::Ssh),
    ("(S)FTP", SessionKind::Ftp),
    ("Shell", SessionKind::Local),
    ("Serial", SessionKind::Serial),
];
const SESSION_COLORS: [u32; 16] = [0x4ea1f3, 0x3fb950, 0xe3b341, 0xf85149, 0xbc8cff,
    0x39c5cf, 0xff7b72, 0xa5d6ff, 0xf0883e, 0xdb61a2, 0x7ee787, 0x6e8cff, 0x2db89a,
    0xf0c36e, 0xe56bce, 0xd2a8ff];

#[derive(Default)]
pub struct NativeSessionPanel {
    selected_id: Option<String>,
    editor: Option<ProfileEditor>,
    editor_generation: u64,
    group_editor: Option<SessionGroup>,
    confirmation: Option<Confirmation>,
    discard_prompt: bool,
    discard_prompt_focus: bool,
    search: String,
    expanded: HashMap<egui::Id, bool>,
}

struct ProfileEditor {
    draft: SessionProfile,
    original: SessionProfile,
    existing: bool,
    error: Option<String>,
    instance: u64,
}

struct Confirmation {
    id: String,
    name: String,
    group: bool,
}


impl NativeSessionPanel {
    pub fn start_new_profile(&mut self) {
        self.edit_new_profile(new_profile(SessionKind::Local));
    }
    pub fn start_new_ssh_profile(&mut self) {
        self.edit_new_profile(new_profile(SessionKind::Ssh));
    }

    pub(crate) fn edit_new_profile(&mut self, profile: SessionProfile) {
        self.open_profile_editor(profile, false);
    }

    fn open_profile_editor(&mut self, profile: SessionProfile, existing: bool) {
        self.editor_generation = self.editor_generation.wrapping_add(1);
        self.editor = Some(ProfileEditor {
            draft: profile.clone(),
            original: profile,
            existing,
            error: None,
            instance: self.editor_generation,
        });
    }

    pub(crate) fn has_open_modal(&self) -> bool {
        self.editor.is_some() || self.group_editor.is_some() || self.confirmation.is_some() || self.discard_prompt
    }

    pub(crate) fn set_editor_error(&mut self, error: String) {
        if let Some(editor) = self.editor.as_mut() { editor.error = Some(error); }
    }

    pub(crate) fn close_editor(&mut self) {
        self.editor = None;
        self.discard_prompt = false;
        self.discard_prompt_focus = false;
    }

    pub fn show(&mut self, ui: &mut egui::Ui, profiles: &[SessionProfile], groups: &[SessionGroup],
        saved_commands: &[SavedCommand], serial_ports: &[SerialPortDesc]) -> Option<NativeSessionAction> {
        let t = chrome::translator(ui.ctx());
        let mut action = None;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4.0, 1.0);
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                chrome::title(ui, Icon::Server, t("SESSION"), None);
                chrome::footer_row(ui, |ui| {
                    if chrome::action(ui, Icon::Plus, t("New session"), true).clicked() {
                        self.start_new_profile();
                    }
                    if chrome::action(ui, Icon::NewFolder, t("New group"), true).clicked() {
                        self.group_editor = Some(new_group(SessionKind::Local, None));
                    }
                    if chrome::action(ui, Icon::Refresh, t("Refresh serial ports"), true).clicked() {
                        action = Some(NativeSessionAction::RefreshSerialPorts);
                    }
                });
            });
            ui.separator();
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                let width = (ui.available_width() - 6.0).max(1.0);
                ui.add(egui::TextEdit::singleline(&mut self.search).hint_text(t("Filter sessions"))
                    .desired_width(width).min_size(egui::vec2(width, ROW_HEIGHT)));
            });
            ui.add_space(4.0);
            let query = self.search.trim().to_lowercase();
            let builtin_visible = query.is_empty() || ("local shell".contains(&query) || t("Local Shell").to_lowercase().contains(&query));
            egui::ScrollArea::vertical().id_salt("native-session-profile-list").auto_shrink([false, false])
                .show(ui, |ui| {
                    let mut matches = 0;
                    for (title, kind) in CATEGORIES {
                        let tree = SessionTree::new(kind, groups, profiles, &query);
                        let show_builtin = kind == SessionKind::Local && builtin_visible;
                        let tree_has_matches = tree.has_matching_descendant(None);
                        if !query.is_empty() && !tree_has_matches && !show_builtin { continue; }
                        matches += usize::from(tree_has_matches) + usize::from(show_builtin);
                        let id = ui.make_persistent_id(("session-category", title));
                        let open = self.expanded.get(&id).copied().unwrap_or(true) || !query.is_empty();
                        let response = tree_row(ui, id, 0, t(title), Some(open), None, Some(matches), false, 0.0);
                        if query.is_empty() { self.handle_toggle(ui, &response, open); }
                        response.context_menu(|ui| {
                            if menu_item(ui, t("New group…"), Icon::NewFolder) { self.group_editor = Some(new_group(kind, None)); }
                            if kind == SessionKind::Ssh {
                                ui.separator();
                                if crate::native_titlebar::menu_action_icon(ui, t("Import OpenSSH Config…"), None, true, Icon::Upload).clicked() {
                                    action = Some(NativeSessionAction::ImportOpenSshConfig);
                                    ui.close();
                                }
                            }
                            if menu_item(ui, t("New session…"), Icon::Plus) { self.start_new_in(kind, None); }
                        });
                        if open {
                            if show_builtin {
                                let id = ui.make_persistent_id("builtin-local-shell");
                                let builtin = tree_row(ui, id, 1,
                                    t("Local Shell"), None, Some(chrome::color(SESSION_COLORS[0])), None, false, 0.0);
                                if builtin.double_clicked() || row_key(ui, &builtin, egui::Key::Enter) {
                                    action = Some(NativeSessionAction::Connect(final_profile(new_profile(SessionKind::Local))));
                                }
                                builtin.context_menu(|ui| {
                                    if crate::native_titlebar::menu_action_icon(ui, t("Connect"), None, true, Icon::Plug).clicked() {
                                        action = Some(NativeSessionAction::Connect(final_profile(new_profile(SessionKind::Local))));
                                        ui.close();
                                    }
                                });
                            }
                            self.draw_tree(ui, &tree, None, 1, &mut action);
                        }
                    }
                    if matches == 0 && !query.is_empty() { chrome::empty(ui, t("No sessions match the filter")); }
                });
        });
        self.dialogs(ui.ctx(), profiles, groups, saved_commands, serial_ports).or(action)
    }

    fn start_new_in(&mut self, kind: SessionKind, group_id: Option<&str>) {
        let mut draft = new_profile(kind);
        draft.group_id = group_id.map(str::to_owned);
        self.edit_new_profile(draft);
    }

    fn handle_toggle(&mut self, ui: &egui::Ui, row: &egui::Response, open: bool) {
        if row.clicked() || row_key(ui, row, egui::Key::Enter)
            || (open && row_key(ui, row, egui::Key::ArrowLeft))
            || (!open && row_key(ui, row, egui::Key::ArrowRight)) {
            self.expanded.insert(row.id, !open);
        }
    }

    fn draw_tree(&mut self, ui: &mut egui::Ui, tree: &SessionTree<'_>, parent: Option<&str>,
        depth: usize, action: &mut Option<NativeSessionAction>) {
        let t = chrome::translator(ui.ctx());
        for group in tree.children(parent) {
            let count = tree.count(Some(group.id.as_str()));
            let id = ui.make_persistent_id(("session-group", &group.id));
            let open = self.expanded.get(&id).copied().unwrap_or(false) || !tree.query.is_empty();
            let response = tree_row(ui, id, depth, &group.name, Some(open), None, Some(count), false, 24.0);
            let options_rect = egui::Rect::from_min_size(
                egui::pos2(response.rect.right() - 29.0, response.rect.center().y - 12.0),
                egui::vec2(24.0, 24.0));
            let options = ui.interact(options_rect, id.with("group-options"), egui::Sense::click());
            let popup_id = id.with("group-options-menu");
            let popup_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
            if response.hovered() || options.hovered() || popup_open {
                if options.hovered() || popup_open {
                    ui.painter().rect_filled(options_rect, 6.0, ui.visuals().widgets.hovered.weak_bg_fill);
                }
                for offset in [-3.5, 0.0, 3.5] {
                    ui.painter().circle_filled(options_rect.center() + egui::vec2(offset, 0.0), 1.0,
                        if options.hovered() || popup_open { ui.visuals().text_color() } else { ui.visuals().weak_text_color() });
                }
            }
            let popup_command = options.clicked().then_some(egui::SetOpenCommand::Bool(!popup_open));
            let _ = egui::Popup::menu(&options).id(popup_id).open_memory(popup_command)
                .show(|ui| self.show_group_menu(ui, group, tree, action));
            if tree.query.is_empty() && !options.clicked() { self.handle_toggle(ui, &response, open); }
            response.context_menu(|ui| self.show_group_menu(ui, group, tree, action));
            if open { self.draw_tree(ui, tree, Some(group.id.as_str()), depth + 1, action); }
        }
        for profile in tree.profiles_in(parent) {
            let id = ui.make_persistent_id(("session-profile", &profile.id));
            let selected = self.selected_id.as_deref() == Some(profile.id.as_str());
            let has_actions = !profile.id.is_empty();
            let response = tree_row(ui, id, depth, &profile.name, None, Some(profile_color(profile)), None, selected,
                if has_actions { 48.0 } else { 0.0 }).on_hover_text(profile_description(ui.ctx(), profile));
            if has_actions {
                match profile_row_actions(ui, &response, id, selected || response.hovered()) {
                    Some(ProfileRowAction::Edit) => self.open_profile_editor(profile.clone(), true),
                    Some(ProfileRowAction::Delete) => self.confirmation = Some(Confirmation {
                        id: profile.id.clone(), name: profile.name.clone(), group: false,
                    }),
                    None => {}
                }
            }
            if response.clicked() || response.secondary_clicked() {
                self.selected_id = Some(profile.id.clone());
            }
            if response.double_clicked() || row_key(ui, &response, egui::Key::Enter) {
                *action = Some(NativeSessionAction::Open { profile_id: profile.id.clone() });
            }
            response.context_menu(|ui| {
                if crate::native_titlebar::menu_action_icon(ui, t("Connect"), None, true, Icon::Plug).clicked() {
                    *action = Some(NativeSessionAction::Open { profile_id: profile.id.clone() });
                    ui.close();
                }
                if crate::native_titlebar::menu_action_icon(ui, t("Edit…"), None, true, Icon::Edit).clicked() {
                    self.open_profile_editor(profile.clone(), true);
                    ui.close();
                }
                if crate::native_titlebar::menu_action_icon(ui, t("Duplicate"), None, true, Icon::Copy).clicked() {
                    *action = Some(NativeSessionAction::Duplicate { profile_id: profile.id.clone() });
                    ui.close();
                }
                crate::native_titlebar::menu_submenu_icon(ui, t("Move to Group"), Icon::Move, |ui| {
                    let mut group_id = profile.group_id.clone();
                    let has_groups = tree.groups.iter().any(|group| same_group_category(group.kind, profile.kind));
                    let root_label = t("{section} (no group)").replace("{section}", t(kind_label(profile.kind)));
                    group_options(ui, &mut group_id, profile.kind, tree.groups, None, &root_label);
                    if !has_groups {
                        let _ = crate::native_titlebar::menu_action_icon(ui, t("No groups yet"), None, false, Icon::Move);
                    }
                    if group_id != profile.group_id {
                        let mut moved = profile.clone();
                        moved.group_id = group_id;
                        *action = Some(NativeSessionAction::Update(moved));
                    }
                });
                ui.separator();
                if crate::native_titlebar::menu_action_icon(ui, t("Delete…"), None, true, Icon::Trash).clicked() {
                    self.confirmation = Some(Confirmation { id: profile.id.clone(), name: profile.name.clone(), group: false });
                    ui.close();
                }
            });
        }
    }

    fn show_group_menu(&mut self, ui: &mut egui::Ui, group: &SessionGroup, tree: &SessionTree<'_>,
        action: &mut Option<NativeSessionAction>) {
        let t = chrome::translator(ui.ctx());
        if crate::native_titlebar::menu_action_icon(ui, t("New session…"), None, true, Icon::Plus).clicked() {
            self.start_new_in(group.kind, Some(group.id.as_str()));
            ui.close();
        }
        if crate::native_titlebar::menu_action_icon(ui, t("New subgroup…"), None, true, Icon::NewFolder).clicked() {
            self.group_editor = Some(new_group(group.kind, Some(group.id.as_str())));
            ui.close();
        }
        ui.separator();
        if crate::native_titlebar::menu_action_icon(ui, t("Rename Group…"), None, true, Icon::Edit).clicked() {
            self.group_editor = Some(group.clone());
            ui.close();
        }
        crate::native_titlebar::menu_submenu_icon(ui, t("Move to"), Icon::Move, |ui| {
            let mut parent_id = group.parent_id.clone();
            group_options(ui, &mut parent_id, group.kind, tree.groups, Some(group.id.as_str()), t("No group"));
            if parent_id != group.parent_id {
                let mut moved = group.clone();
                moved.parent_id = parent_id;
                *action = Some(NativeSessionAction::SaveGroup(moved));
            }
        });
        if crate::native_titlebar::menu_action_icon(ui, t("Delete group…"), None, true, Icon::Trash).clicked() {
            self.confirmation = Some(Confirmation { id: group.id.clone(), name: group.name.clone(), group: true });
            ui.close();
        }
    }
    fn dialogs(&mut self, ctx: &egui::Context, profiles: &[SessionProfile], groups: &[SessionGroup],
        saved_commands: &[SavedCommand], serial_ports: &[SerialPortDesc]) -> Option<NativeSessionAction> {
        let t = chrome::translator(ctx);
        if let Some(confirm) = &self.confirmation {
            let group_impact = if confirm.group {
                let mut group_ids = HashSet::new();
                collect_group_subtree(groups, &confirm.id, &mut group_ids);
                let profile_ids: HashSet<&str> = profiles.iter().filter(|profile|
                    profile.group_id.as_deref().is_some_and(|id| group_ids.contains(id)))
                    .map(|profile| profile.id.as_str()).collect();
                let command_count = saved_commands.iter().filter(|command| match &command.scope {
                    CommandScope::Group { id } => group_ids.contains(id),
                    CommandScope::Profile { id } => profile_ids.contains(id.as_str()),
                    CommandScope::Global | CommandScope::Kind { .. } => false,
                }).count();
                let sessions = profile_ids.len();
                let subgroups = group_ids.len().saturating_sub(1);
                let description = if chrome::is_chinese(ctx) {
                    format!("将删除 {subgroups} 个子分组、{sessions} 个会话和 {command_count} 条已保存命令。")
                } else {
                    format!("This will delete {subgroups} descendant groups, {sessions} sessions, and {command_count} saved commands.")
                };
                (t("Delete Group"), description)
            } else {
                (t("Delete Session"), t("This removes the saved profile, credentials and its saved commands.").to_owned())
            };
            let (title, description) = group_impact;
            if let Some(delete) = chrome::confirm(ctx, "native-session-delete", title, &confirm.name, &description) {
                let confirm = self.confirmation.take()?;
                if delete {
                    if confirm.group { return Some(NativeSessionAction::DeleteGroup { group_id: confirm.id }); }
                    self.selected_id = None;
                    return Some(NativeSessionAction::Delete { profile_id: confirm.id });
                }
            }
        }
        if let Some(mut group) = self.group_editor.take() {
            let popup = egui::Modal::new(egui::Id::unique("native-session-group-editor")).show(ctx, |ui| {
                chrome::dialog_shell(ui);
                ui.set_width((ctx.content_rect().width() - 32.0).clamp(1.0, 417.0));
                ui.set_min_height(155.0);
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                let creating = group.id.is_empty();
                let title = if creating { "New Group" } else { "Edit Group" };

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.add(egui::Label::new(
                        egui::RichText::new(t(title)).size(chrome::text_size(ui, 0.0)).strong(),
                    ).selectable(false));
                });
                ui.separator();
                ui.add_space(4.0);

                ui.add_space(1.0);
                ui.add(egui::Label::new(t("Name")).selectable(false));
                let field_width = (ui.available_width() - 8.0).max(1.0);
                let field = ui.add_sized(
                    [field_width, 30.0],
                    egui::TextEdit::singleline(&mut group.name).hint_text(t("Group name")).align(egui::Align2::LEFT_CENTER),
                );

                let category = CATEGORIES.iter()
                    .find(|(_, kind)| same_group_category(*kind, group.kind))
                    .map_or("Shell", |(title, _)| *title);
                let mut location = format!("{} Sessions", t(category));
                if let Some(parent) = group.parent_id.as_deref()
                    .and_then(|id| groups.iter().find(|candidate| candidate.id == id)) {
                    location.push_str(" / ");
                    location.push_str(&group_path(parent, groups));
                }
                ui.add(egui::Label::new(
                    egui::RichText::new(format!("{} {location}", if chrome::is_chinese(ctx) { "位于" } else { "In" }))
                        .size(chrome::text_size(ui, -1.0)).weak(),
                ).selectable(false));

                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);
                let choice = chrome::footer_row(ui, |ui| {
                    let valid = !group.name.trim().is_empty();
                    let submit_label = t(if creating { "Create" } else { "Save" });
                    let submit = chrome::primary(ui, submit_label, valid).clicked()
                        || (valid && field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                    let cancel = chrome::secondary_button(ui, t("Cancel"), true).clicked();
                    let key_hint = if chrome::is_chinese(ctx) {
                        (t(if creating { "Create" } else { "Save" }).to_owned(), t("Cancel").to_owned())
                    } else if creating {
                        ("to create".to_owned(), "to cancel".to_owned())
                    } else {
                        ("to save".to_owned(), "to cancel".to_owned())
                    };
                    ui.horizontal(|ui| {
                        let key = |ui: &mut egui::Ui, label: &str| {
                            let visuals = ui.visuals();
                            egui::Frame::new()
                                .fill(visuals.faint_bg_color)
                                .stroke(egui::Stroke::new(1.0, visuals.widgets.inactive.bg_stroke.color))
                                .corner_radius(egui::CornerRadius::same(3))
                                .inner_margin(egui::Margin::symmetric(5, 1))
                                .show(ui, |ui| ui.label(egui::RichText::new(label).size(chrome::text_size(ui, -2.0))));
                        };
                        key(ui, "Enter");
                        ui.weak(format!(" {} · ", key_hint.0));
                        key(ui, "Esc");
                        ui.weak(format!(" {}", key_hint.1));
                    });
                    if cancel { Some(false) } else if submit { Some(true) } else { None }
                }).inner;
                choice
            });
            match popup.inner.or_else(|| popup.should_close().then_some(false)) {
                Some(true) => {
                    group.name = group.name.trim().to_owned();
                    return Some(NativeSessionAction::SaveGroup(group));
                }
                Some(false) => {}
                None => self.group_editor = Some(group),
            }
        }
        if let Some(mut editor) = self.editor.take() {
            let popup = egui::Modal::new(egui::Id::unique(("native-session-profile-editor", editor.instance))).show(ctx, |ui| {
                chrome::dialog_shell(ui);
                let viewport_height = ctx.content_rect().height();
                ui.set_width((ctx.content_rect().width() - 32.0).clamp(1.0, 560.0));
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                ui.set_max_height(viewport_height * 0.86);
                let mut choice = ProfileDialogChoice::Continue;
                let badge_color = profile_color(&editor.draft);
                let subtitle = profile_summary(ctx, &editor.draft);
                let badge_icon = match editor.draft.kind {
                    SessionKind::Ftp | SessionKind::Sftp => Icon::Folder,
                    SessionKind::Serial => Icon::CircuitBoard,
                    SessionKind::Local => Icon::Terminal,
                    _ => Icon::Server,
                };
                ui.horizontal(|ui| {
                    let (badge, _) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
                    ui.painter().rect_filled(badge, 9.0, badge_color.linear_multiply(0.16));
                    ui.painter().rect_stroke(badge, 9.0,
                        egui::Stroke::new(1.0, badge_color.linear_multiply(0.34)), egui::StrokeKind::Inside);
                    chrome::draw_icon(ui, badge.center(), badge_icon, badge_color);
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        let title = if editor.existing { t("Edit Session") } else { t("New Session") };
                        ui.add(egui::Label::new(egui::RichText::new(title).size(chrome::text_size(ui, 0.0)).strong()).selectable(false));
                        ui.add(egui::Label::new(egui::RichText::new(subtitle).monospace().size(chrome::text_size(ui, -1.0)).weak()).selectable(false).truncate());
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if chrome::action(ui, Icon::Close, t("Close"), true).clicked() { choice = ProfileDialogChoice::Cancel; }
                    });
                });
                ui.add_space(10.0);
                let max_height = (viewport_height * 0.64).min(520.0);
                egui::ScrollArea::vertical().id_salt(("session-editor-fields", editor.instance)).max_height(max_height)
                    .show(ui, |ui| edit_profile(ui, &mut editor.draft, profiles, groups, serial_ports));
                egui::Frame::new().fill(ui.visuals().faint_bg_color)
                    .inner_margin(egui::Margin { left: 12, right: 12, top: 8, bottom: 8 })
                    .show(ui, |ui| {
                        let draft = &editor.draft;
                        let validation = validation_error(draft);
                        if let Some(error) = validation {
                            ui.colored_label(ui.visuals().error_fg_color, t(error));
                        } else if let Some(error) = editor.error.as_deref() {
                            ui.colored_label(ui.visuals().error_fg_color, error);
                        }
                        ui.horizontal(|ui| {
                            if draft.kind == SessionKind::Serial
                                && chrome::action(ui, Icon::Refresh, t("Refresh serial ports"), true).clicked() {
                                choice = ProfileDialogChoice::RefreshPorts;
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if chrome::primary(ui, t(if editor.existing { "Save" } else { "Connect" }),
                                    validation.is_none() && (editor.existing || valid_connection(draft))).clicked() {
                                    choice = if editor.existing { ProfileDialogChoice::Save } else { ProfileDialogChoice::Connect };
                                }
                                if chrome::secondary_button(ui, t("Cancel"), true).clicked() { choice = ProfileDialogChoice::Cancel; }
                                ui.weak(t("Enter to confirm · Esc to cancel"));
                            });
                        });
                    });
                choice
            });
            let choice = if popup.should_close() { ProfileDialogChoice::Cancel } else { popup.inner };
            match choice {
                ProfileDialogChoice::Save => {
                    editor.error = None;
                    let profile = final_profile(editor.draft.clone());
                    self.editor = Some(editor);
                    return Some(if self.editor.as_ref().is_some_and(|editor| editor.existing) {
                        NativeSessionAction::Update(profile)
                    } else { NativeSessionAction::Create(profile) });
                }
                ProfileDialogChoice::Connect => {
                    editor.error = None;
                    let profile = final_profile(editor.draft.clone());
                    self.editor = Some(editor);
                    return Some(NativeSessionAction::CreateAndConnect(profile));
                }
                ProfileDialogChoice::RefreshPorts => {
                    self.editor = Some(editor);
                    return Some(NativeSessionAction::RefreshSerialPorts);
                }
                ProfileDialogChoice::Cancel => {
                    if profile_draft_changed(&editor) {
                        self.editor = Some(editor);
                        self.discard_prompt = true;
                        self.discard_prompt_focus = true;
                    }
                }
                ProfileDialogChoice::Continue => self.editor = Some(editor),
                ProfileDialogChoice::Discard | ProfileDialogChoice::KeepEditing => unreachable!(),
            }
        }
        if self.discard_prompt {
            let can_submit = self.editor.as_ref().is_some_and(|editor|
                validation_error(&editor.draft).is_none() && (editor.existing || valid_connection(&editor.draft)));
            let focus_continue = self.discard_prompt_focus;
            let popup = egui::Modal::new(egui::Id::unique("native-session-discard-prompt")).show(ctx, |ui| {
                chrome::dialog_shell(ui);
                ui.set_width((ctx.content_rect().width() - 32.0).clamp(1.0, 360.0));
                let chinese = chrome::is_chinese(ctx);
                ui.heading(if chinese { "放弃更改？" } else { "Discard changes?" });
                ui.label(if chinese { "此配置仍有未保存的更改。" } else { "This profile has unsaved changes." });
                ui.add_space(8.0);
                chrome::footer_row(ui, |ui| {
                    let mut choice = None;
                    if chrome::primary(ui, t(if self.editor.as_ref().is_some_and(|editor| editor.existing) { "Save" } else { "Connect" }), can_submit).clicked() {
                        choice = Some(if self.editor.as_ref().is_some_and(|editor| editor.existing) { ProfileDialogChoice::Save } else { ProfileDialogChoice::Connect });
                    }
                    let keep_editing = chrome::secondary_button(ui, t("Continue editing"), true);
                    if focus_continue { keep_editing.request_focus(); }
                    if keep_editing.clicked() { choice = Some(ProfileDialogChoice::KeepEditing); }
                    if chrome::danger_button(ui, if chinese { "放弃" } else { "Discard" }, true).clicked() {
                        choice = Some(ProfileDialogChoice::Discard);
                    }
                    choice
                }).inner
            });
            self.discard_prompt_focus = false;
            if let Some(choice) = popup.inner {
                self.discard_prompt = false;
                match choice {
                    ProfileDialogChoice::Discard => self.editor = None,
                    ProfileDialogChoice::Save | ProfileDialogChoice::Connect => {
                        if let Some(editor) = self.editor.as_mut() { editor.error = None; }
                        let editor = self.editor.as_ref()?;
                        let profile = final_profile(editor.draft.clone());
                        return Some(if choice == ProfileDialogChoice::Save {
                            if editor.existing { NativeSessionAction::Update(profile) } else { NativeSessionAction::Create(profile) }
                        } else { NativeSessionAction::CreateAndConnect(profile) });
                    }
                    ProfileDialogChoice::KeepEditing => {}
                    _ => unreachable!(),
                }
            } else if popup.should_close() {
                self.discard_prompt = false;
            }
        }
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProfileDialogChoice { Continue, Cancel, Save, Connect, RefreshPorts, Discard, KeepEditing }

fn profile_draft_changed(editor: &ProfileEditor) -> bool {
    editor.error.is_some() || serde_json::to_value(&editor.draft).ok() != serde_json::to_value(&editor.original).ok()
}

fn collect_group_subtree(groups: &[SessionGroup], root: &str, ids: &mut HashSet<String>) {
    if !ids.insert(root.to_owned()) { return; }
    for group in groups.iter().filter(|group| group.parent_id.as_deref() == Some(root)) {
        collect_group_subtree(groups, &group.id, ids);
    }
}

struct SessionTree<'a> {
    kind: SessionKind,
    groups: &'a [SessionGroup],
    profiles: &'a [SessionProfile],
    query: &'a str,
}

impl<'a> SessionTree<'a> {
    fn new(kind: SessionKind, groups: &'a [SessionGroup], profiles: &'a [SessionProfile], query: &'a str) -> Self {
        Self { kind, groups, profiles, query }
    }

    fn parent(&self, id: Option<&'a str>) -> Option<&'a str> {
        id.filter(|id| self.groups.iter().any(|g| g.id == *id && same_group_category(g.kind, self.kind)))
    }

    fn children<'b>(&'b self, parent: Option<&'b str>) -> Vec<&'a SessionGroup> {
        let mut children: Vec<_> = self.groups.iter().filter(|g| same_group_category(g.kind, self.kind)
            && self.parent(g.parent_id.as_deref()) == parent
            && (self.query.is_empty() || self.matches(&g.name) || self.has_matching_descendant(Some(g.id.as_str())))).collect();
        children.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        children
    }

    fn profiles_in<'b>(&'b self, group: Option<&'b str>) -> Vec<&'a SessionProfile> {
        let mut profiles: Vec<_> = self.profiles.iter().filter(|p| same_group_category(p.kind, self.kind)
            && self.parent(p.group_id.as_deref()) == group
            && (self.matches(&p.name) || p.host.as_deref().is_some_and(|host| self.matches(host))
                || p.port_name.as_deref().is_some_and(|port| self.matches(port)))).collect();
        profiles.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        profiles
    }

    fn matches(&self, text: &str) -> bool { self.query.is_empty() || text.to_lowercase().contains(self.query) }

    fn has_matching_descendant(&self, parent: Option<&str>) -> bool {
        !self.profiles_in(parent).is_empty()
            || self.groups.iter().any(|group| same_group_category(group.kind, self.kind)
                && self.parent(group.parent_id.as_deref()) == parent
                && (self.matches(&group.name) || self.has_matching_descendant(Some(group.id.as_str()))))
    }

    fn count(&self, parent: Option<&str>) -> usize {
        self.profiles_in(parent).len() + self.children(parent).iter().map(|group| self.count(Some(group.id.as_str()))).sum::<usize>()
    }
}

fn tree_row(ui: &mut egui::Ui, id: egui::Id, depth: usize, text: &str, open: Option<bool>,
    color: Option<egui::Color32>, count: Option<usize>, selected: bool, action_width: f32) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_HEIGHT), egui::Sense::hover());
    let row = ui.interact(rect, id, egui::Sense::click());
    chrome::row_background(ui, &row, rect.shrink2(egui::vec2(3.0, 0.0)), selected);
    let foreground = if selected { ui.visuals().selection.stroke.color }
        else if open.is_some() { ui.visuals().weak_text_color() }
        else { ui.visuals().text_color() };
    let muted = if selected { foreground } else { ui.visuals().weak_text_color() };
    let left = rect.left() + 12.0 + depth.min(4) as f32 * 14.0;
    let y = rect.center().y;
    let mut text_left = left;
    if let Some(open) = open {
        let caret: [(f32, f32); 3] = if open { [(-3.5, -1.5), (0.0, 2.0), (3.5, -1.5)] }
            else { [(-1.5, -3.5), (2.0, 0.0), (-1.5, 3.5)] };
        ui.painter().add(egui::Shape::line(caret.into_iter().map(|(x, dy)| egui::pos2(left + x, y + dy)).collect(), egui::Stroke::new(1.3, muted)));
        text_left += 11.0;
        if depth > 0 {
            chrome::draw_icon(ui, egui::pos2(text_left + 7.0, y), Icon::Folder, muted);
            text_left += 18.0;
        }
    } else if let Some(color) = color {
        let marker = egui::Rect::from_center_size(egui::pos2(left + 4.0, y), egui::vec2(8.0, 8.0));
        ui.painter().rect_filled(marker, 3.0, color);
        text_left += 16.0;
    }
    let right = rect.right() - 11.0;
    let end = if count.is_some() { right - 27.0 - action_width } else { right - action_width };
    let text_rect = egui::Rect::from_min_max(egui::pos2(text_left, rect.top()), egui::pos2(end, rect.bottom()));
    let mut truncated_group = false;
    if depth == 0 && open.is_some() {
        ui.scope_builder(egui::UiBuilder::new().max_rect(text_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
                ui.add(egui::Label::new(egui::RichText::new(text).size(chrome::text_size(ui, -1.0)).strong().color(foreground))
                    .selectable(false).halign(egui::Align::Min));
            });
    } else {
        let text_size = if depth == 0 { chrome::text_size(ui, -1.0) } else { chrome::text_size(ui, -0.5) };
        chrome::row_text(ui, text_rect, text, text_size, foreground, false);
        truncated_group = depth > 0 && open.is_some()
            && ui.painter().layout_no_wrap(text.to_owned(), egui::FontId::proportional(text_size), foreground).size().x > text_rect.width();
    }
    if let Some(count) = count {
        chrome::row_text(ui, egui::Rect::from_min_max(egui::pos2(end, rect.top()), egui::pos2(right - action_width, rect.bottom())),
            &count.to_string(), chrome::text_size(ui, -2.0), muted, true);
    }
    if truncated_group { row.on_hover_text(text) } else { row }
}
#[derive(Clone, Copy)]
enum ProfileRowAction { Edit, Delete }

fn profile_row_actions(ui: &mut egui::Ui, row: &egui::Response, id: egui::Id, visible: bool) -> Option<ProfileRowAction> {
    let right = row.rect.right() - 5.0;
    let top = row.rect.center().y - 12.0;
    let mut clicked = None;
    for (index, icon, label, action) in [
        (0, Icon::Edit, "Edit", ProfileRowAction::Edit),
        (1, Icon::Trash, "Delete", ProfileRowAction::Delete),
    ] {
        if !visible { continue; }
        let rect = egui::Rect::from_min_size(egui::pos2(right - (2 - index) as f32 * 24.0, top), egui::vec2(24.0, 24.0));
        let response = ui.interact(rect, id.with(("profile-action", index)), egui::Sense::click());
        let foreground = if response.hovered() { ui.visuals().text_color() } else { ui.visuals().weak_text_color() };
        if response.hovered() { ui.painter().rect_filled(rect, 6.0, ui.visuals().widgets.hovered.weak_bg_fill); }
        chrome::draw_icon(ui, rect.center(), icon, foreground);
        if response.clicked() { clicked = Some(action); }
        let _ = response.on_hover_text(chrome::tr(ui.ctx(), label));
    }
    clicked
}


fn row_key(ui: &egui::Ui, row: &egui::Response, key: egui::Key) -> bool {
    row.has_focus() && ui.input(|i| i.key_pressed(key))
}

fn menu_item(ui: &mut egui::Ui, title: &str, icon: Icon) -> bool {
    let clicked = crate::native_titlebar::menu_action_icon(ui, title, None, true, icon).clicked();
    if clicked { ui.close(); }
    clicked
}

fn profile_color(profile: &SessionProfile) -> egui::Color32 {
    profile.color.as_deref().and_then(chrome::hex_color).unwrap_or_else(|| {
        let seed = if profile.id.is_empty() { &profile.name } else { &profile.id };
        let hash = seed.encode_utf16().fold(0u32, |hash, unit| hash.wrapping_mul(31).wrapping_add(u32::from(unit)));
        chrome::color(SESSION_COLORS[hash as usize % SESSION_COLORS.len()])
    })
}

fn profile_description(ctx: &egui::Context, profile: &SessionProfile) -> String {
    match profile.kind {
        SessionKind::Local => profile.shell.as_deref().unwrap_or(chrome::tr(ctx, "Default shell")).to_owned(),
        SessionKind::Serial => {
            let port = profile.port_name.as_deref().unwrap_or(chrome::tr(ctx, "Serial"));
            let baud = profile.baud_rate.unwrap_or(115_200);
            if chrome::is_chinese(ctx) { format!("{port} · {baud} 波特") } else { format!("{} · {} baud", port, baud) }
        },
        kind => format!("{} · {}:{}", chrome::tr(ctx, kind_label(kind)), profile.host.as_deref().unwrap_or(""), profile.port.unwrap_or(default_port(kind))),
    }
}
fn profile_summary(ctx: &egui::Context, profile: &SessionProfile) -> String {
    let name = chrome::tr(ctx, kind_label(profile.kind));
    match profile.kind {
        SessionKind::Local => {
            let shell = profile.shell.as_deref().map(str::trim).filter(|shell| !shell.is_empty())
                .unwrap_or(if cfg!(windows) { "%COMSPEC%" } else { "$SHELL" });
            format!("{name} · {shell}")
        }
        SessionKind::Serial => match profile.port_name.as_deref().map(str::trim).filter(|port| !port.is_empty()) {
            Some(port) => {
                let baud = profile.baud_rate.unwrap_or(115_200);
                if chrome::is_chinese(ctx) { format!("{name} · {port} · {baud} 波特") }
                else { format!("{name} · {port} · {baud} baud") }
            }
            None => format!("{name} · {}", chrome::tr(ctx, "No port selected")),
        },
        kind => match profile.host.as_deref().map(str::trim).filter(|host| !host.is_empty()) {
            Some(host) => {
                let user = profile.username.as_deref().map(str::trim).filter(|user| !user.is_empty())
                    .map(|user| format!("{user}@")).unwrap_or_default();
                format!("{name} · {user}{host}:{}", profile.port.unwrap_or(default_port(kind)))
            }
            None => format!("{name} · {}", chrome::tr(ctx, "No host yet")),
        },
    }
}

fn new_group(kind: SessionKind, parent: Option<&str>) -> SessionGroup {
    SessionGroup { id: String::new(), name: String::new(), kind, parent_id: parent.map(str::to_owned) }
}

fn popup_select(ui: &mut egui::Ui, id: impl egui::AsIdSalt, selected: &str, add_options: impl FnOnce(&mut egui::Ui)) {
    let width = ui.available_width().min(320.0).max(1.0);
    let response = ui.add_sized([width, 30.0], egui::Button::new(selected).wrap());
    let popup_id = response.id.with(id);
    egui::Popup::from_toggle_button_response(&response).id(popup_id).show(|ui| {
        ui.set_min_width(width);
        ui.set_max_width((ui.ctx().content_rect().width() - 24.0).max(width));
        egui::ScrollArea::vertical().max_height((ui.ctx().content_rect().height() - 48.0).clamp(80.0, 360.0))
            .show(ui, add_options);
    });
}

fn session_color_picker(ui: &mut egui::Ui, color: &mut Option<String>) {
    let selected = color.as_deref().and_then(|value| u32::from_str_radix(value.trim_start_matches('#'), 16).ok());
    let size = 20.0;
    let gap = 6.0;
    for row in 0..2 {
        ui.horizontal(|ui| {
            for index in row * 8..((row + 1) * 8).min(SESSION_COLORS.len()) {
                let rgb = SESSION_COLORS[index];
                let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::click());
                ui.painter().circle_filled(rect.center(), size * 0.5, chrome::color(rgb));
                if selected == Some(rgb) {
                    ui.painter().circle_stroke(rect.center(), size * 0.5 + 1.5,
                        egui::Stroke::new(1.5, ui.visuals().selection.bg_fill));
                } else if response.hovered() {
                    ui.painter().circle_stroke(rect.center(), size * 0.5 + 1.5,
                        egui::Stroke::new(1.0, ui.visuals().widgets.hovered.fg_stroke.color));
                }
                if response.clicked() {
                    *color = (selected != Some(rgb)).then(|| format!("#{rgb:06x}"));
                }
                ui.add_space(gap);
            }
        });
        ui.add_space(4.0);
    }
}

fn group_picker(ui: &mut egui::Ui, id: impl egui::AsIdSalt, parent: &mut Option<String>, kind: SessionKind,
    groups: &[SessionGroup], exclude: Option<&str>) {
    let selected = parent.as_deref().and_then(|id| groups.iter().find(|g| g.id == id))
        .map_or_else(|| chrome::tr(ui.ctx(), "No group").to_owned(), |group| group_path(group, groups));
    let root_label = chrome::tr(ui.ctx(), "No group");
    popup_select(ui, id, &selected, |ui| group_options(ui, parent, kind, groups, exclude, root_label));
}

fn group_path(group: &SessionGroup, groups: &[SessionGroup]) -> String {
    let mut names = vec![group.name.as_str()];
    let mut ancestor = group.parent_id.as_deref().and_then(|id| groups.iter().find(|node| node.id == id));
    while let Some(node) = ancestor {
        if names.len() == groups.len() { break; }
        names.push(node.name.as_str());
        ancestor = node.parent_id.as_deref().and_then(|id| groups.iter().find(|parent| parent.id == id));
    }
    names.reverse();
    names.join(" / ")
}

fn group_options(ui: &mut egui::Ui, parent: &mut Option<String>, kind: SessionKind,
    groups: &[SessionGroup], exclude: Option<&str>, root_label: &str) {
    if crate::native_titlebar::menu_radio(ui, parent.is_none(), root_label).clicked() {
        *parent = None;
    }
    for group in groups.iter().filter(|g| same_group_category(g.kind, kind)) {
        let mut ancestor = Some(group);
        let mut names = Vec::new();
        while let Some(node) = ancestor {
            if exclude == Some(node.id.as_str()) || names.len() == groups.len() { break; }
            names.push(node.name.as_str());
            ancestor = node.parent_id.as_deref().and_then(|id| groups.iter().find(|g| g.id == id));
        }
        if ancestor.is_some() { continue; }
        names.reverse();
        if crate::native_titlebar::menu_radio(ui, parent.as_deref() == Some(group.id.as_str()), &names.join(" / ")).clicked()
            && parent.as_deref() != Some(group.id.as_str()) {
            *parent = Some(group.id.clone());
        }
    }
}








fn validation_error(profile: &SessionProfile) -> Option<&'static str> {
    if supports_locale(profile.kind) && profile.locale.as_deref().is_some_and(|locale| {
        let locale = locale.trim();
        !locale.is_empty() && !crate::session::locale::is_locale_name(locale)
    }) { return Some("Enter a locale name such as en_US.UTF-8 or C.UTF-8."); }
    if profile.kind == SessionKind::Serial && profile.baud_rate == Some(0) {
        return Some("Enter a positive baud rate.");
    }
    None
}

fn valid_connection(profile: &SessionProfile) -> bool {
    let present = |text: &Option<String>| text.as_deref().is_some_and(|text| !text.trim().is_empty());
    match profile.kind {
        SessionKind::Local => true,
        SessionKind::Serial => present(&profile.port_name),
        _ => present(&profile.host),
    }
}

fn final_profile(mut profile: SessionProfile) -> SessionProfile {
    profile.name = profile.name.trim().to_owned();
    if profile.name.is_empty() {
        profile.name = match profile.kind {
            SessionKind::Local => "Local Shell".to_owned(),
            SessionKind::Serial => profile.port_name.clone().unwrap_or_else(|| "Serial".to_owned()),
            kind => profile.host.clone().unwrap_or_else(|| kind_label(kind).to_owned()),
        };
    }
    if is_terminal(profile.kind) {
        let encoding = encoding_label(&profile.encoding);
        profile.encoding = (!encoding.eq_ignore_ascii_case(DEFAULT_ENCODING))
            .then(|| encoding.to_ascii_lowercase());
    } else {
        profile.encoding = None;
        profile.backspace = None;
        profile.record = false;
        profile.record_dir = None;
    }
    profile.locale = profile.locale.filter(|_| supports_locale(profile.kind))
        .and_then(|locale| {
            let locale = locale.trim();
            (!locale.is_empty()).then(|| locale.to_owned())
        });
    profile
}

fn is_terminal(kind: SessionKind) -> bool {
    !matches!(kind, SessionKind::Ftp | SessionKind::Sftp)
}

fn supports_locale(kind: SessionKind) -> bool {
    matches!(kind, SessionKind::Local | SessionKind::Ssh)
}

fn encoding_label(encoding: &Option<String>) -> &str {
    encoding.as_deref().map(str::trim).filter(|label| !label.is_empty()).unwrap_or(DEFAULT_ENCODING)
}

fn encoding_picker(ui: &mut egui::Ui, encoding: &mut Option<String>) {
    let label = encoding_label(encoding);
    let known = TERMINAL_ENCODINGS.iter().find(|(key, _)| label.eq_ignore_ascii_case(key));
    let selected = known.map_or(label, |(_, name)| name);
    let mut choice = None;
    egui::ComboBox::from_id_salt("native-session-encoding")
        .width(ui.available_width())
        .selected_text(selected)
        .show_ui(ui, |ui| {
            if known.is_none() && ui.selectable_label(true, label).clicked() {
                ui.close();
            }
            for (key, name) in TERMINAL_ENCODINGS {
                if ui.selectable_label(label.eq_ignore_ascii_case(key), name).clicked() {
                    choice = Some(key);
                    ui.close();
                }
            }
        });
    if let Some(key) = choice {
        *encoding = (key != DEFAULT_ENCODING).then(|| key.to_owned());
    }
}

fn locale_picker(ui: &mut egui::Ui, locale: &mut Option<String>) {
    let automatic = chrome::tr(ui.ctx(), "Automatic");
    let mut text = locale.take().unwrap_or_default();
    ui.horizontal(|ui| {
        let button_width = 26.0;
        let width = (ui.available_width() - button_width - ui.spacing().item_spacing.x).max(1.0);
        ui.add_sized([width, ui.spacing().interact_size.y], egui::TextEdit::singleline(&mut text)
            .hint_text(automatic));
        let menu = ui.add_sized([button_width, ui.spacing().interact_size.y], egui::Button::new("▾"));
        egui::Popup::from_toggle_button_response(&menu).show(|ui| {
            if ui.selectable_label(text.trim().is_empty(), automatic).clicked() {
                text.clear();
                ui.close();
            }
            for suggestion in LOCALE_SUGGESTIONS {
                if ui.selectable_label(text.trim() == suggestion, suggestion).clicked() {
                    text.clear();
                    text.push_str(suggestion);
                    ui.close();
                }
            }
        });
    });
    *locale = (!text.is_empty()).then_some(text);
}


fn edit_profile(
    ui: &mut egui::Ui,
    profile: &mut SessionProfile,
    profiles: &[SessionProfile],
    groups: &[SessionGroup],
    serial_ports: &[SerialPortDesc],
) {
    let t = chrome::translator(ui.ctx());
    card(ui, |ui| {
        card_header(ui, t("Session"), t("Identity and protocol"));
        field(ui, "Protocol", |ui| kind_tiles(ui, &mut profile.kind));
        let (name, color) = (&mut profile.name, &mut profile.color);
        two_col(ui,
            |ui| field(ui, "Name", |ui| {
                ui.add(egui::TextEdit::singleline(name)
                    .hint_text(t("Automatic")).desired_width(f32::INFINITY));
            }),
            |ui| field(ui, "Color", |ui| session_color_picker(ui, color)));
        field(ui, "Group", |ui| {
            group_picker(ui, "profile-group", &mut profile.group_id, profile.kind, groups, None);
        });
    });

    ui.add_space(14.0);
    match profile.kind {
        SessionKind::Local => {
            card(ui, |ui| {
                card_header(ui, t("Shell"), t("Command and directory"));
                field(ui, "Shell command", |ui| optional_text_inline(ui, &mut profile.shell));
                field(ui, "Working directory", |ui| optional_text_inline(ui, &mut profile.cwd));
            });
        }
        SessionKind::Serial => {
            card(ui, |ui| {
                card_header(ui, t("Serial connection"), t("Device and data format"));
                field(ui, "Detected port", |ui| {
                    let selected = profile.port_name.as_deref().unwrap_or(t("Choose a port")).to_owned();
                    egui::ComboBox::from_id_salt("native-serial-port").width(ui.available_width().min(300.0))
                        .selected_text(selected).show_ui(ui, |ui| {
                            egui::ScrollArea::vertical().max_height((ui.ctx().content_rect().height() - 48.0).clamp(80.0, 320.0))
                                .show(ui, |ui| {
                                    for port in serial_ports {
                                        let label = format!("{} ({})", port.port_name, port.port_type);
                                        let selected = profile.port_name.as_deref() == Some(port.port_name.as_str());
                                        if crate::native_titlebar::menu_radio(ui, selected, &label).clicked() {
                                            profile.port_name = Some(port.port_name.clone());
                                        }
                                    }
                                });
                        });
                });
                two_col(ui,
                    |ui| field(ui, "Baud rate", |ui| number_field(ui, &mut profile.baud_rate, 115_200)),
                    |ui| field(ui, "Data bits", |ui| number_bits(ui, &mut profile.data_bits, 8)));
                two_col(ui,
                    |ui| field(ui, "Stop bits", |ui| number_bits(ui, &mut profile.stop_bits, 1)),
                    |ui| field(ui, "Parity", |ui| {
                        let selected = match profile.parity.as_deref().unwrap_or("none") {
                            "odd" => "Odd (O)", "even" => "Even (E)", _ => "None (N)",
                        };
                        egui::ComboBox::from_id_salt("native-serial-parity").width(ui.available_width().min(208.0))
                            .selected_text(t(selected)).show_ui(ui, |ui| {
                                for (key, text) in [("none", "None (N)"), ("odd", "Odd (O)"), ("even", "Even (E)")] {
                                    let label = t(text);
                                    if crate::native_titlebar::menu_radio(ui, profile.parity.as_deref().unwrap_or("none") == key, label).clicked() {
                                        profile.parity = Some(key.to_owned());
                                    }
                                }
                            });
                    }));
                field(ui, "Flow control", |ui| {
                    let selected = match profile.flow_control.as_deref().unwrap_or("none") {
                        "software" => "XON/XOFF (software)", "hardware" => "RTS/CTS (hardware)", _ => "None",
                    };
                    egui::ComboBox::from_id_salt("native-serial-flow-control").width(ui.available_width().min(208.0))
                        .selected_text(t(selected)).show_ui(ui, |ui| {
                            for (key, text) in [("none", "None"), ("software", "XON/XOFF (software)"), ("hardware", "RTS/CTS (hardware)")] {
                                let label = t(text);
                                if crate::native_titlebar::menu_radio(ui, profile.flow_control.as_deref().unwrap_or("none") == key, label).clicked() {
                                    profile.flow_control = Some(key.to_owned());
                                }
                            }
                        });
                });
            });
        }
        SessionKind::Ssh | SessionKind::Sftp | SessionKind::Ftp | SessionKind::Telnet => {
            let remote = matches!(profile.kind, SessionKind::Ssh | SessionKind::Telnet);
            card(ui, |ui| {
                card_header(ui, t(match profile.kind {
                    SessionKind::Ssh => "SSH connection",
                    SessionKind::Sftp => "SFTP connection",
                    SessionKind::Ftp => "FTP connection",
                    _ => "Telnet connection",
                }), t("Server and authentication"));
                if remote || matches!(profile.kind, SessionKind::Ftp | SessionKind::Sftp) {
                    field(ui, "Protocol", |ui| protocol_tabs(ui, profile));
                }
                two_col(ui,
                    |ui| field(ui, "Host", |ui| optional_text_inline(ui, &mut profile.host)),
                    |ui| field(ui, "Port", |ui| number_field_port(ui, &mut profile.port, default_port(profile.kind))));
                two_col(ui,
                    |ui| field(ui, "Username", |ui| optional_text_inline(ui, &mut profile.username)),
                    |ui| field(ui, "Authentication", |ui| {
                        let selected = t(auth_label(profile.auth.unwrap_or_default())).to_owned();
                        popup_select(ui, "native-session-auth", &selected, |ui| {
                            for auth in [AuthKind::Password, AuthKind::PublicKey, AuthKind::Agent] {
                                let label = t(auth_label(auth));
                                if crate::native_titlebar::menu_radio(ui, profile.auth.unwrap_or_default() == auth, label).clicked() {
                                    profile.auth = Some(auth);
                                }
                            }
                        });
                    }));
                match profile.auth.unwrap_or_default() {
                    AuthKind::Password => field(ui, "Password", |ui| optional_secret_inline(ui, &mut profile.password)),
                    AuthKind::PublicKey => {
                        field(ui, "Private key file", |ui| optional_text_inline(ui, &mut profile.private_key_path));
                        field(ui, "Key passphrase", |ui| optional_secret_inline(ui, &mut profile.passphrase));
                    }
                    AuthKind::Agent => {}
                }
                if remote { field(ui, "Jump host", |ui| jump_picker_inline(ui, profile, profiles)); }
            });
        }
    }

    if !is_terminal(profile.kind) {
        return;
    }
    ui.add_space(14.0);
    card(ui, |ui| {
        card_header(ui, t("Terminal options"), t("Encoding and recording"));
        if supports_locale(profile.kind) {
            two_col(ui,
                |ui| field(ui, "Encoding", |ui| encoding_picker(ui, &mut profile.encoding)),
                |ui| field(ui, "Locale (LANG)", |ui| locale_picker(ui, &mut profile.locale)));
        } else {
            field(ui, "Encoding", |ui| encoding_picker(ui, &mut profile.encoding));
        }
        field(ui, "Backspace", |ui| {
            let selected = match profile.backspace.as_deref() {
                Some("controlH") => t("Ctrl-H"), _ => t("Delete (^?)"),
            };
            egui::ComboBox::from_id_salt("native-session-backspace").width(ui.available_width().min(208.0))
                .selected_text(selected).show_ui(ui, |ui| {
                    let delete = t("Delete (^?)");
                    if crate::native_titlebar::menu_radio(ui, profile.backspace.is_none(), delete).clicked() {
                        profile.backspace = None;
                    }
                    let ctrl_h = t("Ctrl-H");
                    if crate::native_titlebar::menu_radio(ui, profile.backspace.as_deref() == Some("controlH"), ctrl_h).clicked() {
                        profile.backspace = Some("controlH".to_owned());
                    }
                });
        });
        ui.checkbox(&mut profile.record, t("Record session output"));
        if profile.record {
            field(ui, "Recording folder", |ui| optional_text_inline(ui, &mut profile.record_dir));
        }
    });
}

fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let fill = ui.visuals().faint_bg_color;
    egui::Frame::new()
        .fill(fill)
        .stroke(egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color))
        .corner_radius(10)
        .inner_margin(egui::Margin { left: 14, right: 14, top: 13, bottom: 14 })
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 7.0);
            ui.spacing_mut().interact_size.y = 30.0;
            add(ui);
        });
}

fn card_header(ui: &mut egui::Ui, title: &str, meta: &str) {
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(egui::RichText::new(title).size(chrome::text_size(ui, -1.0)).strong()).selectable(false));
        chrome::footer_row(ui, |ui| {
            if !meta.is_empty() {
                ui.add(egui::Label::new(egui::RichText::new(meta).size(chrome::text_size(ui, -3.0)).weak()).selectable(false));
            }
        });
    });
    ui.add_space(9.0);
}

fn field(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.add(egui::Label::new(egui::RichText::new(chrome::tr(ui.ctx(), label)).size(chrome::text_size(ui, 0.0)).color(ui.visuals().text_color())).selectable(false));
    ui.add_space(4.0);
    add(ui);
    ui.add_space(2.0);
}

fn two_col(ui: &mut egui::Ui, left: impl FnOnce(&mut egui::Ui), right: impl FnOnce(&mut egui::Ui)) {
    let gap = 12.0;
    let available = ui.available_width();
    if available < 440.0 {
        ui.vertical(|ui| {
            left(ui);
            right(ui);
        });
        return;
    }
    let width = ((available - gap) * 0.5).max(1.0);
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(egui::vec2(width, 0.0),
            egui::Layout::top_down(egui::Align::LEFT), left);
        ui.add_space(gap);
        ui.allocate_ui_with_layout(egui::vec2(width, 0.0),
            egui::Layout::top_down(egui::Align::LEFT), right);
    });
}

fn optional_text_inline(ui: &mut egui::Ui, value: &mut Option<String>) {
    let mut text = value.take().unwrap_or_default();
    if ui.add(egui::TextEdit::singleline(&mut text).desired_width(f32::INFINITY)).changed() || !text.is_empty() {
        *value = (!text.is_empty()).then_some(text);
    }
}

fn optional_secret_inline(ui: &mut egui::Ui, value: &mut Option<String>) {
    let mut text = value.take().unwrap_or_default();
    if ui.add(egui::TextEdit::singleline(&mut text).password(true).desired_width(f32::INFINITY)).changed() || !text.is_empty() {
        *value = Some(text);
    }
}

fn number_field(ui: &mut egui::Ui, value: &mut Option<u32>, default: u32) {
    let mut number = (*value).unwrap_or(default);
    if ui.add(egui::DragValue::new(&mut number).range(1..=u32::MAX)).changed() {
        *value = Some(number);
    }
}

fn number_bits(ui: &mut egui::Ui, value: &mut Option<u8>, default: u8) {
    let mut number = (*value).unwrap_or(default);
    if ui.add(egui::DragValue::new(&mut number).range(1..=32)).changed() {
        *value = Some(number);
    }
}

fn number_field_port(ui: &mut egui::Ui, value: &mut Option<u16>, default: u16) {
    let mut port = (*value).unwrap_or(default);
    if ui.add(egui::DragValue::new(&mut port).range(1..=u16::MAX)).changed() {
        *value = Some(port);
    }
}

fn jump_picker_inline(ui: &mut egui::Ui, profile: &mut SessionProfile, profiles: &[SessionProfile]) {
    let selected = profile.jump_profile_id.as_deref().map(|id| {
        profiles.iter().find(|p| p.id == id).map_or(chrome::tr(ui.ctx(), "Missing profile").to_owned(), |p| p.name.clone())
    }).unwrap_or_else(|| chrome::tr(ui.ctx(), "Direct connection").to_owned());
    egui::ComboBox::from_id_salt("native-session-jump-host").width(ui.available_width().min(320.0))
        .selected_text(selected).show_ui(ui, |ui| {
            egui::ScrollArea::vertical().max_height((ui.ctx().content_rect().height() - 48.0).clamp(80.0, 320.0))
                .show(ui, |ui| {
                    let direct = chrome::tr(ui.ctx(), "Direct connection");
                    if crate::native_titlebar::menu_radio(ui, profile.jump_profile_id.is_none(), direct).clicked() {
                        profile.jump_profile_id = None;
                    }
                    for other in profiles.iter().filter(|p| p.id != profile.id) {
                        let selected = profile.jump_profile_id.as_deref() == Some(other.id.as_str());
                        if crate::native_titlebar::menu_radio(ui, selected, &other.name).clicked() {
                            profile.jump_profile_id = Some(other.id.clone());
                        }
                    }
                });
        });
}

fn protocol_tabs(ui: &mut egui::Ui, profile: &mut SessionProfile) {
    let choices = if matches!(profile.kind, SessionKind::Ftp | SessionKind::Sftp) {
        [(SessionKind::Sftp, "SFTP (over SSH)"), (SessionKind::Ftp, "FTP")]
    } else {
        [(SessionKind::Ssh, "SSH"), (SessionKind::Telnet, "Telnet")]
    };
    let gap = 8.0;
    let width = ((ui.available_width() - gap) * 0.5).max(60.0);
    ui.horizontal(|ui| {
        for (index, (kind, label)) in choices.into_iter().enumerate() {
            if index > 0 { ui.add_space(gap); }
            let selected = profile.kind == kind;
            let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 26.0), egui::Sense::click());
            let hovered = response.hovered();
            let fill = if selected { ui.visuals().selection.bg_fill.gamma_multiply(0.22) }
                else if hovered { ui.visuals().widgets.hovered.weak_bg_fill }
                else { ui.visuals().extreme_bg_color };
            let border = if selected { ui.visuals().selection.bg_fill } else { ui.visuals().widgets.inactive.bg_stroke.color };
            ui.painter().rect(rect, 5.0, fill, egui::Stroke::new(1.0, border), egui::StrokeKind::Inside);
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER,
                chrome::tr(ui.ctx(), label), egui::FontId::proportional(chrome::text_size(ui, -2.0)), ui.visuals().text_color());
            if response.clicked() && !selected {
                let old_default = default_port(profile.kind);
                if profile.port == Some(old_default) {
                    profile.port = Some(default_port(kind));
                }
                profile.kind = kind;
            }
        }
    });
}

fn kind_tiles(ui: &mut egui::Ui, kind: &mut SessionKind) {
    let available = ui.available_width();
    let columns = if available >= 440.0 { 4 } else { 2 };
    let gap = ui.spacing().item_spacing.x;
    let width = ((available - gap * (columns - 1) as f32) / columns as f32).max(1.0);
    let subtitle = |category: SessionKind| match category {
        SessionKind::Ssh => "Remote shell",
        SessionKind::Ftp => "File transfer",
        SessionKind::Serial => "Device port",
        _ => "Local shell",
    };
    let icon = |category: SessionKind| match category {
        SessionKind::Ssh => Icon::Server,
        SessionKind::Ftp => Icon::Folder,
        SessionKind::Serial => Icon::CircuitBoard,
        _ => Icon::Terminal,
    };
    ui.horizontal_wrapped(|ui| {
        for (title, category) in CATEGORIES {
            let selected = same_group_category(*kind, category);
            let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 68.0), egui::Sense::click());
            let hovered = response.hovered();
            let accent = ui.visuals().selection.bg_fill;
            let fill = if selected { accent.gamma_multiply(0.14) }
                else if hovered { ui.visuals().widgets.hovered.weak_bg_fill }
                else { ui.visuals().extreme_bg_color };
            let border = if selected { accent }
                else if hovered { ui.visuals().widgets.hovered.fg_stroke.color }
                else { ui.visuals().widgets.inactive.bg_stroke.color };
            ui.painter().rect(rect, 9.0, fill, egui::Stroke::new(1.0, border), egui::StrokeKind::Inside);
            let icon_color = if selected || hovered { accent } else { ui.visuals().weak_text_color() };
            chrome::draw_icon(ui, egui::pos2(rect.center().x, rect.top() + 16.0), icon(category), icon_color);
            ui.painter().text(egui::pos2(rect.center().x, rect.top() + 39.0), egui::Align2::CENTER_CENTER,
                chrome::tr(ui.ctx(), title), egui::FontId::proportional(chrome::text_size(ui, -2.0)), ui.visuals().text_color());
            ui.painter().text(egui::pos2(rect.center().x, rect.top() + 54.0), egui::Align2::CENTER_CENTER,
                chrome::tr(ui.ctx(), subtitle(category)), egui::FontId::proportional(chrome::text_size(ui, -4.0)), ui.visuals().weak_text_color());
            if response.clicked() && !selected { *kind = category; }
        }
    });
}

fn same_group_category(a: SessionKind, b: SessionKind) -> bool {
    fn category(kind: SessionKind) -> SessionKind {
        match kind {
            SessionKind::Sftp => SessionKind::Ftp,
            SessionKind::Telnet => SessionKind::Ssh,
            other => other,
        }
    }
    category(a) == category(b)
}

fn new_profile(kind: SessionKind) -> SessionProfile {
    SessionProfile {
        id: String::new(),
        name: String::new(),
        kind,
        color: None,
        group_id: None,
        encoding: None,
        locale: None,
        backspace: None,
        record: false,
        record_dir: None,
        shell: None,
        cwd: None,
        host: None,
        port: None,
        username: None,
        auth: None,
        password: None,
        private_key_path: None,
        passphrase: None,
        jump_profile_id: None,
        port_name: None,
        baud_rate: None,
        data_bits: None,
        stop_bits: None,
        parity: None,
        flow_control: None,
    }
}

fn default_port(kind: SessionKind) -> u16 {
    match kind {
        SessionKind::Ssh | SessionKind::Sftp => 22,
        SessionKind::Ftp => 21,
        SessionKind::Telnet => 23,
        SessionKind::Local | SessionKind::Serial => 1,
    }
}

fn kind_label(kind: SessionKind) -> &'static str {
    match kind {
        SessionKind::Local => "Local",
        SessionKind::Ssh => "SSH",
        SessionKind::Ftp => "FTP",
        SessionKind::Sftp => "SFTP",
        SessionKind::Telnet => "Telnet",
        SessionKind::Serial => "Serial",
    }
}

fn auth_label(auth: AuthKind) -> &'static str {
    match auth {
        AuthKind::Password => "Password",
        AuthKind::PublicKey => "Public key",
        AuthKind::Agent => "SSH agent",
    }
}
