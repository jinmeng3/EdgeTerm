use std::time::{Duration, Instant};

use eframe::egui;
use crate::native_panel_style::{self as chrome, Icon};

use crate::model::{CommandHistoryEntry, CommandScope, LineEnding, SavedCommand, SessionGroup,
    SessionInfo, SessionKind, SessionProfile};
use crate::native_titlebar::{menu_action, menu_checkbox, menu_radio};

/// The owning app applies storage and terminal operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeSenderAction {
    Send { session_ids: Vec<String>, text: String, ending: LineEnding, repeat: u8 },
    Stop,
    Save(SavedCommand),
    Update(SavedCommand),
    Delete { id: String },
}

#[derive(Debug, Clone, Default)]
enum Targets {
    #[default]
    Current,
    All,
    Selected(Vec<String>),
}

#[derive(Debug, Clone)]
struct Schedule {
    text: String,
    ending: LineEnding,
    targets: Targets,
    interval: Duration,
    limit: u32,
    sent: u32,
    next: Instant,
}

#[derive(Debug, Clone)]
pub struct NativeSenderPanel {
    draft: SavedCommand,
    original_draft: Option<SavedCommand>,
    targets: Targets,
    repeat_count: u8,
    search: String,
    history_search: String,
    expanded: bool,
    focus_composer: bool,
    show_repeat: bool,
    interval_secs: u32,
    limit: u32,
    schedule: Option<Schedule>,
    confirm_delete: Option<(String, String)>,
}

impl Default for NativeSenderPanel {
    fn default() -> Self {
        Self {
            draft: empty_command(),
            original_draft: None,
            targets: Targets::default(),
            repeat_count: 1,
            search: String::new(),
            history_search: String::new(),
            expanded: false,
            focus_composer: false,
            show_repeat: false,
            interval_secs: 60,
            limit: 0,
            schedule: None,
            confirm_delete: None,
        }
    }
}

impl NativeSenderPanel {
    pub fn new() -> Self { Self::default() }

    pub(crate) fn is_expanded(&self) -> bool { self.expanded }

    pub(crate) fn set_expanded(&mut self, expanded: bool) { self.expanded = expanded; }

    /// Poll once per frame, including frames in which the Sender panel is hidden.
    pub(crate) fn poll_schedule(&mut self, ctx: &egui::Context, sessions: &[SessionInfo]) -> Option<NativeSenderAction> {
        let schedule = self.schedule.as_mut()?;
        let now = Instant::now();
        if let Targets::Selected(ids) = &schedule.targets {
            if !sessions.iter().any(|session| ids.contains(&session.id) && takes_input(session)) {
                self.schedule = None;
                return None;
            }
        }
        if now < schedule.next {
            ctx.request_repaint_after(schedule.next.duration_since(now).min(Duration::from_secs(1)));
            return None;
        }
        let ids = target_ids(&schedule.targets, None, sessions);
        let action = make_send(&schedule.text, schedule.ending, &ids, 1);
        schedule.sent = schedule.sent.saturating_add(1);
        if schedule.limit > 0 && schedule.sent >= schedule.limit {
            self.schedule = None;
        } else {
            schedule.next = now + schedule.interval;
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        action
    }

    pub fn show(&mut self, ui: &mut egui::Ui, commands: &[SavedCommand], history: &[CommandHistoryEntry],
        groups: &[SessionGroup], profiles: &[SessionProfile], active: Option<&SessionInfo>,
        sessions: &[SessionInfo], can_compact: bool, running: bool) -> Vec<NativeSenderAction> {
        let t = chrome::translator(ui.ctx());
        if let Targets::Selected(ids) = &mut self.targets {
            ids.retain(|id| sessions.iter().any(|session| &session.id == id && takes_input(session)));
            if ids.is_empty() { self.targets = Targets::Current; }
        }
        if !self.draft.id.is_empty() && !commands.iter().any(|command| command.id == self.draft.id) {
            self.cancel_edit();
        }
        let active_profile = active.and_then(|session| session.profile_id.as_deref())
            .and_then(|id| profiles.iter().find(|profile| profile.id == id));
        let visible_groups = group_chain(active_profile.and_then(|profile| profile.group_id.as_deref()), groups);
        let mut visible: Vec<_> = commands.iter().filter(|cmd| scope_is_visible(cmd, active, &visible_groups)).collect();
        visible.sort_by_cached_key(|cmd| cmd.name.to_lowercase());
        let mut actions = Vec::new();
        let compact = can_compact && !self.expanded;
        let ctx = ui.ctx().clone();
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 3.0);
            let narrow = ui.available_width() < 620.0;
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), chrome::HEADER_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                chrome::title(ui, Icon::Send, t("SENDER"), None);
                if !compact && !narrow {
                    ui.add_space(10.0);
                    ui.label(t("Ending"));
                    egui::ComboBox::from_id_salt("sender-ending")
                        .selected_text(t(ending_label(self.draft.ending)).to_owned()).width(96.0).show_ui(ui, |ui| {
                            for ending in [LineEnding::None, LineEnding::Lf, LineEnding::Crlf] {
                                if menu_radio(ui, self.draft.ending == ending, t(ending_label(ending))).clicked() {
                                    self.draft.ending = ending;
                                }
                            }
                        });
                    ui.add_space(8.0);
                    ui.label(t("Targets"));
                    self.target_picker(ui, sessions);
                }
                chrome::footer_row(ui, |ui| {
                    if can_compact && chrome::quick_icon(ui, if compact { Icon::Up } else { Icon::Down },
                        if compact { t("Expand Sender") } else { t("Collapse Sender") }, true).clicked() {
                        self.expanded = compact;
                        self.focus_composer = compact;
                    }
                    let new_label = format!("+ {}", if self.draft.id.is_empty() { t("New") } else { t("Continue editing") });
                    if chrome::quick_button(ui, &new_label, true, true).clicked() {
                        self.original_draft = None;
                        self.draft = empty_command();
                        self.open_composer();
                    }
                    if !compact {
                        let recent = chrome::action(ui, Icon::History, t("Command history"), !history.is_empty());
                        egui::Popup::from_toggle_button_response(&recent).show(|ui| {
                            ui.set_width(275.0);
                            ui.add(egui::TextEdit::singleline(&mut self.history_search).hint_text(t("Filter history"))
                                .desired_width(f32::INFINITY));
                            let query = self.history_search.to_lowercase();
                            egui::ScrollArea::vertical().id_salt("sender-history-list").max_height(bounded_popup_height(ui, 180.0)).show(ui, |ui| {
                                for entry in history.iter().filter(|entry| query.is_empty() || entry.command.to_lowercase().contains(&query)) {
                                    let label = if entry.count > 1 { if chrome::is_chinese(ui.ctx()) { format!("{} · 使用 {} 次", first_line(&entry.command), entry.count) } else { format!("{} · {} uses", first_line(&entry.command), entry.count) } }
                                        else { first_line(&entry.command).to_owned() };
                                    if menu_action(ui, &label, None, true)
                                        .on_hover_text(format!("{}\n{} · {}", entry.command, entry.host, entry.last_used)).clicked() {
                                        self.cancel_edit();
                                        self.draft.text.clone_from(&entry.command);
                                        self.focus_composer = true;
                                        ui.close();
                                    }
                                }
                            });
                        });
                    }
                    if compact && !narrow { self.target_picker(ui, sessions); }
                    if running && chrome::quick_button(ui, t("Stop sending"), false, true).clicked() {
                        actions.push(NativeSenderAction::Stop);
                    }
                    if self.schedule.is_some() && chrome::quick_button(ui, t("Stop repeat"), false, true).clicked() {
                        self.schedule = None;
                    }
                    let more = chrome::quick_button(ui, &format!("{} {} ⌄", t("More"), visible.len()), false, true);
                    egui::Popup::from_toggle_button_response(&more).show(|ui| {
                        ui.set_width(340.0);
                        ui.label(if chrome::is_chinese(ui.ctx()) { format!("已保存的命令（{}）", visible.len()) } else { format!("Saved commands ({})", visible.len()) });
                        ui.add(egui::TextEdit::singleline(&mut self.search).hint_text(t("Filter commands"))
                            .desired_width(f32::INFINITY));
                        let query = self.search.trim().to_lowercase();
                        let ids = target_ids(&self.targets, active, sessions);
                        let mut shown = 0usize;
                        egui::ScrollArea::vertical().id_salt("sender-command-list").max_height(bounded_popup_height(ui, 260.0))
                            .show(ui, |ui| {
                                for command in visible.iter().copied() {
                                    let scope = scope_label(ui.ctx(), &command.scope, groups, profiles);
                                    if !query.is_empty() && !command.name.to_lowercase().contains(&query)
                                        && !command.text.to_lowercase().contains(&query)
                                        && !scope.to_lowercase().contains(&query) { continue; }
                                    shown += 1;
                                    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 30.0),
                                        egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                        if chrome::action(ui, Icon::Edit, t("Edit command"), true).clicked() {
                                            self.begin_edit(command);
                                            ui.close();
                                        }
                                        if self.command_tag(ui, command, &ids, active, groups, profiles, &mut actions) { ui.close(); }
                                        ui.weak(scope);
                                    });
                                }
                            });
                        if shown == 0 {
                            chrome::empty(ui, if query.is_empty() { t("No saved commands for this session") } else { t("No matching commands.") });
                        }
                    });
                    if compact { self.quick_tags(ui, &visible, active, sessions, groups, profiles, &mut actions); }
                });
            });
            if narrow && !compact { self.quick_tags(ui, &visible, active, sessions, groups, profiles, &mut actions); }
        });
        if !can_compact || (!compact && self.expanded) {
            ui.separator();
            egui::ScrollArea::vertical().id_salt("sender-composer")
                .auto_shrink([false, false]).show(ui, |ui| {
                    self.composer(ui, active, sessions, groups, profiles, running, &mut actions);
                });
        }
        if !compact && !visible.is_empty() {
            ui.add_space(6.0);
            self.quick_tags(ui, &visible, active, sessions, groups, profiles, &mut actions);
        }
        if let Some((id, name)) = &self.confirm_delete {
            if let Some(remove) = chrome::confirm(&ctx, "native-sender-delete", chrome::tr(&ctx, "Delete Command"), name,
                chrome::tr(&ctx, "Remove this command from the Sender library?")) {
                if remove {
                    if self.draft.id == *id { self.cancel_edit(); }
                    if let Some((id, _)) = self.confirm_delete.take() { actions.push(NativeSenderAction::Delete { id }); }
                } else { self.confirm_delete = None; }
            }
        }
        actions
    }

    fn open_composer(&mut self) {
        self.expanded = true;
        self.focus_composer = true;
    }

    fn begin_edit(&mut self, command: &SavedCommand) {
        if self.original_draft.is_none() { self.original_draft = Some(self.draft.clone()); }
        self.draft = command.clone();
        self.open_composer();
    }

    fn cancel_edit(&mut self) {
        self.draft = self.original_draft.take().unwrap_or_else(empty_command);
    }

    fn quick_tags(&mut self, ui: &mut egui::Ui, visible: &[&SavedCommand], active: Option<&SessionInfo>,
        sessions: &[SessionInfo], groups: &[SessionGroup], profiles: &[SessionProfile], actions: &mut Vec<NativeSenderAction>) {
        let ids = target_ids(&self.targets, active, sessions);
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            if visible.is_empty() {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), egui::Sense::hover());
                chrome::row_text(ui, rect, chrome::tr(ui.ctx(), "Save a command to add it here."),
                    chrome::text_size(ui, -2.0), ui.visuals().weak_text_color(), false);
            } else {
                egui::ScrollArea::horizontal().id_salt("sender-quick-tags").max_height(26.0)
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        ui.horizontal_centered(|ui| {
                            for command in visible {
                                self.command_tag(ui, command, &ids, active, groups, profiles, actions);
                            }
                        });
                    });
            }
        });
    }

    fn command_tag(&mut self, ui: &mut egui::Ui, command: &SavedCommand, ids: &[String], active: Option<&SessionInfo>,
        groups: &[SessionGroup], profiles: &[SessionProfile], actions: &mut Vec<NativeSenderAction>) -> bool {
        let t = chrome::translator(ui.ctx());
        let tint = command_color(command.color.as_deref(), ui.visuals().dark_mode);
        let text = first_line(&command.name);
        let (fill, stroke) = tint.map(|c| (c.gamma_multiply(0.12), egui::Stroke::new(1.0, c.gamma_multiply(0.58))))
            .unwrap_or_else(|| (ui.visuals().widgets.inactive.weak_bg_fill, ui.visuals().widgets.inactive.bg_stroke));
        let mut text = egui::RichText::new(text).size(chrome::text_size(ui, -1.5));
        if let Some(tint) = tint { text = text.color(tint); }
        let response = ui.add(egui::Button::new(text).min_size(egui::vec2(34.0, 24.0)).fill(fill).stroke(stroke))
            .on_hover_text(format!("{}\n{} · {}", command.name, command.text, scope_label(ui.ctx(), &command.scope, groups, profiles)));
        let clicked = response.clicked();
        if clicked {
            if let Some(action) = make_send(&command.text, command.ending, ids, 1) { actions.push(action); }
        }
        response.context_menu(|ui| {
            if crate::native_titlebar::menu_action(ui, t("Edit"), None, true).clicked() {
                self.begin_edit(command);
                ui.close();
            }
            if crate::native_titlebar::menu_action(ui, t("Send Repeatedly"), None, true).clicked() {
                self.begin_edit(command);
                self.show_repeat = true;
                ui.close();
            }
            ui.menu_button(t("Color"), |ui| {
                let mut color = command.color.clone();
                if crate::native_titlebar::menu_radio(ui, color.is_none(), t("None")).clicked() {
                    color = None;
                    if self.draft.id == command.id { self.draft.color.clone_from(&color); }
                    actions.push(NativeSenderAction::Update(SavedCommand { color: color.clone(), ..command.clone() }));
                    ui.close();
                }
                for (name, _, _) in COMMAND_COLORS {
                    if crate::native_titlebar::menu_radio(ui, color.as_deref() == Some(name), t(name)).clicked() {
                        color = Some(name.to_owned());
                        if self.draft.id == command.id { self.draft.color.clone_from(&color); }
                        actions.push(NativeSenderAction::Update(SavedCommand { color: color.clone(), ..command.clone() }));
                        ui.close();
                    }
                }
            });
            ui.menu_button(t("Line ending"), |ui| {
                for ending in [LineEnding::None, LineEnding::Lf, LineEnding::Crlf] {
                    if crate::native_titlebar::menu_radio(ui, command.ending == ending, t(ending_label(ending))).clicked() {
                        if self.draft.id == command.id { self.draft.ending = ending; }
                        actions.push(NativeSenderAction::Update(SavedCommand { ending, ..command.clone() }));
                        ui.close();
                    }
                }
            });
            ui.menu_button(t("Scope"), |ui| {
                let active_profile = active.and_then(|session| session.profile_id.as_deref())
                    .and_then(|id| profiles.iter().find(|profile| profile.id == id));
                let mut scopes = vec![CommandScope::Global];
                if let Some(active) = active {
                    scopes.push(CommandScope::Kind { kind: active.kind });
                }
                for group_id in group_chain(active_profile.and_then(|profile| profile.group_id.as_deref()), groups) {
                    scopes.push(CommandScope::Group { id: group_id });
                }
                if let Some(profile) = active_profile {
                    scopes.push(CommandScope::Profile { id: profile.id.clone() });
                }
                egui::ScrollArea::vertical().id_salt("sender-context-scope-list")
                    .max_height(bounded_popup_height(ui, 260.0)).show(ui, |ui| {
                        for scope in scopes {
                            let label = scope_label(ui.ctx(), &scope, groups, profiles);
                            if crate::native_titlebar::menu_radio(ui, command.scope == scope, &label)
                                .on_hover_text(&label).clicked() {
                                if self.draft.id == command.id { self.draft.scope = scope.clone(); }
                                actions.push(NativeSenderAction::Update(SavedCommand { scope, ..command.clone() }));
                                ui.close();
                            }
                        }
                    });
            });
            ui.separator();
            if crate::native_titlebar::menu_action(ui, t("Delete"), None, true).clicked() {
                self.confirm_delete = Some((command.id.clone(), command.name.clone()));
                ui.close();
            }
            ui.separator();
            if crate::native_titlebar::menu_action(ui, t("Send"), None, !ids.is_empty()).clicked() {
                if let Some(action) = make_send(&command.text, command.ending, ids, 1) { actions.push(action); }
                ui.close();
            }
            if crate::native_titlebar::menu_action(ui, t("Load into composer"), None, true).clicked() {
                self.cancel_edit();
                self.draft = SavedCommand { id: String::new(), ..command.clone() };
                self.open_composer();
                ui.close();
            }
        });
        clicked
    }


    fn target_picker(&mut self, ui: &mut egui::Ui, sessions: &[SessionInfo]) {
        let label = match &self.targets {
            Targets::Current => chrome::tr(ui.ctx(), "Current session").to_owned(),
            Targets::All => {
                let count = sessions.iter().filter(|session| takes_input(session)).count();
                format!("{} ({count})", chrome::tr(ui.ctx(), "All sessions"))
            },
            Targets::Selected(ids) => if chrome::is_chinese(ui.ctx()) { format!("已选 {} 项", ids.len()) } else { format!("{} selected", ids.len()) },
        };
        let tooltip = match &self.targets {
            Targets::Selected(ids) => sessions.iter().filter(|session| ids.contains(&session.id))
                .map(|session| session.name.as_str()).collect::<Vec<_>>().join("\n"),
            _ => label.clone(),
        };
        let toggle = chrome::select_toggle(ui, &label, 152.0).on_hover_text(tooltip);
        egui::Popup::from_toggle_button_response(&toggle).show(|ui| {
            ui.set_width(240.0);
            let count = sessions.iter().filter(|session| takes_input(session)).count();
            if menu_radio(ui, matches!(self.targets, Targets::Current), chrome::tr(ui.ctx(), "Current session")).clicked() {
                self.targets = Targets::Current;
            }
            let all = format!("{} ({count})", chrome::tr(ui.ctx(), "All sessions"));
            if menu_radio(ui, matches!(self.targets, Targets::All), &all).clicked() {
                self.targets = Targets::All;
            }
            ui.separator();
            egui::ScrollArea::vertical().id_salt("sender-target-list")
                .max_height(bounded_popup_height(ui, 260.0)).show(ui, |ui| {
                    for session in sessions.iter().filter(|session| takes_input(session)) {
                        let mut selected = matches!(&self.targets, Targets::Selected(ids) if ids.contains(&session.id));
                        if menu_checkbox(ui, &mut selected, &session.name, None).on_hover_text(&session.name).changed() {
                            match &mut self.targets {
                                Targets::Selected(ids) => {
                                    if selected { ids.push(session.id.clone()); }
                                    else { ids.retain(|id| id != &session.id); }
                                    if ids.is_empty() { self.targets = Targets::Current; }
                                }
                                _ => self.targets = Targets::Selected(vec![session.id.clone()]),
                            }
                        }
                    }
                });
        });
    }

    fn composer(&mut self, ui: &mut egui::Ui, active: Option<&SessionInfo>, sessions: &[SessionInfo],
        groups: &[SessionGroup], profiles: &[SessionProfile],
        running: bool, actions: &mut Vec<NativeSenderAction>) {
        let t = chrome::translator(ui.ctx());
        let dark = ui.visuals().dark_mode;
        let accent = chrome::color(if dark { 0x59d6b2 } else { 0x087f6b });
        let editing = !self.draft.id.is_empty();
        let text_id = ui.make_persistent_id("sender-draft-text");
        let submit = ui.memory(|memory| memory.has_focus(text_id))
            && ui.input_mut(|input| {
                input.modifiers == egui::Modifiers::NONE
                    && input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
            });
        let ids = target_ids(&self.targets, active, sessions);
        let can_send = !ids.is_empty() && !self.draft.text.is_empty();
        let mut run = submit && can_send && !running;
        let placeholder = format!("{} ({})；{}", t("Type a command"), ending_label(self.draft.ending), t("Shift+Enter adds a line"));
        let narrow = ui.available_width() < 620.0;
        let old_spacing = ui.spacing().item_spacing;
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 3.0);
        let text = if narrow {
            ui.horizontal(|ui| {
                ui.label(t("Targets"));
                self.target_picker(ui, sessions);
            });
            let text = ui.horizontal(|ui| {
                let width = (ui.available_width() - 72.0).max(160.0);
                let text = ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 46.0),
                    egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let text = ui.add(egui::TextEdit::multiline(&mut self.draft.text).id(text_id)
                        .font(egui::TextStyle::Monospace).desired_rows(1).desired_width(width).align(egui::Align2::LEFT_CENTER)
                        .hint_text(placeholder)
                        .return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter)));
                    if chrome::action(ui, Icon::Close, t("Clear command"), !self.draft.text.is_empty()).clicked() {
                        self.draft.text.clear();
                        text.request_focus();
                    }
                    if running {
                        if chrome::action(ui, Icon::DebugStop, t("Stop sending"), true).clicked() { actions.push(NativeSenderAction::Stop); }
                    } else if chrome::action(ui, Icon::RunCompact, t("Run"), can_send).clicked() { run = true; }
                    text
                }).inner;
                text
            }).inner;
            ui.horizontal_wrapped(|ui| {
                if chrome::action(ui, Icon::Watch, t("Repeat settings"), true).clicked() { self.show_repeat = !self.show_repeat; }
                ui.add(egui::TextEdit::singleline(&mut self.draft.name).hint_text(t("Tag name (optional)")).desired_width(140.0));
                let save = ui.add_enabled(!self.draft.text.trim().is_empty(),
                    egui::Button::new(if editing { t("Update") } else { t("Save") }));
                let mut picked: Option<CommandScope> = None;
                egui::Popup::from_toggle_button_response(&save).show(|ui| {
                    ui.set_width(240.0);
                    ui.label(chrome::tr(ui.ctx(), if editing { "Update and list under" } else { "Save and list under" }));
                    egui::ScrollArea::vertical().id_salt("sender-save-scope-list")
                        .max_height(bounded_popup_height(ui, 260.0)).show(ui, |ui| {
                            let mut scope = self.draft.scope.clone();
                            if Self::scope_options(ui, groups, profiles, &mut scope) { picked = Some(scope); }
                        });
                });
                if let Some(scope) = picked {
                    self.draft.scope = scope;
                    let mut draft = self.draft.clone();
                    if draft.name.trim().is_empty() { draft.name = first_line(&draft.text).trim().to_owned(); }
                    actions.push(if editing { NativeSenderAction::Update(draft) } else { NativeSenderAction::Save(draft) });
                    if editing { self.cancel_edit(); }
                }
                if editing && ui.button(t("Cancel edit")).clicked() { self.cancel_edit(); }
            });
            text
        } else {
            let width = (ui.available_width() - 400.0).max(160.0);
            let text = ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 46.0),
                egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let text = ui.add(egui::TextEdit::multiline(&mut self.draft.text).id(text_id)
                    .font(egui::TextStyle::Monospace).desired_rows(1).desired_width(width).align(egui::Align2::LEFT_CENTER)
                    .hint_text(placeholder)
                    .return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter)));
                if chrome::action(ui, Icon::Close, t("Clear command"), !self.draft.text.is_empty()).clicked() {
                    self.draft.text.clear();
                    text.request_focus();
                }
                ui.separator();
                if running {
                    if chrome::action(ui, Icon::DebugStop, t("Stop sending"), true).clicked() { actions.push(NativeSenderAction::Stop); }
                } else if chrome::action(ui, Icon::RunCompact, t("Run"), can_send).clicked() { run = true; }
                if chrome::action(ui, Icon::Watch, t("Repeat settings"), true).clicked() { self.show_repeat = !self.show_repeat; }
                ui.separator();
                ui.add(egui::TextEdit::singleline(&mut self.draft.name).hint_text(t("Tag name (optional)")).desired_width(140.0));
                let save = ui.add_enabled(!self.draft.text.trim().is_empty(),
                    egui::Button::new(if editing { t("Update") } else { t("Save") }));
                let mut picked: Option<CommandScope> = None;
                egui::Popup::from_toggle_button_response(&save).show(|ui| {
                    ui.set_width(240.0);
                    ui.label(chrome::tr(ui.ctx(), if editing { "Update and list under" } else { "Save and list under" }));
                    egui::ScrollArea::vertical().id_salt("sender-save-scope-list")
                        .max_height(bounded_popup_height(ui, 260.0)).show(ui, |ui| {
                            let mut scope = self.draft.scope.clone();
                            if Self::scope_options(ui, groups, profiles, &mut scope) { picked = Some(scope); }
                        });
                });
                if let Some(scope) = picked {
                    self.draft.scope = scope;
                    let mut draft = self.draft.clone();
                    if draft.name.trim().is_empty() { draft.name = first_line(&draft.text).trim().to_owned(); }
                    actions.push(if editing { NativeSenderAction::Update(draft) } else { NativeSenderAction::Save(draft) });
                    if editing { self.cancel_edit(); }
                }
                if editing && ui.button(t("Cancel edit")).clicked() { self.cancel_edit(); }
                text
            }).inner;
            text
        };
        ui.spacing_mut().item_spacing = old_spacing;
        if std::mem::take(&mut self.focus_composer) { text.request_focus(); }
        if run {
            if let Some(action) = make_send(&self.draft.text, self.draft.ending, &ids, self.repeat_count) {
                actions.push(action);
            }
        }
        if self.show_repeat || self.schedule.is_some() {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if let Some(schedule) = &self.schedule {
                    let left = schedule.next.saturating_duration_since(Instant::now()).as_secs_f32().ceil() as u64;
                    let sent = if schedule.limit == 0 { schedule.sent.to_string() }
                        else { format!("{}/{}", schedule.sent, schedule.limit) };
                    ui.label(egui::RichText::new(if chrome::is_chinese(ui.ctx()) { format!("重复发送 · 已发送 {sent} 次 · {left} 秒后再次发送") } else { format!("Repeat · {sent} sent · next in {left}s") }).color(accent));
                    if ui.button(t("Stop")).clicked() { self.schedule = None; }
                } else {
                    ui.label(t("Run"));
                    ui.add(egui::DragValue::new(&mut self.repeat_count).range(1..=10).suffix("×"))
                        .on_hover_text(t("Sends per Run click"));
                    ui.separator();
                    ui.label(t("Every"));
                    ui.add(egui::DragValue::new(&mut self.interval_secs).range(1..=86_400).suffix(" s"));
                    ui.label(t("Count"));
                    ui.add(egui::DragValue::new(&mut self.limit).range(0..=100_000)).on_hover_text(t("0 repeats until stopped"));
                    if ui.add_enabled(can_send, egui::Button::new(t("Start repeat"))).clicked() {
                        let targets = if matches!(self.targets, Targets::All) { Targets::All } else { Targets::Selected(ids) };
                        self.schedule = Some(Schedule {
                            text: self.draft.text.clone(), ending: self.draft.ending, targets,
                            interval: Duration::from_secs(u64::from(self.interval_secs)), limit: self.limit,
                            sent: 0, next: Instant::now(),
                        });
                        ui.ctx().request_repaint();
                    }
                }
            });
        }
    }

    fn scope_options(ui: &mut egui::Ui, groups: &[SessionGroup], profiles: &[SessionProfile], scope: &mut CommandScope) -> bool {
        let mut picked = false;
        if menu_radio(ui, *scope == CommandScope::Global, chrome::tr(ui.ctx(), "Global")).on_hover_text(chrome::tr(ui.ctx(), "Global")).clicked() {
            *scope = CommandScope::Global;
            picked = true;
        }
        for kind in [SessionKind::Local, SessionKind::Ssh, SessionKind::Ftp, SessionKind::Sftp,
            SessionKind::Serial, SessionKind::Telnet] {
            let target = CommandScope::Kind { kind };
            let label = if chrome::is_chinese(ui.ctx()) { format!("{} 会话", chrome::tr(ui.ctx(), kind_label(kind))) } else { format!("{} sessions", kind_label(kind)) };
            if menu_radio(ui, *scope == target, &label).on_hover_text(&label).clicked() { *scope = target; picked = true; }
        }
        for group in groups {
            let target = CommandScope::Group { id: group.id.clone() };
            let label = if chrome::is_chinese(ui.ctx()) { format!("分组：{}", group.name) } else { format!("Group: {}", group.name) };
            if menu_radio(ui, *scope == target, &label).on_hover_text(&label).clicked() { *scope = target; picked = true; }
        }
        for profile in profiles {
            let target = CommandScope::Profile { id: profile.id.clone() };
            let label = if chrome::is_chinese(ui.ctx()) { format!("会话：{}", profile.name) } else { format!("Profile: {}", profile.name) };
            if menu_radio(ui, *scope == target, &label).on_hover_text(&label).clicked() { *scope = target; picked = true; }
        }
        picked
    }
}
fn bounded_popup_height(ui: &egui::Ui, preferred: f32) -> f32 {
    preferred.min((ui.ctx().content_rect().height() - 48.0).max(24.0))
}


fn takes_input(session: &SessionInfo) -> bool {
    !matches!(session.kind, SessionKind::Ftp | SessionKind::Sftp)
}

fn target_ids(targets: &Targets, active: Option<&SessionInfo>, sessions: &[SessionInfo]) -> Vec<String> {
    match targets {
        Targets::Current => active.filter(|session| takes_input(session)).map(|session| session.id.clone()).into_iter().collect(),
        Targets::All => sessions.iter().filter(|session| takes_input(session)).map(|session| session.id.clone()).collect(),
        Targets::Selected(ids) => sessions.iter().filter(|session| takes_input(session) && ids.contains(&session.id))
            .map(|session| session.id.clone()).collect(),
    }
}

fn make_send(text: &str, ending: LineEnding, ids: &[String], repeat: u8) -> Option<NativeSenderAction> {
    if text.is_empty() || ids.is_empty() { return None; }
    Some(NativeSenderAction::Send { session_ids: ids.to_vec(), text: text.to_owned(), ending, repeat })
}

fn first_line(text: &str) -> &str {
    text.lines().find(|line| !line.trim().is_empty()).unwrap_or(text)
}

fn empty_command() -> SavedCommand {
    SavedCommand {
        id: String::new(),
        name: String::new(),
        text: String::new(),
        ending: LineEnding::Lf,
        scope: CommandScope::Global,
        color: None,
    }
}

fn scope_is_visible(
    command: &SavedCommand,
    active: Option<&SessionInfo>,
    group_chain: &[String],
) -> bool {
    match &command.scope {
        CommandScope::Global => true,
        CommandScope::Kind { kind } => active.is_some_and(|session| session.kind == *kind),
        CommandScope::Group { id } => group_chain.iter().any(|group_id| group_id == id),
        CommandScope::Profile { id } => {
            active.is_some_and(|session| session.profile_id.as_deref() == Some(id))
        }
    }
}

fn group_chain(group_id: Option<&str>, groups: &[SessionGroup]) -> Vec<String> {
    let mut chain = Vec::new();
    let mut current = group_id;
    while let Some(id) = current {
        if chain.iter().any(|seen| seen == id) {
            break;
        }
        chain.push(id.to_owned());
        current = groups
            .iter()
            .find(|group| group.id == id)
            .and_then(|group| group.parent_id.as_deref());
    }
    chain
}

fn ending_label(ending: LineEnding) -> &'static str {
    match ending {
        LineEnding::None => "None",
        LineEnding::Lf => "LF",
        LineEnding::Crlf => "CRLF",
    }
}

fn kind_label(kind: SessionKind) -> &'static str {
    match kind {
        SessionKind::Local => "Local",
        SessionKind::Ssh => "SSH",
        SessionKind::Ftp => "FTP",
        SessionKind::Sftp => "SFTP",
        SessionKind::Serial => "Serial",
        SessionKind::Telnet => "Telnet",
    }
}

fn scope_label(
    ctx: &egui::Context,
    scope: &CommandScope,
    groups: &[SessionGroup],
    profiles: &[SessionProfile],
) -> String {
    match scope {
        CommandScope::Global => chrome::tr(ctx, "Global").into(),
        CommandScope::Kind { kind } => if chrome::is_chinese(ctx) { format!("{} 会话", chrome::tr(ctx, kind_label(*kind))) } else { format!("{} sessions", kind_label(*kind)) },
        CommandScope::Group { id } => groups
            .iter()
            .find(|group| group.id == *id)
            .map(|group| if chrome::is_chinese(ctx) { format!("分组：{}", group.name) } else { format!("Group: {}", group.name) })
            .unwrap_or_else(|| chrome::tr(ctx, "Missing group").into()),
        CommandScope::Profile { id } => profiles
            .iter()
            .find(|profile| profile.id == *id)
            .map(|profile| if chrome::is_chinese(ctx) { format!("会话：{}", profile.name) } else { format!("Profile: {}", profile.name) })
            .unwrap_or_else(|| chrome::tr(ctx, "Missing profile").into()),
    }
}

const COMMAND_COLORS: [(&str, u32, u32); 8] = [
    ("red", 0xf14c4c, 0xcd3131),
    ("orange", 0xf0883e, 0xc2410c),
    ("yellow", 0xe3b341, 0xa16207),
    ("green", 0x3fb950, 0x15803d),
    ("teal", 0x39c5cf, 0x0e7490),
    ("blue", 0x4ea1f3, 0x005fb8),
    ("purple", 0xbc8cff, 0x7c3aed),
    ("pink", 0xdb61a2, 0xbe185d),
];

fn command_color(value: Option<&str>, dark: bool) -> Option<egui::Color32> {
    let value = value?.trim();
    COMMAND_COLORS.iter().find(|(name, _, _)| value.eq_ignore_ascii_case(name))
        .map(|(_, dark_rgb, light_rgb)| chrome::color(if dark { *dark_rgb } else { *light_rgb }))
        .or_else(|| chrome::hex_color(value))
}

