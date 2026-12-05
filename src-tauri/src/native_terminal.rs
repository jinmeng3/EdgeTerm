use std::collections::BTreeMap;

use eframe::egui::{self, Align2, Event, FontId, Id, PointerButton, Rect, UiBuilder};
use egui_xterm::{Terminal, TerminalEvent};

use super::completion::Completion;
use super::{NativeApp, NativeTerminal};
use crate::native_panel_style::Icon;
use crate::native_preferences::NativePreferences;
use crate::native_shortcuts::{self, NativeShortcutCommand as Command};
use crate::native_theme::Palette;
use crate::store::Store;

pub(crate) fn apply_backspace(ctx: &egui::Context, erase: char) {
    if erase != '\x08' {
        return;
    }
    ctx.input_mut(|input| rewrite_backspace(&mut input.events));
}

fn rewrite_backspace(events: &mut [Event]) {
    for event in events {
        if let Event::Key {
            key: egui::Key::Backspace,
            pressed: true,
            modifiers,
            ..
        } = event
        {
            if modifiers.mac_cmd {
                continue;
            }
            let mut bytes = String::with_capacity(2);
            if modifiers.alt {
                bytes.push('\x1b');
            }
            bytes.push(if modifiers.ctrl { '\x7f' } else { '\x08' });
            *event = Event::Text(bytes);
        }
    }
}

pub(super) fn select_all(terminal: &mut Terminal) {
    let offset = terminal.display_offset() as i32;
    let (cols, rows) = terminal.size();
    terminal.scroll_display(i32::MAX);
    terminal.selection_start(0, 0, egui_xterm::SelectionKind::Stream);
    terminal.scroll_to_bottom();
    terminal.selection_update(
        usize::from(rows.saturating_sub(1)),
        usize::from(cols.saturating_sub(1)),
    );
    terminal.selection_finish();
    terminal.scroll_display(offset);
}

pub(crate) fn terminal_mouse(
    response: &egui::Response,
    terminal: &mut Terminal,
    preferences: &NativePreferences,
    accepting_input: bool,
) -> bool {
    let ctx = &response.ctx;
    let (primary_released, shift, native_middle_paste) = ctx.input(|input| (
        input.pointer.button_released(PointerButton::Primary),
        input.modifiers.shift || input.events.iter().any(|event| matches!(event,
            Event::PointerButton { button: PointerButton::Secondary | PointerButton::Middle, modifiers, .. } if modifiers.shift)),
        input.events.iter().any(|event| matches!(event, Event::MiddleClickPaste { .. })),
    ));
    if preferences.copy_on_select
        && primary_released
        && (response.has_focus() || response.contains_pointer())
    {
        if let Some(text) = terminal.selection_text().filter(|text| !text.is_empty()) {
            ctx.copy_text(text);
        }
    }

    let owns_pointer = terminal.active_modes().mouse_protocol == Default::default()
        || (!cfg!(target_os = "macos") && shift);
    let paste = || {
        response.request_focus();
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
    };
    if owns_pointer && accepting_input && response.middle_clicked() && !native_middle_paste {
        paste();
    }

    let builtin_id = egui::Popup::default_response_id(response);
    let builtin_open = egui::Popup::is_id_open(ctx, builtin_id);
    if builtin_open {
        // egui_xterm opens its own menu only when the grid owns the click.
        // Replace that popup with the application's commands and shortcuts.
        let layer = egui::LayerId::new(egui::Order::Foreground, builtin_id);
        egui::Popup::close_id(ctx, builtin_id);
        ctx.graphics_mut(|graphics| {
            if let Some(list) = graphics.get_mut(layer) {
                *list = Default::default();
            }
        });
        if let Some(mut area) = egui::AreaState::load(ctx, builtin_id) {
            area.interactable = false;
            ctx.memory_mut(|memory| memory.areas_mut().set_state(layer, area));
        }
        if !owns_pointer {
            return false;
        }
        if preferences.right_click_action == "copyPaste" {
            let selection = (!preferences.copy_on_select)
                .then(|| terminal.selection_text())
                .flatten();
            if let Some(text) = selection.filter(|text| !text.is_empty()) {
                response.request_focus();
                ctx.copy_text(text);
                terminal.selection_clear();
            } else if accepting_input {
                paste();
            }
            return false;
        }
    }

    let menu_id = response.id.with("native-terminal-menu");
    if !builtin_open && !egui::Popup::is_id_open(ctx, menu_id) {
        return false;
    }
    let open = if builtin_open {
        Some(egui::SetOpenCommand::Bool(true))
    } else if response.clicked() {
        Some(egui::SetOpenCommand::Bool(false))
    } else {
        None
    };
    let use_zh = crate::native_panel_style::is_chinese(ctx);
    let has_selection = terminal.has_non_empty_selection();
    let selected = egui::Popup::menu(response)
        .id(menu_id)
        .open_memory(open)
        .at_pointer_fixed()
        .show(|ui| {
            ui.set_min_width(200.0);
            let mut action = None;
            for (command, enabled, icon) in [
                (Command::Copy, has_selection, Icon::Copy),
                (Command::Paste, accepting_input, Icon::Paste),
                (Command::SelectAll, true, Icon::ListSelection),
                (Command::Clear, true, Icon::ClearAll),
                (Command::RevealCwd, true, Icon::FolderOpen),
            ] {
                if matches!(command, Command::Clear | Command::RevealCwd) {
                    ui.separator();
                }
                let (en, zh) = if command == Command::RevealCwd {
                    (
                        "Reveal Working Directory in Filer",
                        "在文件面板中显示工作目录",
                    )
                } else {
                    command.labels()
                };
                let label = if use_zh { zh } else { en };
                let shortcut = native_shortcuts::binding_label(&preferences.shortcuts, command);
                if crate::native_titlebar::menu_action_icon(
                    ui,
                    label,
                    Some(&shortcut),
                    enabled,
                    icon,
                )
                .clicked()
                {
                    action = Some(command);
                }
            }
            action
        })
        .and_then(|shown| shown.inner);
    let Some(command) = selected else {
        return false;
    };
    response.request_focus();
    match command {
        Command::Copy => {
            if let Some(text) = terminal.selection_text().filter(|text| !text.is_empty()) {
                ctx.copy_text(text);
            }
        }
        Command::Paste => paste(),
        Command::SelectAll => select_all(terminal),
        Command::Clear => terminal.advance(b"\x1b[3J\x1b[2J\x1b[H"),
        Command::RevealCwd => return true,
        _ => unreachable!(),
    }
    false
}

pub(super) enum TerminalPrompt {
    Paste(String),
    ClipboardWrite(String),
}

#[derive(Default)]
pub(super) struct TerminalInteraction {
    pub(super) focus: Option<Id>,
    pub(super) prompt: Option<TerminalPrompt>,
    allow_clipboard_writes: bool,
    gutter: TerminalGutter,
    completion: Completion,
    pub(super) search: crate::native_search::TerminalSearch,
    semantic: crate::native_semantic::SemanticColors,
}

impl TerminalInteraction {
    pub(in crate::native_app) fn filter_paste(
        &mut self,
        ctx: &egui::Context,
        accepting_input: bool,
        warn: bool,
    ) {
        ctx.input_mut(|input| {
            input.events.retain_mut(|event| {
                let Event::Paste(text) = event else {
                    return true;
                };
                if !accepting_input || self.prompt.is_some() {
                    return false;
                }
                if warn && needs_paste_warning(text) {
                    self.prompt = Some(TerminalPrompt::Paste(std::mem::take(text)));
                    return false;
                }
                true
            });
        });
    }

    pub(in crate::native_app) fn clipboard_output(
        &mut self,
        ctx: &egui::Context,
        policy: &str,
        events: &[TerminalEvent],
    ) {
        if policy != "ask" {
            self.allow_clipboard_writes = false;
            return;
        }
        for event in events {
            if let TerminalEvent::ClipboardWrite(text) = event {
                if self.allow_clipboard_writes {
                    ctx.copy_text(text.clone());
                } else if self.prompt.is_none() {
                    self.prompt = Some(TerminalPrompt::ClipboardWrite(text.clone()));
                }
            }
        }
    }
}

#[derive(Default)]
struct TerminalGutter {
    rows: BTreeMap<u64, (u64, chrono::NaiveTime)>,
    damage_epoch: Option<u64>,
    live_top: Option<u64>,
    visible_end: Option<u64>,
    screen_rows: Option<u16>,
    cursor_row: Option<usize>,
}

impl TerminalGutter {
    fn update(&mut self, terminal: &Terminal, rows: u16) {
        if terminal.active_modes().alt_screen {
            self.visible_end = None;
            self.damage_epoch = None;
            return;
        }
        if rows == 0 {
            self.visible_end = None;
            self.screen_rows = Some(rows);
            self.cursor_row = None;
            return;
        }
        let epoch = terminal.damage_epoch();
        let grid = terminal.grid();
        let (_, cursor_row) = terminal.cursor_pos();
        let cursor_row = usize::from(cursor_row).min(usize::from(rows) - 1);
        if self.damage_epoch == Some(epoch)
            && self.screen_rows == Some(rows)
            && self.cursor_row == Some(cursor_row)
        {
            return;
        }
        self.damage_epoch = Some(epoch);
        self.screen_rows = Some(rows);
        self.cursor_row = Some(cursor_row);

        let cursor_line = grid.live_viewport_to_abs(cursor_row).0;
        let content_end = (cursor_row..usize::from(rows))
            .rev()
            .find_map(|screen_row| {
                let line = grid.live_viewport_to_abs(screen_row);
                grid.row_by_abs(line)
                    .filter(|row| row.trimmed_len() > 0)
                    .map(|_| line.0)
            })
            .unwrap_or(cursor_line)
            .max(cursor_line);
        self.visible_end = Some(content_end);

        let oldest = grid.oldest_abs_line().0;
        let live_top = grid.live_viewport_to_abs(0).0;
        let start = self.live_top.unwrap_or(live_top).clamp(oldest, live_top);
        self.live_top = Some(live_top);
        while self
            .rows
            .first_key_value()
            .is_some_and(|(&line, _)| line < oldest)
        {
            self.rows.pop_first();
        }
        let mut now = None;
        for index in start.saturating_sub(oldest)..live_top.saturating_sub(oldest) + u64::from(rows)
        {
            let line = grid.abs_line_of_buf(index as usize);
            let Some(row) = grid.row_by_abs(line) else {
                break;
            };
            if line.0 > content_end {
                self.rows.remove(&line.0);
            } else if self
                .rows
                .get(&line.0)
                .is_none_or(|&(generation, _)| generation != row.generation())
            {
                let time = *now.get_or_insert_with(|| chrono::Local::now().time());
                self.rows.insert(line.0, (row.generation(), time));
            }
        }
    }

    fn show(
        &self,
        ui: &egui::Ui,
        gutter: Rect,
        terminal: &Terminal,
        response: &egui_xterm::TerminalResponse,
        mode: &str,
        colors: &Palette,
    ) {
        let painter = ui.painter().with_clip_rect(gutter);
        painter.rect_filled(gutter, 0.0, colors.editor);
        painter.vline(
            gutter.right() - 0.5,
            gutter.y_range(),
            egui::Stroke::new(1.0, colors.border),
        );
        let font = FontId::monospace((response.effective_font_size - 1.0).max(8.0));
        // Measure the same capital at both sizes so gutter text shares the terminal's drawn baseline.
        let mut terminal_reference = egui::text::LayoutJob::simple(
            "H".into(),
            FontId::monospace(response.effective_font_size),
            egui::Color32::PLACEHOLDER,
            f32::INFINITY,
        );
        terminal_reference.first_row_min_height = response.cell_size.y;
        let terminal_baseline = painter.layout_job(terminal_reference).mesh_bounds.bottom();
        let gutter_baseline = painter
            .layout_no_wrap("H".into(), font.clone(), egui::Color32::PLACEHOLDER)
            .mesh_bounds
            .bottom();
        let gutter_offset = terminal_baseline - gutter_baseline;
        let grid = terminal.grid();
        let (_, cursor_row) = terminal.cursor_pos();
        let cursor_line = grid.live_viewport_to_abs(usize::from(cursor_row)).0;
        let cursor_wash = egui::Color32::from_rgba_unmultiplied(
            colors.accent.r(),
            colors.accent.g(),
            colors.accent.b(),
            26,
        );
        for row in 0..usize::from(response.rows) {
            let y = response.response.rect.top() + (row as f32 + 0.5) * response.cell_size.y;
            if y > gutter.bottom() {
                break;
            }
            let line = grid.screen_to_abs(row).0;
            if terminal.active_modes().alt_screen
                || !self.visible_end.is_some_and(|end| line <= end)
            {
                continue;
            }
            let is_cursor = line == cursor_line;
            if is_cursor {
                let row_rect = Rect::from_min_max(
                    egui::pos2(gutter.left(), y - response.cell_size.y * 0.5),
                    egui::pos2(gutter.right(), y + response.cell_size.y * 0.5),
                );
                painter.rect_filled(row_rect, 0.0, cursor_wash);
            }
            let line_color = if is_cursor {
                colors.gutter_cursor
            } else {
                colors.gutter_line
            };
            let time_color = if is_cursor {
                colors.gutter_cursor
            } else {
                colors.gutter_time
            };
            let text_y = y - response.cell_size.y * 0.5 + gutter_offset;
            if mode != "time" {
                painter.text(
                    egui::pos2(gutter.right() - 8.0, text_y),
                    Align2::RIGHT_TOP,
                    line + 1,
                    font.clone(),
                    line_color,
                );
            }
            if mode != "line" {
                if let Some((_, time)) = self.rows.get(&line) {
                    painter.text(
                        egui::pos2(gutter.left() + 6.0, text_y),
                        Align2::LEFT_TOP,
                        time.format("[%H:%M:%S%.3f]"),
                        font.clone(),
                        time_color,
                    );
                }
            }
        }
    }
}

fn gutter_width(ui: &egui::Ui, mode: &str, font_size: u8, line_number: u64) -> f32 {
    let font = FontId::monospace((f32::from(font_size) - 1.0).max(8.0));
    let measure = |text: &str| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::PLACEHOLDER)
            .size()
            .x
    };
    let time_width = measure("[00:00:00.000]");
    let line_width = measure(&line_number.to_string()).max(32.0);
    let content_width = match mode {
        "line" => line_width,
        "time" => time_width,
        "both" => time_width + 8.0 + line_width,
        _ => return 0.0,
    };
    content_width + 15.0
}

impl NativeTerminal {
    fn erase_char(&self) -> char {
        if self.profile.backspace.as_deref() == Some("controlH") {
            '\x08'
        } else {
            '\x7f'
        }
    }

    pub(super) fn advance_output(&mut self, bytes: &[u8], ended: bool) {
        let terminal = self.runtime.terminal_mut();
        terminal.set_osc52_read_policy(self.config.osc52_read_policy);
        if let Some(decoder) = &mut self.decoder {
            let mut decoded = String::with_capacity(
                decoder
                    .max_utf8_buffer_length(bytes.len())
                    .unwrap_or(bytes.len()),
            );
            let _ = decoder.decode_to_string(bytes, &mut decoded, ended);
            self.activity.advance(terminal, decoded.as_bytes());
        } else {
            self.activity.advance(terminal, bytes);
        }
    }

    pub(super) fn show_tmux(
        &mut self,
        ui: &mut egui::Ui,
        preferences: &NativePreferences,
        active: bool,
        accepting_input: bool,
    ) {
        let ctx = ui.ctx().clone();
        let erase = self.erase_char();
        if active && self.tmux.has_terminal_focus(&ctx) {
            self.interaction
                .filter_paste(&ctx, accepting_input, preferences.paste_warning);
        }
        self.tmux.show_in(
            ui,
            &self.config,
            preferences,
            active,
            accepting_input,
            erase,
            |events| {
                self.interaction
                    .clipboard_output(&ctx, &preferences.program_clipboard, events);
            },
        );
    }

    pub(super) fn show_terminal(
        &mut self,
        ui: &mut egui::Ui,
        preferences: &NativePreferences,
        colors: &Palette,
        active: bool,
        accepting_input: bool,
        store: &Store,
    ) -> ((u16, u16), bool) {
        let area = ui.available_rect_before_wrap();
        let line_number = self
            .interaction
            .gutter
            .visible_end
            .unwrap_or_else(|| {
                let terminal = self.runtime.terminal();
                let (_, cursor_row) = terminal.cursor_pos();
                terminal
                    .grid()
                    .live_viewport_to_abs(usize::from(cursor_row))
                    .0
            })
            .saturating_add(1);
        let gutter_width = gutter_width(
            ui,
            &preferences.gutter_mode,
            preferences.buffer_font_size,
            line_number,
        )
        .min(area.width().max(0.0));
        let gutter = area.with_max_x(area.left() + gutter_width);
        let body = area.with_min_x(gutter.right());
        let erase = self.erase_char();
        if active
            && self
                .interaction
                .focus
                .is_some_and(|id| ui.memory(|memory| memory.has_focus(id)))
        {
            if accepting_input && self.interaction.prompt.is_none() {
                let terminal = self.runtime.terminal();
                let cell = egui::vec2(
                    body.width() / terminal.grid().cols() as f32,
                    body.height() / terminal.grid().viewport_rows() as f32,
                );
                if let Some(text) = self.interaction.completion.interact(
                    ui,
                    store,
                    &self.info,
                    terminal,
                    body,
                    body.intersect(ui.clip_rect()),
                    cell,
                    preferences.suggestions_enabled,
                    erase,
                ) {
                    let _ = egui_xterm::TerminalInput::write_bytes(
                        self.runtime.input_mut(),
                        text.as_bytes(),
                    );
                }
            }
            self.interaction
                .filter_paste(ui.ctx(), accepting_input, preferences.paste_warning);
            apply_backspace(ui.ctx(), erase);
        }
        if active {
            self.interaction.search.prepare(&mut self.runtime);
        }
        let response = ui
            .scope_builder(UiBuilder::new().id_salt("grid").max_rect(body), |ui| {
                ui.set_clip_rect(body);
                let rendered = self.interaction.semantic.show(
                    ui,
                    &mut self.runtime,
                    &mut self.config,
                    preferences.theme,
                );
                if active {
                    self.interaction
                        .search
                        .show(ui, self.runtime.terminal_mut(), &rendered, area);
                }
                rendered
            })
            .inner;
        let widget = &response.response;
        self.interaction.focus = Some(widget.id);
        let reveal_cwd = terminal_mouse(
            widget,
            self.runtime.terminal_mut(),
            preferences,
            accepting_input,
        );
        self.interaction.clipboard_output(
            ui.ctx(),
            &preferences.program_clipboard,
            &response.events,
        );
        let terminal = self.runtime.terminal();
        if active && accepting_input && preferences.suggestions_enabled {
            if let Some(text) = self
                .interaction
                .completion
                .show(ui, store, &self.info, &response, terminal, colors, erase)
            {
                let _ = egui_xterm::TerminalInput::write_bytes(
                    self.runtime.input_mut(),
                    text.as_bytes(),
                );
            }
        }
        let terminal = self.runtime.terminal();
        self.interaction.gutter.update(terminal, response.rows);
        if gutter_width > 0.0 {
            self.interaction.gutter.show(
                ui,
                gutter,
                terminal,
                &response,
                &preferences.gutter_mode,
                colors,
            );
        }
        ((response.cols, response.rows), reveal_cwd)
    }
}

impl NativeApp {
    pub(super) fn show_terminal_prompt(&mut self, ctx: &egui::Context, use_zh: bool) {
        let Some(id) = self.active.as_ref() else {
            return;
        };
        let Some(session) = self.terminals.get_mut(id) else {
            return;
        };
        let Some(prompt) = &session.interaction.prompt else {
            return;
        };
        let mut accept = false;
        let mut cancel = false;
        let mut always = false;
        let paste_bracketed = matches!(prompt, TerminalPrompt::Paste(_))
            && if session.tmux.is_active() {
                session
                    .tmux
                    .active_runtime()
                    .is_some_and(|runtime| runtime.terminal().active_modes().bracketed_paste)
            } else {
                session.runtime.terminal().active_modes().bracketed_paste
            };
        let pane_target = session
            .tmux
            .is_active()
            .then(|| session.tmux.sender_pane())
            .flatten();
        let modal = egui::Modal::new(Id::unique(("terminal-confirmation", id))).show(ctx, |ui| {
            crate::native_panel_style::dialog_shell(ui);
            ui.set_width((ctx.content_rect().width() - ui.spacing().window_margin.sum().x).clamp(1.0, 440.0));
            match prompt {
                TerminalPrompt::Paste(text) => {
                    ui.heading(if use_zh { "确认粘贴" } else { "Confirm Paste" });
                    ui.label(if use_zh { "目标会话" } else { "Target session" });
                    ui.weak(&session.info.name);
                    if session.tmux.is_active() {
                        ui.label(if use_zh { "目标 tmux 窗格" } else { "Target tmux pane" });
                        ui.weak(pane_target.map_or_else(
                            || if use_zh { "当前窗格不可用".to_owned() } else { "Active pane unavailable".to_owned() },
                            |pane| format!("%{pane}"),
                        ));
                    }
                    let line_count = paste_line_count(text);
                    ui.label(if use_zh { format!("{line_count} 行") } else { format!("{line_count} lines") });
                    ui.label(if paste_bracketed {
                        if use_zh { "括号粘贴模式已启用；终端将收到带括号标记的多行粘贴内容。" }
                        else { "Bracketed paste is active; the terminal will receive this as a bracketed multiline paste." }
                    } else if use_zh {
                        "普通粘贴模式会将换行转换为回车，可能提交或执行命令。"
                    } else {
                        "In ordinary paste mode, newlines become carriage returns and may submit or execute commands."
                    });
                    egui::Frame::new()
                        .fill(ui.visuals().extreme_bg_color)
                        .stroke(egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color))
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            egui::ScrollArea::both().max_height(180.0).auto_shrink([false, false]).show(ui, |ui| {
                                ui.monospace(text);
                            });
                        });
                }
                TerminalPrompt::ClipboardWrite(_) => {
                    ui.heading(if use_zh { "允许程序设置剪贴板？" } else { "Allow program to set clipboard?" });
                    ui.label(if use_zh { "目标会话" } else { "Target session" });
                    ui.weak(&session.info.name);
                    ui.add_space(8.0);
                    ui.separator();
                    ui.label(egui::RichText::new(if use_zh { "权限范围" } else { "Permission scope" }).strong());
                    ui.horizontal(|ui| {
                        ui.label(if use_zh { "仅一次：" } else { "Once:" });
                        ui.weak(if use_zh { "只允许当前剪贴板写入。" } else { "Allows only this clipboard write." });
                    });
                    ui.horizontal(|ui| {
                        ui.label(if use_zh { "此会话：" } else { "This session:" });
                        ui.weak(if use_zh {
                            "断开并在此标签页重新连接后仍有效；新标签页或会话不会继承。"
                        } else {
                            "Persists across reconnects on this tab; new tabs and sessions do not inherit it."
                        });
                    });
                }
            }
            ui.add_space(8.0);
            ui.separator();
            crate::native_panel_style::footer_row(ui, |ui| {
                let cancel_button = ui.button(if use_zh { "取消" } else { "Cancel" });
                cancel = cancel_button.clicked();
                let action_focused = match prompt {
                    TerminalPrompt::Paste(_) => {
                        let button = crate::native_panel_style::primary(ui,
                            if use_zh { "粘贴" } else { "Paste" }, true);
                        accept = button.clicked();
                        button.has_focus()
                    }
                    TerminalPrompt::ClipboardWrite(_) => {
                        let session_button = crate::native_panel_style::secondary_button(ui,
                            if use_zh { "允许此会话" } else { "Allow for this session" }, true);
                        always = session_button.clicked();
                        let once_button = crate::native_panel_style::primary(ui,
                            if use_zh { "仅允许一次" } else { "Allow once" }, true);
                        accept = once_button.clicked();
                        session_button.has_focus() || once_button.has_focus()
                    }
                };
                if !action_focused && !cancel_button.has_focus() { cancel_button.request_focus(); }
            });
        });
        if !(accept || always || cancel || modal.should_close()) {
            return;
        }
        let focus = if session.tmux.is_active() {
            session.tmux.active_terminal_focus()
        } else {
            session.interaction.focus
        };
        if let Some(focus) = focus {
            ctx.memory_mut(|memory| memory.request_focus(focus));
        }
        let prompt = session.interaction.prompt.take().unwrap();
        match prompt {
            TerminalPrompt::Paste(text) if accept => {
                let prefix = if session.tmux.is_active() {
                    session
                        .tmux
                        .active_runtime()
                        .is_some_and(|runtime| runtime.terminal().active_modes().bracketed_paste)
                } else {
                    session.runtime.terminal().active_modes().bracketed_paste
                };
                let mut payload = String::new();
                if prefix {
                    payload.push_str("\x1b[200~");
                    payload.extend(text.chars().filter(|&ch| ch != '\x1b'));
                    payload.push_str("\x1b[201~");
                } else {
                    payload = text.replace("\r\n", "\r").replace('\n', "\r");
                }
                let target = if session.tmux.is_active() {
                    session
                        .tmux
                        .sender_pane()
                        .map(super::command::SenderTarget::Tmux)
                } else {
                    Some(super::command::SenderTarget::Shell)
                };
                if let Some(target) = target {
                    let id = id.clone();
                    if let Err(error) = self.send_terminal_input(&id, target, &payload) {
                        self.notice =
                            Some(crate::native_app::NativeNotice::failure(error.to_string()));
                    }
                }
            }
            TerminalPrompt::ClipboardWrite(text) if accept || always => {
                session.interaction.allow_clipboard_writes = always;
                ctx.copy_text(text);
            }
            _ => {}
        }
    }
}
fn paste_line_count(text: &str) -> usize {
    let body = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix(['\r', '\n']))
        .unwrap_or(text);
    if body.is_empty() {
        return 0;
    }
    let mut lines = 1;
    let mut chars = body.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            lines += 1;
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
        } else if ch == '\n' {
            lines += 1;
        }
    }
    lines
}

fn needs_paste_warning(text: &str) -> bool {
    let body = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix(['\r', '\n']))
        .unwrap_or(text);
    body.contains(['\r', '\n']) || text.encode_utf16().take(2049).count() > 2048
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_backspace_preserves_alt_prefix_order_and_release() {
        let key = |pressed, modifiers| Event::Key {
            key: egui::Key::Backspace,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        let mut events = [
            Event::Text("a".into()),
            key(true, egui::Modifiers::NONE),
            key(true, egui::Modifiers::CTRL),
            key(true, egui::Modifiers::ALT),
            key(
                true,
                egui::Modifiers {
                    alt: true,
                    ctrl: true,
                    ..Default::default()
                },
            ),
            key(false, egui::Modifiers::NONE),
            key(true, egui::Modifiers::MAC_CMD),
        ];
        rewrite_backspace(&mut events);
        for (event, expected) in events[..5]
            .iter()
            .zip(["a", "\x08", "\x7f", "\x1b\x08", "\x1b\x7f"])
        {
            assert!(matches!(event, Event::Text(value) if value == expected));
        }
        assert!(matches!(events[5], Event::Key { pressed: false, .. }));
        assert!(matches!(events[6], Event::Key { pressed: true, .. }));
    }

    #[test]
    fn paste_confirmation_matches_line_break_and_utf16_limits() {
        for text in ["", "echo hello", "ls\n", "ls\r\n", "ls\r"] {
            assert!(!needs_paste_warning(text));
        }
        for text in ["ls\ncd /", "ls\r\ncd /", "ls\r\n\r\n", "ls\rcd /"] {
            assert!(needs_paste_warning(text));
        }
        assert!(!needs_paste_warning(&"💡".repeat(1024)));
        assert!(needs_paste_warning(&"💡".repeat(1025)));
    }
}
