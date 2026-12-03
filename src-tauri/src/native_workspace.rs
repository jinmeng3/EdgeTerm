use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};

use super::{command::ActivityKind, Connection, NativeApp, NativeTerminal, Side};
use crate::native_layout::SplitDirection;
use crate::native_theme::Palette;

const TAB_STRIP_HEIGHT: f32 = 30.0;
const TAB_ACTION_WIDTH: f32 = 24.0;
const TAB_OVERFLOW_FADE: f32 = 28.0;
const TAB_EDGE_TOLERANCE: f32 = 1.0;

fn tab_strip_overflows(total_width: f32, available: f32, reconnect: bool) -> bool {
    let reconnect_extra = if reconnect { 1.0 } else { 0.0 };
    total_width > (available - (2.0 + reconnect_extra) * TAB_ACTION_WIDTH).max(0.0)
        + TAB_EDGE_TOLERANCE
}

#[derive(Clone, Copy, Default)]
struct TabStripState {
    offset: f32,
    active_number: Option<usize>,
    overflowing: bool,
    viewport_width: f32,
}

struct WorkspaceTab<'a> {
    index: usize,
    id: &'a String,
    session: &'a NativeTerminal,
    left: f32,
    right: f32,
    number: Arc<egui::Galley>,
    title: Arc<egui::Galley>,
}

#[derive(Clone)]
struct TabDrag {
    id: String,
    pane: String,
}

enum WorkspaceAction {
    Activate(String),
    New(String),
    Close(Vec<String>),
    Duplicate(String, String),
    Save(String),
    ToggleConnection(String),
    RevealCwd(String),
    Split { pane: String, session: Option<String>, side: Side },
    Move(TabDrag, String, Option<String>, Option<Side>),
}

impl NativeApp {
    pub(super) fn show_workspace(&mut self, ui: &mut egui::Ui, colors: &Palette, use_zh: bool) {
        let mut action = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(colors.editor))
            .show(ui, |ui| {
                let area = ui.available_rect_before_wrap();
                let focused = ui.memory(|memory| memory.focused());
                let layout = self.layout.layout_rects();
                let single_pane = layout.panes.len() == 1;
                for (pane, rect) in &layout.panes {
                    let rect = Rect::from_min_max(
                        Pos2::new(area.left() + area.width() * rect.x as f32,
                                  area.top() + area.height() * rect.y as f32),
                        Pos2::new(area.left() + area.width() * (rect.x + rect.w) as f32,
                                  area.top() + area.height() * (rect.y + rect.h) as f32),
                    );
                    ui.scope_builder(egui::UiBuilder::new().id_salt(pane).max_rect(rect), |pane_ui| {
                        pane_ui.set_clip_rect(rect);
                        let strip = rect.with_max_y((rect.top() + TAB_STRIP_HEIGHT).min(rect.bottom()));
                        let restore_focus = self.show_tab_strip(pane_ui, strip, pane, colors, use_zh, &mut action);
                        let body = rect.with_min_y(strip.bottom());
                        pane_ui.scope_builder(egui::UiBuilder::new().id_salt("terminal").max_rect(body), |body_ui| {
                            body_ui.set_clip_rect(body);
                            if let Some(id) = self.pane_active.get(pane).cloned() {
                                if let Some(session) = self.terminals.get_mut(&id) {
                                    let accepting_input = session.connection == Connection::Connected
                                        && !self.xmodem.contains_key(&id)
                                        && !self.zmodem.get(&id).is_some_and(super::ZmodemBridge::is_active);
                                    if let Some(files) = &mut session.files {
                                        if session.connection == Connection::Connected {
                                            files.show(body_ui, &id, &session.info.protocol, &session.info.address,
                                                &self.state, self.runtime.handle(), use_zh);
                                        } else {
                                            let message = Rect::from_center_size(body.center(), Vec2::new(body.width(), 36.0));
                                            body_ui.place(message, egui::Label::new(&session.status));
                                        }
                                    } else if session.tmux.is_active() {
                                        session.show_tmux(body_ui, &self.preferences, self.active_pane == *pane, accepting_input);
                                    } else {
                                        let (grid_size, reveal_cwd) = session.show_terminal(body_ui, &self.preferences, colors,
                                            self.active_pane == *pane, accepting_input, &self.state.store);
                                        if reveal_cwd { action = Some(WorkspaceAction::RevealCwd(id.clone())); }
                                        if session.connection == Connection::Connected && session.grid_size != grid_size {
                                            session.grid_size = grid_size;
                                            if let Err(error) = self.state.sessions.send(
                                                &id, crate::session::SessionCommand::Resize { cols: grid_size.0, rows: grid_size.1 },
                                            ) {
                                                self.notice = Some(crate::native_app::NativeNotice::failure(format!("Could not resize terminal: {error}")));
                                            }
                                        }
                                    }
                                    if session.connection == Connection::Closed {
                                        let terminal_focused = session.interaction.focus.is_some_and(|id| body_ui.memory(|memory| memory.has_focus(id)));
                                        if terminal_focused && self.active_pane == *pane
                                            && body_ui.input(|input| input.key_pressed(egui::Key::Enter))
                                        {
                                            action = Some(WorkspaceAction::ToggleConnection(id.clone()));
                                        }
                                    }
                                }
                            } else {
                                self.show_empty_pane(body_ui, pane, colors, use_zh, &mut action);
                            }
                            if body_ui.input(|input| input.pointer.any_pressed()
                                && input.pointer.interact_pos().is_some_and(|pos| body.contains(pos)))
                                && self.active_pane != *pane && action.is_none()
                            {
                                action = Some(WorkspaceAction::Activate(pane.clone()));
                            }
                            let drop = body_ui.interact(body, body_ui.scope_id().with("tab-drop"), Sense::hover());
                            if let Some(drag) = drop.dnd_hover_payload::<TabDrag>() {
                                if let Some(pos) = body_ui.input(|input| input.pointer.interact_pos()) {
                                    let (zone, highlight) = drop_zone(body, pos);
                                    let can_move = drag.pane != *pane || (zone.is_some()
                                        && self.pane_tabs.get(pane).is_some_and(|tabs| tabs.len() > 1));
                                    if can_move {
                                        body_ui.painter().rect_filled(highlight, 0.0, colors.accent.gamma_multiply(0.24));
                                        if drop.dnd_release_payload::<TabDrag>().is_some() {
                                            action = Some(WorkspaceAction::Move((*drag).clone(), pane.clone(), None, zone));
                                        }
                                    }
                                }
                            }
                        });
                        if let (true, Some(focus)) = (restore_focus, focused) {
                            pane_ui.memory_mut(|memory| memory.request_focus(focus));
                        }
                        if !single_pane && self.active_pane == *pane {
                            pane_ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.0, colors.accent), egui::StrokeKind::Inside);
                        }
                    });
                }
                for splitter in &layout.splitters {
                    let row = splitter.direction == SplitDirection::Row;
                    let x = area.left() + area.width() * splitter.rect.x as f32;
                    let y = area.top() + area.height() * splitter.rect.y as f32;
                    let line = if row {
                        [Pos2::new(x, y), Pos2::new(x, y + area.height() * splitter.rect.h as f32)]
                    } else {
                        [Pos2::new(x, y), Pos2::new(x + area.width() * splitter.rect.w as f32, y)]
                    };
                    let response = ui.interact(
                        Rect::from_two_pos(line[0], line[1]).expand(4.0),
                        ui.scope_id().with(("splitter", &splitter.path, splitter.index)),
                        Sense::drag(),
                    ).on_hover_cursor(if row { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::ResizeVertical });
                    if response.dragged() {
                        let delta = response.drag_delta();
                        let (delta, extent) = if row { (delta.x, area.width()) } else { (delta.y, area.height()) };
                        self.layout = self.layout.resize_split(&splitter.path, splitter.index,
                            f64::from(delta / (extent * splitter.extent as f32).max(1.0)), 0.1);
                    }
                    if response.drag_stopped() {
                        self.save_layout();
                    }
                    let color = if response.hovered() || response.dragged() { colors.accent } else { colors.border };
                    ui.painter().line_segment(line, Stroke::new(1.0, color));
                }
            });
        if let Some(action) = action {
            self.apply_workspace_action(action);
        }
    }

    fn show_tab_strip(&self, ui: &mut egui::Ui, area: Rect, pane: &str, colors: &Palette, use_zh: bool,
                      action: &mut Option<WorkspaceAction>) -> bool {
        let tabs = self.pane_tabs.get(pane).map_or(&[][..], Vec::as_slice);
        let active = self.pane_active.get(pane);
        ui.painter().rect_filled(area, 0.0, colors.chrome);
        ui.painter().hline(area.x_range(), area.bottom(), Stroke::new(1.0, colors.border));
        let font_size = crate::native_panel_style::text_size(ui, 0.0);
        let font = egui::FontId::proportional(font_size);
        let number_font = egui::FontId::proportional(font_size * 0.9);
        let mut total_width = 0.0;
        let measured: Vec<_> = tabs.iter().enumerate().filter_map(|(index, id)| {
            let session = self.terminals.get(id)?;
            let number = ui.painter().layout_no_wrap(format!("{}.", session.tab_number), number_font.clone(), colors.muted);
            let label_padding = number.size().x + 60.0;
            let mut title = egui::text::LayoutJob::simple_singleline(
                tab_title(session).into_owned(), font.clone(), Color32::PLACEHOLDER);
            title.wrap = egui::text::TextWrapping::truncate_at_width((220.0 - label_padding).max(0.0));
            let title = ui.painter().layout_job(title);
            let left = total_width;
            total_width += if title.elided { 220.0 } else { (label_padding + title.size().x).clamp(74.0, 220.0) };
            Some(WorkspaceTab { index, id, session, left, right: total_width, number, title })
        }).collect();

        let state_id = ui.make_persistent_id("tab-strip-state");
        let mut state = ui.data(|data| data.get_temp::<TabStripState>(state_id)).unwrap_or_default();
        let available = area.width();
        let reconnect = active.and_then(|id| self.terminals.get(id))
            .is_some_and(|session| session.connection == Connection::Closed);
        let reconnect_extra = if reconnect { 1.0 } else { 0.0 };
        let overflow = tab_strip_overflows(total_width, available, reconnect);
        let menu_only = available < (2.0 + reconnect_extra) * 16.0
            || overflow && available < (3.0 + reconnect_extra) * 16.0;
        let compact_overflow = overflow && available < (5.0 + reconnect_extra) * 18.0;
        let base_actions = if menu_only { 1 } else if compact_overflow { 3 } else if overflow { 5 } else { 2 };
        let action_count = base_actions + usize::from(reconnect && !menu_only);
        let action_width = TAB_ACTION_WIDTH.min(available / action_count.max(1) as f32);
        let toolbar = area.with_min_x(area.right() - action_width * action_count as f32);
        let tab_area = area.with_max_x(toolbar.left());
        let viewport_width = tab_area.width();
        let max_offset = (total_width - viewport_width).max(0.0);
        let padding = TAB_OVERFLOW_FADE.min(viewport_width / 4.0);
        let shown = measured.iter().find(|tab| active == Some(tab.id));
        let active_number = shown.map(|tab| tab.session.tab_number);
        let mut offset = state.offset.clamp(0.0, max_offset);
        if active_number != state.active_number || overflow != state.overflowing
            || (viewport_width + TAB_EDGE_TOLERANCE < state.viewport_width && overflow)
        {
            if let Some(tab) = shown {
                if tab.right - tab.left > viewport_width {
                    offset = tab.left.min(max_offset);
                } else if tab.left < offset {
                    offset = (tab.left - padding).max(0.0);
                } else if tab.right > offset + viewport_width {
                    offset = (tab.right + padding - viewport_width).min(max_offset);
                }
            }
        }
        state.active_number = active_number;
        state.overflowing = overflow;
        state.viewport_width = viewport_width;
        let time = ui.input(|input| input.time);
        let motion = ui.style().animation_time > 0.0;

        let scroll = ui.scope_builder(egui::UiBuilder::new().id_salt("tabs").max_rect(tab_area), |ui| {
            ui.set_clip_rect(tab_area);
            ui.style_mut().always_scroll_the_only_direction = true;
            egui::ScrollArea::horizontal().scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .scroll_source(egui::scroll_area::ScrollSource::MOUSE_WHEEL)
                .min_scrolled_width(0.0).horizontal_scroll_offset(offset).content_margin(0.0).animated(false)
                .auto_shrink([false, false]).show(ui, |ui| {
                    let position = ui.input(|input| input.pointer.interact_pos()).filter(|pos| tab_area.contains(*pos));
                    let mut drag = position.and_then(|_| egui::DragAndDrop::payload::<TabDrag>(ui.ctx()));
                    let mut insert_before = None;
                    let (_, row) = ui.allocate_space(Vec2::new(total_width, tab_area.height()));
                    for tab in &measured {
                            let WorkspaceTab { index, id, session, left, right, ref number, ref title } = *tab;
                            let selected = active == Some(id);
                            let rect = row.with_min_x(row.left() + left).with_max_x(row.left() + right);
                            if let (Some(drag), Some(pos)) = (&drag, position) {
                                if drag.id != *id && insert_before.is_none() && pos.x < rect.center().x {
                                    insert_before = Some((id, rect.left()));
                                }
                            }
                            if !ui.is_rect_visible(rect) { continue; }
                            let response = ui.interact(rect, ui.make_persistent_id(("tab", id)), Sense::click_and_drag());
                            let tint = session.info.color.as_deref().and_then(|value| Color32::from_hex(value).ok())
                                .unwrap_or(colors.accent);
                            let close = Rect::from_center_size(Pos2::new(rect.right() - 16.0, rect.center().y), Vec2::splat(20.0));
                            let close_response = ui.interact(close, response.id.with("close"), Sense::click());
                            let activity = session.activity_status();
                            let background_activity = activity.filter(|_| !selected).map(|(_, running)| running);
                            let finish_id = response.id.with("finished-at");
                            let finished_for = ui.data_mut(|data| {
                                if background_activity == Some(false) {
                                    Some((time - *data.get_temp_mut_or_insert_with(finish_id, || time)) as f32)
                                } else {
                                    data.remove::<f64>(finish_id);
                                    None
                                }
                            });
                            let fill = if selected { colors.editor }
                                else if let Some(elapsed) = finished_for {
                                    let flash = if motion { (1.0 - elapsed / 0.76).max(0.0).powi(3) } else { 0.0 };
                                    colors.editor.lerp_to_gamma(tint, 0.12 + flash * 0.2)
                                } else if response.contains_pointer() { colors.hover }
                                else { colors.chrome };
                            ui.painter().rect_filled(rect, 0.0, fill);
                            if selected || finished_for.is_some() || background_activity == Some(true) && !motion {
                                ui.painter().hline(rect.x_range(), rect.top() + 1.0, Stroke::new(2.0, tint));
                            }
                            if motion {
                                paint_tab_activity(ui, rect, tint, time, background_activity, finished_for);
                            }
                            ui.painter().vline(rect.right() - 0.5, rect.y_range(), Stroke::new(1.0, colors.border));
                            let dot = match session.connection {
                                Connection::Connected => tint,
                                Connection::Connecting => colors.warning,
                                Connection::Closed => colors.muted,
                            };
                            let number_pos = Pos2::new(rect.left() + 10.0, rect.center().y - number.size().y / 2.0);
                            ui.painter().galley(number_pos, Arc::clone(number), colors.muted);
                            let dot_center = Pos2::new(number_pos.x + number.size().x + 10.0, rect.center().y);
                            if finished_for.is_some() {
                                ui.painter().circle_filled(dot_center, 6.0, tint.gamma_multiply(0.22));
                            }
                            ui.painter().circle_filled(dot_center, 3.0, dot);
                            let title_clip = rect.with_min_x(dot_center.x + 10.0).with_max_x(close.left() - 2.0);
                            let title_color = if selected || finished_for.is_some() { colors.text } else { colors.muted };
                            ui.painter().with_clip_rect(title_clip).galley(
                                Pos2::new(title_clip.left(), rect.center().y - title.size().y / 2.0),
                                Arc::clone(title), title_color,
                            );
                            if selected || response.contains_pointer() || close_response.hovered() {
                                if close_response.hovered() { ui.painter().rect_filled(close, 4.0, colors.hover); }
                                ui.painter().text(close.center(), egui::Align2::CENTER_CENTER, "×",
                                    egui::FontId::proportional(crate::native_panel_style::text_size(ui, 2.0)), colors.muted);
                            }
                            if close_response.clicked() || response.clicked_by(egui::PointerButton::Middle) {
                                *action = Some(WorkspaceAction::Close(vec![id.clone()]));
                            } else if response.clicked() {
                                *action = Some(WorkspaceAction::Activate(id.clone()));
                            }
                            if response.drag_started_by(egui::PointerButton::Primary) {
                                egui::DragAndDrop::set_payload(ui.ctx(), TabDrag { id: id.clone(), pane: pane.to_owned() });
                                if position.is_some() {
                                    drag = egui::DragAndDrop::payload::<TabDrag>(ui.ctx());
                                }
                            }
                            response.context_menu(|ui| {
                            if crate::native_titlebar::menu_action(ui, if use_zh { "保存会话…" } else { "Save Session…" }, None,
                                session.connection != Connection::Connecting).clicked() {
                                *action = Some(WorkspaceAction::Save(id.clone()));
                                ui.close();
                            }
                            if crate::native_titlebar::menu_action(ui, if use_zh { "复制会话" } else { "Duplicate Session" }, None, true).clicked() {
                                *action = Some(WorkspaceAction::Duplicate(id.clone(), pane.to_owned()));
                                ui.close();
                            }
                            ui.separator();
                            use crate::native_shortcuts::{binding_label, NativeShortcutCommand};
                            let close_shortcut = binding_label(&self.preferences.shortcuts, NativeShortcutCommand::CloseSession);
                            if crate::native_titlebar::menu_action(ui, if use_zh { "关闭" } else { "Close" }, Some(&close_shortcut), true).clicked() {
                                *action = Some(WorkspaceAction::Close(vec![id.clone()]));
                                ui.close();
                            }
                            for (english, chinese, ids) in [
                                ("Close Others", "关闭其他", &[][..]),
                                ("Close to the Left", "关闭左侧标签", &tabs[..index]),
                                ("Close to the Right", "关闭右侧标签", &tabs[index + 1..]),
                                ("Close All", "全部关闭", tabs),
                            ] {
                                let others = english == "Close Others";
                                if crate::native_titlebar::menu_action(ui, if use_zh { chinese } else { english }, None,
                                    if others { tabs.len() > 1 } else { !ids.is_empty() }).clicked() {
                                    *action = Some(WorkspaceAction::Close(if others {
                                        tabs.iter().filter(|other| *other != id).cloned().collect()
                                    } else { ids.to_vec() }));
                                    ui.close();
                                }
                            }
                            ui.separator();
                            self.split_menu(ui, pane, Some(id), use_zh, action);
                            ui.separator();
                            let label = match (session.connection, use_zh) {
                                (Connection::Connected, true) => "断开会话",
                                (Connection::Connected, false) => "Disconnect Session",
                                (_, true) => "重新连接会话",
                                (_, false) => "Reconnect Session",
                            };
                            if crate::native_titlebar::menu_action(ui, label, None,
                                session.connection != Connection::Connecting).clicked() {
                                *action = Some(WorkspaceAction::ToggleConnection(id.clone()));
                                ui.close();
                            }
                        });
                            response.on_hover_ui(|ui| {
                                ui.label(format!("{}. {}", session.tab_number, tab_title(session)));
                                ui.label(format!("{} · {}", session.info.protocol, session.info.address));
                                if let Some((kind, running)) = activity {
                                    let label = activity_label(kind, running, use_zh);
                                    if running {
                                        ui.label(label);
                                    } else {
                                        let hint = if use_zh { "选择以查看" } else { "select to view" };
                                        ui.label(format!("{label} — {hint}"));
                                    }
                                } else if !session.status.is_empty() {
                                    ui.label(&session.status);
                                }
                            });
                    }
                    let end = row.right();
                    let blank = tab_area.with_min_x(end.max(tab_area.left())).intersect(tab_area);
                    if blank.is_positive() && ui.interact(blank, ui.scope_id().with("blank"), Sense::click()).clicked() {
                        *action = Some(WorkspaceAction::Activate(pane.to_owned()));
                    }
                    if let (Some(drag), Some(pos)) = (drag, position) {
                        let marker = insert_before.map_or(end, |(_, x)| x)
                            .clamp(tab_area.left() + 1.0, (tab_area.right() - 1.0).max(tab_area.left() + 1.0));
                        ui.painter().vline(marker, tab_area.y_range(), Stroke::new(2.0, colors.accent));
                        if ui.input(|input| input.pointer.button_released(egui::PointerButton::Primary)) {
                            egui::DragAndDrop::clear_payload(ui.ctx());
                            *action = Some(WorkspaceAction::Move((*drag).clone(), pane.to_owned(),
                                insert_before.map(|(id, _)| id.clone()), None));
                        } else {
                            let clip = ui.clip_rect();
                            let delta = if pos.x < clip.left() + 20.0 && row.left() < clip.left() { 10.0 }
                                else if pos.x > clip.right() - 20.0 && end > clip.right() { -10.0 }
                                else { 0.0 };
                            if delta != 0.0 {
                                ui.scroll_with_delta_animation(Vec2::new(delta, 0.0), egui::style::ScrollAnimation::none());
                                ui.ctx().request_repaint();
                            }
                        }
                    }
                })
        }).inner;
        state.offset = scroll.state.clamped_offset().x;
        let left = state.offset > TAB_EDGE_TOLERANCE;
        let right = state.offset < max_offset - TAB_EDGE_TOLERANCE;
        if left { paint_tab_fade(ui, tab_area, padding, colors.chrome, true); }
        if right { paint_tab_fade(ui, tab_area, padding, colors.chrome, false); }

        let mut restore_focus = false;
        ui.scope_builder(egui::UiBuilder::new().id_salt("tab-actions").max_rect(toolbar), |ui| {
            ui.set_clip_rect(toolbar);
            ui.spacing_mut().button_padding = Vec2::ZERO;
            ui.spacing_mut().interact_size = Vec2::ZERO;
            let button = |index: usize| Rect::from_center_size(
                Pos2::new(toolbar.left() + (index as f32 + 0.5) * action_width, toolbar.center().y),
                Vec2::new(action_width, toolbar.height().min(22.0)),
            );
            let primary_start = if compact_overflow && !menu_only { 1 } else if overflow { 3 } else { 0 };
            if reconnect {
                let reconnect_button = ui.place(button(action_count - 1), egui::Button::new("↻").frame(false))
                    .on_hover_text(if use_zh { "重新连接" } else { "Reconnect" });
                if reconnect_button.clicked() {
                    if let Some(id) = active { *action = Some(WorkspaceAction::ToggleConnection(id.clone())); }
                }
            }
            let new_button = |ui: &mut egui::Ui, index: usize| ui.place(button(index), egui::Button::new("+").frame(false))
                .on_hover_text(if use_zh { "新建会话" } else { "New Session" });
            let split_button = |ui: &mut egui::Ui, index: usize| ui.place(button(index), egui::Button::new("◫").frame(false))
                .on_hover_text(if use_zh { "拆分窗格" } else { "Split pane" });
            if menu_only {
                let menu = ui.place(button(0), egui::Button::new("⋯").frame(false))
                    .on_hover_text(if use_zh { "会话操作" } else { "Session actions" });
                egui::Popup::menu(&menu).align(egui::RectAlign::BOTTOM_END).show(|ui| {
                    if crate::native_titlebar::menu_action(ui, if use_zh { "新建会话" } else { "New Session" }, None, true).clicked() {
                        *action = Some(WorkspaceAction::New(pane.to_owned())); ui.close();
                    }
                    self.split_menu(ui, pane, active.map(String::as_str), use_zh, action);
                    if reconnect && crate::native_titlebar::menu_action(ui, if use_zh { "重新连接" } else { "Reconnect" }, None, true).clicked() {
                        if let Some(id) = active { *action = Some(WorkspaceAction::ToggleConnection(id.clone())); }
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(if use_zh { "向左滚动" } else { "Scroll Left" }).clicked() { state.offset = 0.0; ui.close(); }
                    if ui.button(if use_zh { "向右滚动" } else { "Scroll Right" }).clicked() { state.offset = max_offset; ui.close(); }
                    ui.separator();
                    for tab in &measured {
                        let label = format!("{}. {}", tab.session.tab_number, tab_title(tab.session));
                        if ui.radio(active == Some(tab.id), label).clicked() {
                            state.active_number = None; *action = Some(WorkspaceAction::Activate(tab.id.clone())); ui.close();
                        }
                    }
                });
            } else {
                let new = new_button(ui, primary_start);
                if new.clicked() { *action = Some(WorkspaceAction::New(pane.to_owned())); }
                let split = split_button(ui, primary_start + 1);
                egui::Popup::menu(&split).align(egui::RectAlign::BOTTOM_END)
                    .show(|ui| self.split_menu(ui, pane, active.map(String::as_str), use_zh, action));
                if compact_overflow {
                    let list = ui.place(button(0), egui::Button::new("⌄").frame(false))
                        .on_hover_text(if use_zh { "会话列表与滚动" } else { "Sessions and scrolling" });
                    egui::Popup::menu(&list).align(egui::RectAlign::BOTTOM_END).show(|ui| {
                        if ui.button(if use_zh { "向左滚动" } else { "Scroll Left" }).clicked() { state.offset = 0.0; ui.close(); }
                        if ui.button(if use_zh { "向右滚动" } else { "Scroll Right" }).clicked() { state.offset = max_offset; ui.close(); }
                        ui.separator();
                        for tab in &measured {
                            let label = format!("{}. {}", tab.session.tab_number, tab_title(tab.session));
                            if ui.radio(active == Some(tab.id), label).clicked() {
                                state.active_number = None; *action = Some(WorkspaceAction::Activate(tab.id.clone())); ui.close();
                            }
                        }
                    });
                } else if overflow {
                    for (index, can_scroll, arrow, label) in [
                        (0, left, "‹", if use_zh { "向左滚动" } else { "Scroll Left" }),
                        (1, right, "›", if use_zh { "向右滚动" } else { "Scroll Right" }),
                    ] {
                        let rect = button(index);
                        if ui.input(|input| (input.pointer.button_pressed(egui::PointerButton::Primary)
                            || input.pointer.button_released(egui::PointerButton::Primary))
                            && input.pointer.interact_pos().is_some_and(|pos| rect.contains(pos))) { restore_focus = true; }
                        let response = ui.add_enabled_ui(can_scroll, |ui| ui.place(rect,
                            egui::Button::new(arrow).frame(false).sense(Sense::CLICK))).inner.on_hover_text(label).on_disabled_hover_text(label);
                        if response.clicked() {
                            let target = if index == 0 { measured.iter().rfind(|tab| tab.left < state.offset - TAB_EDGE_TOLERANCE).map(|tab| tab.left - padding) }
                                else { let edge = state.offset + viewport_width; measured.iter().find(|tab| tab.right > edge + TAB_EDGE_TOLERANCE).map(|tab| tab.right + padding - viewport_width) };
                            if let Some(target) = target { state.offset = target.clamp(0.0, max_offset); ui.ctx().request_repaint(); }
                        }
                    }
                    let list = ui.place(button(2), egui::Button::new("⌄").frame(false))
                        .on_hover_text(if use_zh { "所有会话" } else { "All sessions" });
                    egui::Popup::menu(&list).align(egui::RectAlign::BOTTOM_END).show(|ui| {
                        let screen = ui.ctx().content_rect();
                        ui.set_width((screen.width() - 24.0).clamp(1.0, 320.0));
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                        egui::ScrollArea::vertical().max_height(screen.height() * 0.6).auto_shrink([false, true]).show(ui, |ui| {
                            for tab in &measured {
                                let label = format!("{}. {}", tab.session.tab_number, tab_title(tab.session));
                                if ui.radio(active == Some(tab.id), label.as_str()).on_hover_text(label).clicked() {
                                    state.active_number = None; *action = Some(WorkspaceAction::Activate(tab.id.clone())); ui.close();
                                }
                            }
                        });
                    });
                }
            }
        });
        ui.data_mut(|data| data.insert_temp(state_id, state));
        restore_focus
    }

    fn show_empty_pane(&self, ui: &mut egui::Ui, pane: &str, colors: &Palette, use_zh: bool,
                       action: &mut Option<WorkspaceAction>) {
        let height = ui.available_height();
        let spacious = height >= 120.0 && ui.available_width() >= 250.0;
        let branding = height >= 210.0 && ui.available_width() >= 340.0;
        ui.add_space(((height - if branding { 196.0 } else { 48.0 }) * 0.5).max(0.0));
        ui.vertical_centered(|ui| {
            if branding {
                if let Some(icon) = &self.app_icon { ui.image((icon.id(), Vec2::splat(64.0))); }
                ui.add_space(14.0);
                ui.label(egui::RichText::new("EdgeTerm").size(crate::native_panel_style::text_size(ui, 9.0)).color(colors.muted));
                ui.add_space(14.0);
            }
            let label = if use_zh { "新建会话" } else { "New Session" };
            if ui.add(egui::Button::new(egui::RichText::new(label).color(Color32::WHITE))
                .fill(colors.accent).min_size(Vec2::new(110.0, 30.0))).clicked() {
                *action = Some(WorkspaceAction::New(pane.to_owned()));
            }
            if spacious {
                ui.add_space(12.0);
                let shortcut = crate::native_shortcuts::binding_label(
                    &self.preferences.shortcuts, crate::native_shortcuts::NativeShortcutCommand::NewSession,
                );
                let body = egui::FontId::proportional(crate::native_panel_style::text_size(ui, -1.0));
                let hint = |text| egui::RichText::new(text).font(body.clone()).color(colors.muted);
                if shortcut.is_empty() {
                    ui.label(hint(if use_zh { "也可从会话面板选择会话。" } else { "Or pick a session from the Session panel." }));
                } else {
                    let lead = if use_zh { "按下" } else { "Press" };
                    let tail = if use_zh { "以新建会话，也可从会话面板选择。" } else { "for a new session, or pick one from the Session panel." };
                    let text_width = ui.fonts_mut(|fonts| [lead, tail].iter().map(|text| {
                        fonts.layout_no_wrap((*text).to_owned(), body.clone(), colors.muted).size().x
                    }).sum::<f32>());
                    let key = ui.painter().layout_no_wrap(shortcut.clone(), egui::FontId::monospace(
                        crate::native_panel_style::text_size(ui, -2.0)), colors.muted);
                    let chip = key.size() + Vec2::new(10.0, 3.0);
                    let gap = 4.0;
                    let total = text_width + 2.0 * gap + chip.x;
                    if total > ui.available_width() {
                        ui.label(hint(&format!("{lead} {shortcut} {tail}")));
                    } else {
                        ui.allocate_ui_with_layout(Vec2::new(total, 20.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            ui.label(hint(lead));
                            let (rect, _) = ui.allocate_exact_size(chip, egui::Sense::hover());
                            ui.painter().rect_filled(rect, 3.0, colors.hover);
                            ui.painter().rect_stroke(rect, 3.0, Stroke::new(1.0, colors.strong_border), egui::StrokeKind::Inside);
                            ui.painter().galley(rect.center() - key.size() / 2.0, key, colors.muted);
                            ui.label(hint(tail));
                        });
                    }
                }
            }
        });
    }

    fn apply_workspace_action(&mut self, action: WorkspaceAction) {
        match action {
            WorkspaceAction::Activate(id) => {
                if self.terminals.contains_key(&id) { self.activate_session(&id); }
                else { self.activate_pane(&id); }
            }
            WorkspaceAction::New(pane) => {
                self.activate_pane(&pane);
                self.start_new_session();
            }
            WorkspaceAction::Close(ids) => self.request_close_sessions(ids),
            WorkspaceAction::Duplicate(id, pane) => {
                if let Some(session) = self.terminals.get(&id) {
                    self.open_profile_by_data(session.profile.clone(), pane);
                }
            }
            WorkspaceAction::Save(id) => {
                if let Some(session) = self.terminals.get(&id) {
                    self.save_session_profile = Some(session.profile.clone());
                }
            }
            WorkspaceAction::ToggleConnection(id) => self.toggle_connection(&id),
            WorkspaceAction::RevealCwd(id) => {
                self.activate_session(&id);
                self.reveal_active_cwd();
            }
            WorkspaceAction::Split { pane, session, side } => {
                if let Some(id) = session { self.activate_session(&id); }
                else { self.activate_pane(&pane); }
                self.split_active_pane(side);
            }
            WorkspaceAction::Move(drag, pane, before, side) => self.move_workspace_tab(drag, pane, before, side),
        }
    }

    fn move_workspace_tab(&mut self, drag: TabDrag, mut pane: String, before: Option<String>, side: Option<Side>) {
        if let Some(side) = side {
            let new_pane = uuid::Uuid::new_v4().to_string();
            self.layout = self.layout.split_pane(&pane, side, new_pane.clone());
            pane = new_pane;
        }
        if let Some(source) = self.pane_tabs.get_mut(&drag.pane) {
            source.retain(|id| id != &drag.id);
            if drag.pane != pane {
                if source.is_empty() {
                    self.pane_tabs.remove(&drag.pane);
                    self.pane_active.remove(&drag.pane);
                    if let Some(layout) = self.layout.remove_pane(&drag.pane) { self.layout = layout; }
                } else if self.pane_active.get(&drag.pane) == Some(&drag.id) {
                    self.pane_active.insert(drag.pane.clone(), source.last().unwrap().clone());
                }
            }
        }
        let tabs = self.pane_tabs.entry(pane.clone()).or_default();
        let index = before.as_ref().and_then(|before| tabs.iter().position(|id| id == before)).unwrap_or(tabs.len());
        tabs.insert(index, drag.id.clone());
        self.terminal_order = self.layout.pane_ids().iter().filter_map(|pane| self.pane_tabs.get(pane))
            .flatten().cloned().collect();
        self.activate_session(&drag.id);
        self.save_layout();
    }

    fn split_menu(&self, ui: &mut egui::Ui, pane: &str, session: Option<&str>, use_zh: bool,
        action: &mut Option<WorkspaceAction>) {
        use crate::native_shortcuts::{binding_label, NativeShortcutCommand};
        ui.set_min_width(208.0);
        ui.set_max_width(208.0);
        for (side, command, english, chinese) in [
            (Side::Right, NativeShortcutCommand::SplitRight, "Split Right", "向右拆分"),
            (Side::Down, NativeShortcutCommand::SplitDown, "Split Down", "向下拆分"),
        ] {
            let shortcut = binding_label(&self.preferences.shortcuts, command);
            let label = if use_zh { chinese } else { english };
            if crate::native_titlebar::menu_action(ui, label, Some(&shortcut), true).clicked() {
                *action = Some(WorkspaceAction::Split { pane: pane.to_owned(), session: session.map(str::to_owned), side });
            }
        }
    }
}

fn tab_title(session: &NativeTerminal) -> Cow<'_, str> {
    if session.tab_ordinal == 0 {
        Cow::Borrowed(&session.info.name)
    } else {
        Cow::Owned(format!("{} ({})", session.info.name, session.tab_ordinal))
    }
}

fn activity_label(kind: ActivityKind, running: bool, use_zh: bool) -> &'static str {
    match (kind, running, use_zh) {
        (ActivityKind::Command, true, false) => "command running",
        (ActivityKind::Command, false, false) => "command finished",
        (ActivityKind::Ai, true, false) => "AI running",
        (ActivityKind::Ai, false, false) => "AI finished",
        (ActivityKind::Command, true, true) => "命令正在运行",
        (ActivityKind::Command, false, true) => "命令已完成",
        (ActivityKind::Ai, true, true) => "AI 正在运行",
        (ActivityKind::Ai, false, true) => "AI 已完成",
    }
}

fn paint_tab_fade(ui: &egui::Ui, area: Rect, width: f32, color: Color32, left: bool) {
    let (rect, start, end) = if left {
        (area.with_max_x(area.left() + width), color, Color32::TRANSPARENT)
    } else {
        (area.with_min_x(area.right() - width), Color32::TRANSPARENT, color)
    };
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), start);
    mesh.colored_vertex(rect.right_top(), end);
    mesh.colored_vertex(rect.right_bottom(), end);
    mesh.colored_vertex(rect.left_bottom(), start);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(mesh);
}

fn paint_tab_activity(ui: &egui::Ui, rect: Rect, tint: Color32, time: f64,
    activity: Option<bool>, finished_for: Option<f32>) {
    let running = activity == Some(true);
    let completing = finished_for.filter(|&elapsed| elapsed < 0.82);
    if !running && completing.is_none() { return; }

    let painter = ui.painter().with_clip_rect(rect);
    if running {
        let phase = (time * std::f64::consts::PI / 1.7).sin() as f32;
        let center = rect.center().x + rect.width() * 0.35 * phase;
        let width = rect.width() * 0.4;
        painter.hline(center - width / 2.0..=center + width / 2.0, rect.top() + 1.0,
            Stroke::new(2.0, tint.gamma_multiply(0.9)));
    }
    for (index, (x, duration, delay)) in [
        (0.18, 1.42, 0.0), (0.32, 1.55, 0.92), (0.46, 1.18, 0.34),
        (0.61, 1.72, 1.14), (0.75, 1.38, 0.58), (0.87, 1.9, 1.42),
    ].into_iter().enumerate() {
        let progress = if let Some(elapsed) = completing {
            (elapsed - (index % 3) as f32 * 0.07) / 0.68
        } else {
            ((time + delay) / duration).fract() as f32
        };
        if !(0.0..1.0).contains(&progress) { continue; }
        let opacity = (progress / 0.16).min(1.0) * (1.0 - progress);
        let y = rect.top() - 3.0 + (rect.height() + 6.0) * progress;
        let radius = if running { 1.7 - progress } else { 1.0 + progress };
        painter.circle_filled(Pos2::new(rect.left() + rect.width() * x, y), radius, tint.gamma_multiply(opacity));
    }
    ui.ctx().request_repaint_after(Duration::from_millis(33));
}

fn drop_zone(rect: Rect, position: Pos2) -> (Option<Side>, Rect) {
    let x = (position.x - rect.left()) / rect.width().max(1.0);
    let y = (position.y - rect.top()) / rect.height().max(1.0);
    if x < 0.22 && x < y.min(1.0 - y) {
        (Some(Side::Left), rect.with_max_x(rect.center().x))
    } else if x > 0.78 && 1.0 - x < y.min(1.0 - y) {
        (Some(Side::Right), rect.with_min_x(rect.center().x))
    } else if y < 0.22 {
        (Some(Side::Up), rect.with_max_y(rect.center().y))
    } else if y > 0.78 {
        (Some(Side::Down), rect.with_min_y(rect.center().y))
    } else {
        (None, rect)
    }
}

#[cfg(test)]
mod tests {
    use super::tab_strip_overflows;

    #[test]
    fn reconnect_space_triggers_overflow_detection() {
        assert!(!tab_strip_overflows(148.0, 200.0, false));
        assert!(tab_strip_overflows(148.0, 200.0, true));
    }
}
