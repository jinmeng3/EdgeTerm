use eframe::egui::{self, Color32, Key, Modifiers, Rect};
use crate::native_panel_style::{self as chrome, Icon};
use egui_xterm::{SearchMatch, SearchQuery, SelectionKind, Terminal, TerminalInput, TerminalResponse, TerminalRuntime};

const MATCH_LIMIT: usize = 1000;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Options {
    case: bool,
    word: bool,
    regex: bool,
}
 
#[derive(Clone, PartialEq, Eq)]
struct SearchKey {
    text: String,
    options: Options,
    damage: u64,
    alternate: bool,
    scope: Option<Scope>,
}

impl SearchKey {
    fn matches(&self, text: &str, options: Options, damage: u64, alternate: bool, scope: Option<Scope>) -> bool {
        self.text == text && self.options == options && self.damage == damage
            && self.alternate == alternate && self.scope == scope
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Match {
    first: (u64, usize),
    last: (u64, usize),
}

impl Match {
    fn contains(self, other: Self) -> bool {
        self.first <= other.first && other.last <= self.last
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Scope {
    range: Match,
    columns: Option<(usize, usize)>,
    alternate: bool,
}

impl Scope {
    fn current(terminal: &Terminal) -> Option<Self> {
        let snapshot = terminal.active_snapshot();
        let selection = snapshot.selection?;
        if !terminal.has_non_empty_selection() { return None; }
        let (first, last) = selection.ordered_endpoints();
        let grid = terminal.grid();
        let start = selection.row_col_range(first.line, grid.row_by_abs(first.line)?)?.0;
        let end = selection.row_col_range(last.line, grid.row_by_abs(last.line)?)?.1;
        Some(Self {
            range: Match { first: (first.line.0, start), last: (last.line.0, end + 1) },
            columns: (selection.mode == SelectionKind::Block).then_some((start, end + 1)),
            alternate: snapshot.is_alt_screen,
        })
    }

    fn contains(self, found: Match) -> bool {
        self.range.contains(found) && self.columns.is_none_or(|(left, right)| {
            found.first.0 == found.last.0 && found.first.1 >= left && found.last.1 <= right
        })
    }
}

#[derive(Default)]
pub(crate) struct TerminalSearch {
    open: bool,
    focus: bool,
    select_query: bool,
    step: i8,
    text: String,
    options: Options,
    scope: Option<Scope>,
    matches: Vec<Match>,
    raw_matches: Vec<Match>,
    search_key: Option<SearchKey>,
    index: Option<usize>,
    error: Option<String>,
    no_selection: bool,
    damage: Option<(u64, bool)>,
}

impl TerminalSearch {
    pub(crate) fn request(&mut self, terminal: &Terminal, next: bool) {
        if !self.open || !next || self.text.is_empty() {
            let selection = terminal.selection_text().filter(|text| !text.is_empty() && !text.contains('\n'));
            self.select_query = self.open && selection.as_ref().is_none_or(|text| *text == self.text);
            if let Some(selection) = selection {
                if self.text != selection {
                    self.text = selection;
                    self.damage = None;
                    self.index = None;
                }
            } else if !self.open {
                self.text.clear();
            }
            self.focus = true;
        }
        self.open = true;
        if next { self.step = 1; }
    }

    pub(crate) fn prepare<I: TerminalInput>(&mut self, runtime: &mut TerminalRuntime<I>) {
        if runtime.search_bar_mut().open {
            self.request(runtime.terminal(), false);
            runtime.close_search();
            runtime.terminal_mut().clear_search();
        }
    }

    pub(crate) fn show(&mut self, ui: &egui::Ui, terminal: &mut Terminal, rendered: &TerminalResponse, workspace: Rect) {
        if !self.open { return; }
        let terminal_rect = rendered.response.rect.intersect(ui.clip_rect());
        let rect = if terminal_rect.width() < 120.0 || terminal_rect.height() < 35.0 {
            workspace
        } else {
            terminal_rect
        };
        let ctx = ui.ctx();
        let id = rendered.response.id.with("search");
        let query_id = id.with("query");
        let options_id = egui::Id::unique("terminal-find-options");
        let t = crate::native_panel_style::translator(ctx);
        let mut dirty = false;
        let mut close = false;
        let mut step = std::mem::take(&mut self.step);
        let mut toggle_scope = false;
        if self.focus {
            self.options = ctx.data(|data| data.get_temp(options_id)).unwrap_or_default();
        }
        let width = (rect.width() - 10.0).clamp(0.0, 432.0);
        egui::Area::new(id).order(egui::Order::Foreground).movable(false)
            .fixed_pos(egui::pos2(rect.right() - width - 5.0, rect.top() + 5.0))
            .constrain_to(rect).show(ctx, |ui| {
                egui::Frame::popup(ui.style()).inner_margin(egui::Margin::same(5)).show(ui, |ui| {
                    ui.set_width((width - 12.0).max(0.0));
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let active = ctx.memory(|memory| memory.has_focus(query_id));
                        let was_active = ctx.memory(|memory| memory.had_focus_last_frame(query_id));
                        if active || was_active {
                            close |= ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
                        }
                        if active && !close {
                            let mac = ctx.os() == egui::os::OperatingSystem::Mac;
                            let toggle = if mac { Modifiers::MAC_CMD | Modifiers::ALT } else { Modifiers::ALT };
                            ctx.input_mut(|input| {
                                if input.consume_key(Modifiers::SHIFT, Key::Enter) { step = -1; }
                                else if input.consume_key(Modifiers::NONE, Key::Enter) { step = 1; }
                                if input.consume_key(toggle, Key::C) { self.options.case = !self.options.case; dirty = true; }
                                if input.consume_key(toggle, Key::W) { self.options.word = !self.options.word; dirty = true; }
                                if input.consume_key(toggle, Key::R) { self.options.regex = !self.options.regex; dirty = true; }
                                toggle_scope |= input.consume_key(toggle, Key::L);
                            });
                        }
                        let mut field = egui::TextEdit::singleline(&mut self.text).id(query_id)
                            .return_key(None).desired_width((width - 40.0).clamp(0.0, 190.0))
                            .hint_text(t("Find")).show(ui);
                        if std::mem::take(&mut self.focus) {
                            field.response.request_focus();
                            if std::mem::take(&mut self.select_query) {
                                field.state.cursor.set_char_range(Some(egui::text::CCursorRange::select_all_str(&self.text)));
                                field.state.store(ctx, query_id);
                            }
                        }
                        dirty |= field.response.changed();
                        close |= search_icon_button(ui, Icon::Close, t("Close"), false).clicked();
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        for (value, icon, hint) in [
                            (&mut self.options.case, Icon::CaseSensitive, "Match Case"),
                            (&mut self.options.word, Icon::WholeWord, "Match Whole Word"),
                            (&mut self.options.regex, Icon::Regex, "Use Regular Expression"),
                        ] {
                            if search_icon_button(ui, icon, t(hint), *value).clicked() {
                                *value = !*value;
                                dirty = true;
                            }
                        }
                        toggle_scope |= search_icon_button(ui, Icon::ListSelection, t("Find in Selection"), self.scope.is_some()).clicked();
                        let count = self.matches.len();
                        let total = if count == MATCH_LIMIT { format!("{count}+") } else { count.to_string() };
                        if self.error.is_none() && !self.text.is_empty() && count == 0 {
                            ui.label(t("No results"));
                        } else if let Some(index) = self.index {
                            ui.label(format!("{}/{total}", index + 1));
                        } else if count > 0 {
                            ui.label(total);
                        }
                        if ui.add_enabled_ui(count > 0, |ui| search_icon_button(ui, Icon::Up, t("Previous match"), false)).inner.clicked() { step = -1; }
                        if ui.add_enabled_ui(count > 0, |ui| search_icon_button(ui, Icon::Down, t("Next match"), false)).inner.clicked() { step = 1; }
                    });
                    if let Some(error) = &self.error {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    } else if self.no_selection {
                        ui.label(t("No selection"));
                    }
                });
            });
        if close {
            self.open = false;
            self.scope = None;
            self.matches.clear();
            self.raw_matches.clear();
            self.search_key = None;
            self.index = None;
            self.damage = None;
            self.error = None;
            self.no_selection = false;
            rendered.response.request_focus();
            return;
        }
        if toggle_scope {
            let had_scope = self.scope.is_some();
            self.scope = if had_scope { None } else { Scope::current(terminal) };
            self.no_selection = !had_scope && self.scope.is_none();
            dirty = true;
        }
        let current = (terminal.damage_epoch(), terminal.active_modes().alt_screen);
        if dirty || self.damage != Some(current) {
            ctx.data_mut(|data| data.insert_temp(options_id, self.options));
            if dirty { self.index = None; }
            self.refresh(terminal);
            if self.index.is_none() && !self.matches.is_empty() && step == 0 { step = 1; }
            ctx.request_repaint();
        }
        if step != 0 && !self.matches.is_empty() {
            let n = self.matches.len();
            let index = match self.index {
                Some(index) if step > 0 => (index + 1) % n,
                Some(index) => (index + n - 1) % n,
                None if step > 0 => 0,
                None => n - 1,
            };
            self.index = Some(index);
            let grid = terminal.grid();
            let target = self.matches[index].first.0;
            let top = grid.screen_to_abs(0).0;
            if target < top || target >= top + u64::from(rendered.rows) {
                let delta = (top as i128 - target as i128 + i128::from(rendered.rows / 2))
                    .clamp(i128::from(i32::MIN), i128::from(i32::MAX));
                terminal.scroll_display(delta as i32);
            }
            ctx.request_repaint();
        }
        self.damage = Some((terminal.damage_epoch(), terminal.active_modes().alt_screen));
        if self.damage != Some(current) { return; }
        self.paint(ui, terminal, rendered, rect);
    }

    fn refresh(&mut self, terminal: &mut Terminal) {
        let previous = self.index.and_then(|index| self.matches.get(index)).map(|found| found.first);
        self.matches.clear();
        self.error = None;
        self.index = None;
        if self.text.is_empty() { return; }
        let damage = terminal.damage_epoch();
        let alternate = terminal.active_modes().alt_screen;
        let reusable = self.search_key.as_ref().is_some_and(|key| {
            key.matches(&self.text, self.options, damage, alternate, self.scope)
        });
        if !reusable {
            self.raw_matches.clear();
            self.search_key = None;
            let query = SearchQuery::literal(&self.text).with_regex(self.options.regex)
                .with_case_sensitive(self.options.case).with_whole_word(self.options.word);
            match terminal.search(&query) {
                Ok(matches) => {
                    let oldest = terminal.grid().oldest_abs_line().0;
                    self.raw_matches.extend(matches.into_iter().map(|m| absolute(m, oldest))
                        .filter(|&found| self.scope.is_none_or(|scope| scope.alternate == alternate && scope.contains(found)))
                        .take(MATCH_LIMIT));
                    self.search_key = Some(SearchKey {
                        text: self.text.clone(), options: self.options, damage, alternate, scope: self.scope,
                    });
                }
                Err(error) => self.error = Some(error.to_string()),
            }
            terminal.clear_search();
        }
        self.matches.extend(self.raw_matches.iter().copied());
        self.index = previous.and_then(|point| self.matches.iter().position(|item| item.first == point));
    }

    fn paint(&self, ui: &egui::Ui, terminal: &Terminal, rendered: &TerminalResponse, clip: Rect) {
        let top = terminal.grid().screen_to_abs(0).0;
        let bottom = top + u64::from(rendered.rows.saturating_sub(1));
        let origin = rendered.response.rect.min;
        let cell = rendered.cell_size;
        let painter = ui.painter().with_clip_rect(clip);
        let paint_range = |found: Match, fill: Color32, columns: Option<(usize, usize)>| {
            for row in found.first.0.max(top)..=found.last.0.min(bottom) {
                let (start, end) = columns.unwrap_or_else(|| (
                    if row == found.first.0 { found.first.1 } else { 0 },
                    if row == found.last.0 { found.last.1 } else { usize::from(rendered.cols) },
                ));
                let position = origin + egui::vec2(start as f32 * cell.x, (row - top) as f32 * cell.y);
                painter.rect_filled(Rect::from_min_size(position,
                    egui::vec2(end.saturating_sub(start) as f32 * cell.x, cell.y)), 2.0, fill);
            }
        };
        if let Some(scope) = self.scope.filter(|scope| scope.alternate == terminal.active_modes().alt_screen) {
            paint_range(scope.range, ui.visuals().selection.bg_fill.gamma_multiply(0.35), scope.columns);
        }
        let start = self.matches.partition_point(|found| found.last.0 < top);
        for (index, &found) in self.matches.iter().enumerate().skip(start).take_while(|(_, found)| found.first.0 <= bottom) {
            let fill = if self.index == Some(index) { Color32::from_rgba_unmultiplied(220, 130, 24, 150) }
                else { Color32::from_rgba_unmultiplied(234, 176, 47, 75) };
            paint_range(found, fill, None);
        }
    }
}

fn search_icon_button(ui: &mut egui::Ui, icon: Icon, hint: &str, selected: bool) -> egui::Response {
    let button = egui::Button::new("").selected(selected).min_size(egui::vec2(24.0, 24.0));
    let response = ui.add(button);
    let color = if response.hovered() || response.has_focus() || selected {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    chrome::draw_icon(ui, response.rect.center(), icon, color);
    response.on_hover_text(hint)
}
fn absolute(found: SearchMatch, oldest: u64) -> Match {
    Match {
        first: (oldest + found.line as u64, usize::from(found.start_col)),
        last: (oldest + found.end_line as u64, usize::from(found.end_col)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_scope_limits_matches_and_survives_scrolling() {
        let mut terminal = Terminal::new(24, 3, Default::default());
        terminal.advance(b"foo outside\r\ninside foo FOO\r\nfoo outside");
        terminal.selection_start(1, 0, SelectionKind::Stream);
        terminal.selection_update(1, 13);
        terminal.selection_finish();
        let mut search = TerminalSearch { text: "foo".into(), scope: Scope::current(&terminal), ..Default::default() };
        search.refresh(&mut terminal);
        assert_eq!(search.matches.len(), 2);
        assert_eq!(search.matches[0].first.1, 7);
        assert_eq!(search.matches[1].first.1, 11);
        terminal.advance(b"\r\nfoo outside");
        search.refresh(&mut terminal);
        assert_eq!(search.matches.len(), 2);
        assert_eq!(search.matches[0].first.0, search.scope.unwrap().range.first.0);
    }
    #[test]
    fn invalid_regex_does_not_reuse_cleared_cached_matches() {
        let mut terminal = Terminal::new(64, 4, Default::default());
        terminal.advance(b"foo foo");
        let mut search = TerminalSearch { text: "foo".into(), ..Default::default() };
        search.refresh(&mut terminal);
        assert_eq!(search.matches.len(), 2);

        search.text = "[".into();
        search.options.regex = true;
        search.refresh(&mut terminal);
        assert!(search.error.is_some());

        search.text = "foo".into();
        search.options.regex = false;
        search.refresh(&mut terminal);
        assert_eq!(search.matches.len(), 2);
    }

    #[test]
    fn scoped_results_after_global_match_limit_are_kept() {
        let mut terminal = Terminal::new(64, 4, Default::default());
        let mut contents = Vec::new();
        for _ in 0..1004 {
            contents.extend_from_slice(b"foo\r\n");
        }
        contents.extend_from_slice(b"foo");
        terminal.advance(&contents);
        terminal.selection_start(3, 0, SelectionKind::Stream);
        terminal.selection_update(3, 3);
        terminal.selection_finish();

        let mut search = TerminalSearch { text: "foo".into(), scope: Scope::current(&terminal), ..Default::default() };
        search.refresh(&mut terminal);
        assert_eq!(search.raw_matches.len(), 1);
        assert_eq!(search.matches.len(), 1);
    }

}
