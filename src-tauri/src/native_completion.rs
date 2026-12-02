use eframe::egui::{self, Event, Key};

use super::command::{cursor_line, prompt_end};
use crate::model::SessionInfo;
use crate::store::Store;

#[derive(Default)]
pub(super) struct Completion {
    input: String,
    rows: Vec<String>,
    selected: usize,
    dismissed: bool,
}

impl Completion {
    pub(super) fn interact(&mut self, ui: &egui::Ui, store: &Store, session: &SessionInfo,
        terminal: &egui_xterm::Terminal, enabled: bool) -> Option<String> {
        let Some((_, line)) = cursor_line(terminal) else { self.rows.clear(); return None; };
        let Some(start) = prompt_end(&line) else { self.rows.clear(); return None; };
        let input = &line[start..];
        if ui.input(|input| input.events.iter().any(|event| matches!(event,
            Event::Key { key: Key::Enter, pressed: true, modifiers, .. } if modifiers.is_none())))
        {
            let host = format!("{}:{}", session.protocol, session.address);
            if let Err(error) = store.record_command(input.trim(), &host) {
                eprintln!("Could not record terminal command: {error}");
            }
            self.rows.clear();
            self.dismissed = true;
            return None;
        }
        if !enabled || input.chars().filter(|ch| !ch.is_whitespace()).take(2).count() < 2 {
            self.input.clear();
            self.rows.clear();
            self.dismissed = false;
            return None;
        }
        if self.input != input {
            self.input.clear();
            self.input.push_str(input);
            self.selected = 0;
            self.dismissed = false;
            let host = format!("{}:{}", session.protocol, session.address);
            self.rows = store.suggest_commands(input, &host);
        }
        if self.dismissed || self.rows.is_empty() { return None; }
        let key = ui.input_mut(|input| {
            for key in [Key::Tab, Key::ArrowUp, Key::ArrowDown, Key::Escape] {
                if input.consume_key(egui::Modifiers::NONE, key) { return Some(key); }
            }
            None
        });
        match key {
            Some(Key::ArrowUp) => self.selected = (self.selected + self.rows.len() - 1) % self.rows.len(),
            Some(Key::ArrowDown) => self.selected = (self.selected + 1) % self.rows.len(),
            Some(Key::Escape) => self.dismissed = true,
            Some(Key::Tab) => return Some(self.accept(self.selected)),
            _ => {}
        }
        None
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, response: &egui_xterm::TerminalResponse,
        terminal: &egui_xterm::Terminal, colors: &crate::native_theme::Palette) -> Option<String> {
        if self.dismissed || self.rows.is_empty() || !response.response.has_focus() { return None; }
        let grid = response.response.rect;
        let (row, col) = terminal.cursor_pos();
        let row_height = 22.0;
        let height = self.rows.len() as f32 * row_height;
        let width = grid.width().min(420.0);
        let x = (grid.left() + f32::from(col) * response.cell_size.x).min(grid.right() - width);
        let below = grid.top() + (f32::from(row) + 1.0) * response.cell_size.y;
        let y = if below + height <= grid.bottom() { below }
            else { (below - height - response.cell_size.y).max(grid.top()) };
        let popup = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, height));
        let painter = ui.painter().with_clip_rect(grid);
        painter.rect_filled(popup, 4.0, colors.panel);
        painter.rect_stroke(popup, 4.0, egui::Stroke::new(1.0, colors.border), egui::StrokeKind::Inside);
        let mut click = None;
        for (index, text) in self.rows.iter().enumerate() {
            let rect = egui::Rect::from_min_size(egui::pos2(x, y + index as f32 * row_height), egui::vec2(width, row_height));
            let option = ui.interact(rect, response.response.id.with(("completion", index)), egui::Sense::click());
            if index == self.selected || option.hovered() { painter.rect_filled(rect, 2.0, colors.hover); }
            painter.with_clip_rect(rect.intersect(grid)).text(rect.left_center() + egui::vec2(8.0, 0.0),
                egui::Align2::LEFT_CENTER, text, egui::FontId::monospace(response.effective_font_size), colors.text);
            if option.clicked() { click = Some(index); }
        }
        click.map(|index| {
            response.response.request_focus();
            self.accept(index)
        })
    }

    fn accept(&mut self, index: usize) -> String {
        self.dismissed = true;
        let command = &self.rows[index];
        if let Some(suffix) = command.strip_prefix(&self.input) { return suffix.to_owned(); }
        let mut payload = "\x7f".repeat(self.input.chars().count());
        payload.push_str(command);
        payload
    }
}
