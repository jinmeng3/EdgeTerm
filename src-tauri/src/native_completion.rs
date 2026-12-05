use eframe::egui::{self, Event, ImeEvent, Key, Modifiers, Sense};
use egui_xterm::{Terminal, TerminalResponse};

use super::command::{cursor_line, prompt_end};
use crate::model::SessionInfo;
use crate::native_theme::Palette;
use crate::store::Store;

#[derive(Default)]
pub(super) struct Completion {
    input: String,
    rows: Vec<String>,
    selected: Option<usize>,
    marker: Option<u64>,
    dismissed: Option<String>,
    composing: bool,
    reveal_selected: bool,
}

impl Completion {
    pub(super) fn interact(&mut self, ui: &egui::Ui, store: &Store, session: &SessionInfo,
        terminal: &Terminal, terminal_rect: egui::Rect, grid: egui::Rect, cell: egui::Vec2, enabled: bool, erase: char) -> Option<String> {
        let prompt = current_prompt(terminal);
        let command = prompt.as_ref().map(|(_, line, start)| &line[*start..]);
        let popup_visible = enabled && !self.composing
            && popup_geometry(grid, terminal_rect, cell, terminal, prompt.as_ref(), self.rows.len()).is_some();

        if let Some(error) = store.poll_command_history_error() {
            eprintln!("Could not record terminal command: {error}");
        }
        let mac = ui.ctx().os() == egui::os::OperatingSystem::Mac;
        let mut payload = None;
        let mut edited = false;
        ui.input_mut(|input| input.events.retain(|event| {
            match event {
                Event::Ime(ImeEvent::Preedit { text, .. }) => self.composing = !text.is_empty(),
                Event::Ime(ImeEvent::Commit(_)) => {
                    self.composing = false;
                    edited = true;
                }
                Event::Text(_) | Event::Paste(_) | Event::Cut => edited = true,
                _ => {}
            }
            let Event::Key { key, pressed: true, modifiers, .. } = event else { return true; };
            if self.composing || edited { return true; }
            match if popup_visible && !self.composing { self.popup_key(*key, *modifiers, mac) } else { None } {
                Some(PopupKey::Down) => {
                    self.selected = Some(self.selected.map_or(0, |index| (index + 1).min(self.rows.len() - 1)));
                    self.reveal_selected = true;
                }
                Some(PopupKey::Up) => {
                    self.selected = self.selected.and_then(|index| index.checked_sub(1));
                    self.reveal_selected = true;
                }
                Some(PopupKey::Dismiss) => self.dismiss(self.input.clone()),
                Some(PopupKey::Accept(index)) => {
                    payload = Some(self.accept(index, erase));
                    edited = true;
                }
                Some(PopupKey::Forget(index)) => self.forget(index, store, session),
                None => {
                    if *key == Key::Enter && modifiers.is_none() {
                        if let Some(command) = command {
                            if let Err(error) = store.record_command(command.trim(), &history_host(session)) {
                                eprintln!("Could not record terminal command: {error}");
                            }
                            self.dismiss(command.to_owned());
                        }
                        edited = true;
                    } else if matches!(key, Key::Backspace | Key::Delete | Key::Tab | Key::ArrowLeft
                        | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown | Key::Home | Key::End) {
                        // The shell will process this before the next terminal snapshot.
                        edited = true;
                    }
                    return true;
                }
            }
            false
        }));
        payload
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, store: &Store, session: &SessionInfo,
        response: &TerminalResponse, terminal: &Terminal, colors: &Palette, erase: char) -> Option<String> {
        if !response.response.has_focus() { return None; }
        let prompt = current_prompt(terminal);
        self.sync(store, session, prompt.as_ref(), true);
        if self.composing { return None; }

        prompt.as_ref()?;
        let terminal_rect = response.response.rect;
        let grid = terminal_rect.intersect(ui.clip_rect());
        let cell = response.cell_size;
        let geometry = popup_geometry(grid, terminal_rect, cell, terminal, prompt.as_ref(), self.rows.len())?;
        let PopupGeometry { pos, size, width, height } = geometry;
        let row_height = 22.0;
        let id = response.response.id.with("completion");
        let font = egui::FontId::monospace(response.effective_font_size);
        let mac = ui.ctx().os() == egui::os::OperatingSystem::Mac;
        let zh = crate::native_panel_style::is_chinese(ui.ctx());
        let remove_hint = match (zh, mac) {
            (false, false) => "Remove from History (Shift+Delete)",
            (false, true) => "Remove from History (⇧⌫)",
            (true, false) => "从历史记录中移除 (Shift+Delete)",
            (true, true) => "从历史记录中移除 (⇧⌫)",
        };
        let reveal_selected = std::mem::take(&mut self.reveal_selected);
        let action = egui::Area::new(id).fixed_pos(pos).default_size(size).constrain_to(grid)
            .order(egui::Order::Foreground).sense(Sense::hover()).fade_in(false)
            .show(ui.ctx(), |ui| {
                let popup = egui::Rect::from_min_size(ui.cursor().min, size);
                ui.set_clip_rect(popup.intersect(grid));
                ui.painter().rect_filled(popup, 4.0, colors.panel);
                ui.spacing_mut().item_spacing.y = 0.0;
                let action = egui::ScrollArea::vertical().max_height(height).auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.set_width(width);
                        let mut action = None;
                        for (index, text) in self.rows.iter().enumerate() {
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(width, row_height), Sense::hover());
                            let remove = rect.with_min_x(rect.right() - row_height);
                            let label = rect.with_max_x(remove.left());
                            let sense = Sense::click().difference(Sense::focusable_noninteractive());
                            let entry = ui.interact(label, id.with(("entry", index)), sense);
                            let delete = ui.interact(remove, id.with(("remove", index)), sense).on_hover_text(remove_hint);
                            let painter = ui.painter().with_clip_rect(rect);
                            if Some(index) == self.selected {
                                painter.rect_filled(rect, 2.0, colors.accent.gamma_multiply(0.22));
                            } else if entry.hovered() || delete.hovered() {
                                painter.rect_filled(rect, 2.0, colors.hover);
                            }
                            if reveal_selected && Some(index) == self.selected {
                                entry.scroll_to_me(None);
                            }
                            let mut job = egui::text::LayoutJob::default();
                            let mut append = |text, color| job.append(text, 0.0, egui::TextFormat::simple(font.clone(), color));
                            if let Some(offset) = text.find(&self.input) {
                                let end = offset + self.input.len();
                                append(&text[..offset], colors.text);
                                append(&text[offset..end], colors.accent);
                                append(&text[end..], colors.text);
                            } else {
                                append(text, colors.text);
                            }
                            job.wrap = egui::text::TextWrapping::truncate_at_width(label.width());
                            let galley = ui.painter().layout_job(job);
                            let text_pos = egui::pos2(label.left(), label.center().y - galley.size().y * 0.5);
                            painter.with_clip_rect(label).galley(text_pos, galley, colors.text);
                            let _ = entry.clone().on_hover_text(text);
                            ui.painter().text(remove.center(), egui::Align2::CENTER_CENTER, "×",
                                egui::FontId::proportional(crate::native_panel_style::text_size(ui, 1.0)), if delete.hovered() { colors.text } else { colors.muted });
                            if delete.clicked() { action = Some(PopupKey::Forget(index)); }
                            if entry.clicked() { action = Some(PopupKey::Accept(index)); }
                        }
                        action
                    }).inner;
                ui.painter().rect_stroke(popup, 4.0, egui::Stroke::new(1.0, colors.border), egui::StrokeKind::Inside);
                action
            }).inner;
        match action? {
            PopupKey::Accept(index) => Some(self.accept(index, erase)),
            PopupKey::Forget(index) => { self.forget(index, store, session); None }
            _ => None,
        }
    }

    fn sync(&mut self, store: &Store, session: &SessionInfo, prompt: Option<&(u64, String, usize)>, enabled: bool) {
        let Some((marker, line, start)) = prompt else {
            self.marker = None;
            self.input.clear();
            self.rows.clear();
            self.selected = None;
            self.dismissed = None;
            return;
        };
        let input = &line[*start..];
        if self.marker != Some(*marker) {
            self.marker = Some(*marker);
            self.input.clear();
            self.dismissed = None;
        }
        if !enabled {
            self.input.clear();
            self.rows.clear();
            self.selected = None;
        } else if self.input != input {
            self.input.clear();
            self.input.push_str(input);
            self.rows.clear();
            self.selected = None;
            if self.dismissed.as_deref() != Some(input) {
                self.dismissed = None;
                if input.chars().filter(|ch| !ch.is_whitespace()).take(2).count() >= 2 {
                    self.rows = store.suggest_commands(input, &history_host(session));
                }
            }
        }
    }

    fn popup_key(&self, key: Key, modifiers: Modifiers, mac: bool) -> Option<PopupKey> {
        if self.rows.is_empty() { return None; }
        if modifiers == Modifiers::SHIFT && (key == Key::Delete || (mac && key == Key::Backspace)) {
            return self.selected.map(PopupKey::Forget);
        }
        if !modifiers.is_none() { return None; }
        match key {
            Key::ArrowDown => Some(PopupKey::Down),
            Key::ArrowUp if self.selected.is_some() => Some(PopupKey::Up),
            Key::Escape => Some(PopupKey::Dismiss),
            Key::Enter | Key::Tab => self.selected.map(PopupKey::Accept),
            _ => None,
        }
    }

    fn dismiss(&mut self, input: String) {
        self.dismissed = Some(input);
        self.rows.clear();
        self.selected = None;
    }

    fn accept(&mut self, index: usize, erase: char) -> String {
        let command = &self.rows[index];
        let payload = if let Some(suffix) = command.strip_prefix(&self.input) {
            suffix.to_owned()
        } else {
            let erasures = self.input.chars().count();
            let mut payload = String::with_capacity(erasures * erase.len_utf8() + command.len());
            payload.extend(std::iter::repeat_n(erase, erasures));
            payload.push_str(command);
            payload
        };
        self.dismiss(command.clone());
        payload
    }

    fn forget(&mut self, index: usize, store: &Store, session: &SessionInfo) {
        if let Err(error) = store.delete_command_history(&self.rows[index]) {
            eprintln!("Could not remove terminal command from history: {error}");
            return;
        }
        self.rows = store.suggest_commands(&self.input, &history_host(session));
        self.selected = self.selected.and_then(|index| self.rows.len().checked_sub(1).map(|last| index.min(last)));
        self.reveal_selected = true;
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PopupKey {
    Down,
    Up,
    Dismiss,
    Accept(usize),
    Forget(usize),
}

fn history_host(session: &SessionInfo) -> String {
    format!("{}:{}", session.protocol, session.address)
}

struct PopupGeometry {
    pos: egui::Pos2,
    size: egui::Vec2,
    width: f32,
    height: f32,
}

fn popup_geometry(grid: egui::Rect, terminal_rect: egui::Rect, cell: egui::Vec2, terminal: &Terminal,
    prompt: Option<&(u64, String, usize)>, rows: usize) -> Option<PopupGeometry> {
    if rows == 0 { return None; }
    let (marker, _, start) = prompt?;
    let cursor = terminal.cursor();
    let row_height = 22.0;
    let height = rows as f32 * row_height;
    let width = grid.width().min(420.0);
    let cursor_y = terminal_rect.top() + cursor.row as f32 * cell.y;
    let below = cursor_y + cell.y + 2.0;
    let above = cursor_y - 2.0;
    let below_space = grid.bottom() - below;
    let above_space = above - grid.top();
    let opens_below = below_space >= height || below_space >= above_space;
    let height = height.min(if opens_below { below_space } else { above_space });
    if height < row_height || width <= row_height { return None; }
    let column = prompt_column(terminal, *marker, *start);
    let x = (terminal_rect.left() + column as f32 * cell.x).clamp(grid.left(), grid.right() - width);
    let y = if opens_below { below } else { above - height };
    let pos = egui::pos2(x, y);
    let size = egui::vec2(width, height);
    Some(PopupGeometry { pos, size, width, height })
}

fn current_prompt(terminal: &Terminal) -> Option<(u64, String, usize)> {
    if terminal.display_offset() != 0 { return None; }
    let (marker, line) = cursor_line(terminal)?;
    let start = prompt_end(&line)?;
    Some((marker, line, start))
}

fn prompt_column(terminal: &Terminal, marker: u64, mut bytes: usize) -> usize {
    let grid = terminal.grid();
    let row = terminal.cursor().row;
    if grid.live_viewport_to_abs(row).0 != marker { return 0; }
    let Some(row) = grid.viewport_row(row) else { return 0; };
    let mut grapheme = String::new();
    for (column, cell) in row.cells().iter().enumerate() {
        if cell.is_wide_spacer() || cell.is_wrap_spacer() || cell.is_sized_spacer() { continue; }
        if bytes == 0 { return column; }
        let len = if let Some(extra) = grid.cell_extra(cell.extra_id) {
            grapheme.clear();
            extra.write_grapheme(cell.codepoint, &mut grapheme);
            grapheme.len()
        } else {
            cell.codepoint.len_utf8()
        };
        bytes = bytes.saturating_sub(len);
    }
    row.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passive_keys_go_to_the_shell_and_active_delete_is_platform_specific() {
        let mut completion = Completion { rows: vec!["git status".into()], ..Default::default() };
        for key in [Key::ArrowUp, Key::Enter, Key::Tab, Key::Backspace] {
            assert_eq!(completion.popup_key(key, Modifiers::NONE, false), None);
        }
        assert_eq!(completion.popup_key(Key::ArrowDown, Modifiers::NONE, false), Some(PopupKey::Down));
        assert_eq!(completion.popup_key(Key::Escape, Modifiers::NONE, false), Some(PopupKey::Dismiss));
        assert_eq!(completion.popup_key(Key::Delete, Modifiers::SHIFT, false), None);
        completion.selected = Some(0);
        assert_eq!(completion.popup_key(Key::ArrowUp, Modifiers::NONE, false), Some(PopupKey::Up));
        for key in [Key::Enter, Key::Tab] {
            assert_eq!(completion.popup_key(key, Modifiers::NONE, false), Some(PopupKey::Accept(0)));
            assert_eq!(completion.popup_key(key, Modifiers::SHIFT, false), None);
        }
        assert_eq!(completion.popup_key(Key::Delete, Modifiers::SHIFT, false), Some(PopupKey::Forget(0)));
        assert_eq!(completion.popup_key(Key::Backspace, Modifiers::SHIFT, false), None);
        assert_eq!(completion.popup_key(Key::Backspace, Modifiers::SHIFT, true), Some(PopupKey::Forget(0)));
        assert_eq!(completion.popup_key(Key::Delete, Modifiers::SHIFT | Modifiers::ALT, true), None);
    }

    #[test]
    fn accepting_substrings_erases_one_character_at_a_time_with_configured_backspace() {
        let mut completion = Completion {
            input: "猫é".into(), rows: vec!["echo 猫é".into()], selected: Some(0), ..Default::default()
        };
        assert_eq!(completion.accept(0, '\x08'), "\x08\x08echo 猫é");
        assert_eq!(completion.dismissed.as_deref(), Some("echo 猫é"));
        assert!(completion.rows.is_empty());

        completion.input = "echo ".into();
        completion.rows = vec!["echo 猫é".into()];
        assert_eq!(completion.accept(0, '\x7f'), "猫é");
    }

    #[test]
    fn command_stops_at_the_cursor_and_anchor_counts_terminal_cells() {
        let mut terminal = Terminal::new(40, 6, Default::default());
        terminal.advance("\r\nu@h:猫$ git status\x1b[6D".as_bytes());
        let (marker, line, start) = current_prompt(&terminal).unwrap();
        assert_eq!(&line[start..], "git ");
        assert_eq!(prompt_column(&terminal, marker, start), 8);
    }
}
