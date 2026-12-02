use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};

use super::{Connection, NativeApp, Side};
use crate::native_layout::SplitDirection;
use crate::native_theme::Palette;

const TAB_STRIP_HEIGHT: f32 = 30.0;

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
                        self.show_tab_strip(pane_ui, strip, pane, colors, use_zh, &mut action);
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
                                                self.notice = Some(format!("Could not resize terminal: {error}"));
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
                                        let prompt = Rect::from_min_size(body.right_top() + Vec2::new(-132.0, 5.0), Vec2::new(126.0, 25.0));
                                        let reconnect = body_ui.place(prompt, egui::Button::new(if use_zh { "重新连接" } else { "Reconnect" }));
                                        if reconnect.clicked() { action = Some(WorkspaceAction::ToggleConnection(id)); }
                                    }
                                }
                            } else {
                                self.show_empty_pane(body_ui, pane, colors, &mut action);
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
                      action: &mut Option<WorkspaceAction>) {
        let tabs = self.pane_tabs.get(pane).map_or(&[][..], Vec::as_slice);
        let active = self.pane_active.get(pane);
        ui.painter().rect_filled(area, 0.0, colors.chrome);
        ui.painter().hline(area.x_range(), area.bottom(), Stroke::new(1.0, colors.border));
        let toolbar_width = area.width().min(84.0);
        let toolbar = area.with_min_x(area.right() - toolbar_width);
        let tab_area = area.with_max_x(toolbar.left());
        ui.scope_builder(egui::UiBuilder::new().id_salt("tabs").max_rect(tab_area), |ui| {
            ui.set_clip_rect(tab_area);
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            egui::ScrollArea::horizontal().scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .scroll_source(egui::scroll_area::ScrollSource::MOUSE_WHEEL)
                .auto_shrink([false, false]).show(ui, |ui| {
                    let position = ui.input(|input| input.pointer.interact_pos()).filter(|pos| tab_area.contains(*pos));
                    let mut drag = position.and_then(|_| egui::DragAndDrop::payload::<TabDrag>(ui.ctx()));
                    let mut insert_before = None;
                    let mut start = tab_area.left();
                    let mut end = tab_area.left();
                    ui.horizontal(|ui| {
                        for (index, id) in tabs.iter().enumerate() {
                            let Some(session) = self.terminals.get(id) else { continue; };
                            let selected = active == Some(id);
                            let tint = session.info.color.as_deref().and_then(|value| Color32::from_hex(value).ok())
                                .unwrap_or(colors.accent);
                            let font = egui::FontId::proportional(ui.style().override_font_id.as_ref().map_or(12.0, |font| font.size));
                            let title = ui.painter().layout_no_wrap(session.info.name.clone(), font.clone(), colors.text);
                            let width = (title.size().x + 50.0).clamp(74.0, 220.0);
                            let (rect, response) = ui.allocate_exact_size(Vec2::new(width, TAB_STRIP_HEIGHT), Sense::click_and_drag());
                            let close = Rect::from_center_size(Pos2::new(rect.right() - 16.0, rect.center().y), Vec2::splat(20.0));
                            let close_response = ui.interact(close, response.id.with("close"), Sense::click());
                            let fill = if selected { colors.editor } else if response.contains_pointer() { colors.hover } else { colors.chrome };
                            ui.painter().rect_filled(rect, 0.0, fill);
                            if selected {
                                ui.painter().hline(rect.x_range(), rect.top() + 1.0, Stroke::new(2.0, tint));
                            }
                            ui.painter().vline(rect.right() - 0.5, rect.y_range(), Stroke::new(1.0, colors.border));
                            let dot = match session.connection {
                                Connection::Connected => tint,
                                Connection::Connecting => colors.warning,
                                Connection::Closed => colors.muted,
                            };
                            ui.painter().circle_filled(Pos2::new(rect.left() + 12.0, rect.center().y), 3.0, dot);
                            let title_clip = rect.with_min_x(rect.left() + 22.0).with_max_x(close.left() - 2.0);
                            let title_color = if selected { colors.text } else { colors.muted };
                            ui.painter().with_clip_rect(title_clip).text(
                                Pos2::new(title_clip.left(), rect.center().y), egui::Align2::LEFT_CENTER,
                                &session.info.name, font, title_color,
                            );
                            if selected || response.contains_pointer() || close_response.hovered() {
                                if close_response.hovered() { ui.painter().rect_filled(close, 4.0, colors.hover); }
                                ui.painter().text(close.center(), egui::Align2::CENTER_CENTER, "×",
                                    egui::FontId::proportional(15.0), colors.muted);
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
                            if index == 0 { start = rect.left(); }
                            end = rect.right();
                            if let (Some(drag), Some(pos)) = (&drag, position) {
                                if drag.id != *id && insert_before.is_none() && pos.x < rect.center().x {
                                    insert_before = Some((id, rect.left()));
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
                            response.on_hover_text(&session.info.name);
                        }
                    });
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
                            let delta = if pos.x < clip.left() + 20.0 && start < clip.left() { 10.0 }
                                else if pos.x > clip.right() - 20.0 && end > clip.right() { -10.0 }
                                else { 0.0 };
                            if delta != 0.0 {
                                ui.scroll_with_delta_animation(Vec2::new(delta, 0.0), egui::style::ScrollAnimation::none());
                                ui.ctx().request_repaint();
                            }
                        }
                    }
                });
        });
        ui.scope_builder(egui::UiBuilder::new().id_salt("tab-actions").max_rect(toolbar.shrink2(Vec2::new(3.0, 3.0)))
            .layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
                ui.set_clip_rect(toolbar);
                ui.spacing_mut().interact_size.y = 22.0;
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.spacing_mut().button_padding = Vec2::new(4.0, 1.0);
                ui.menu_button("⌄", |ui| {
                    ui.set_min_width(208.0);
                    for id in tabs {
                        if let Some(session) = self.terminals.get(id) {
                            if crate::native_titlebar::menu_radio(ui, active == Some(id), &session.info.name).clicked() {
                                *action = Some(WorkspaceAction::Activate(id.clone()));
                            }
                        }
                    }
                }).response.on_hover_text(if use_zh { "全部会话" } else { "All sessions" });
                ui.menu_button("◫", |ui| self.split_menu(ui, pane, active.map(String::as_str), use_zh, action)).response
                    .on_hover_text(if use_zh { "拆分窗格" } else { "Split pane" });
                if ui.add(egui::Button::new("+").frame(false)).on_hover_text(if use_zh { "新建会话" } else { "New Session" }).clicked() {
                    *action = Some(WorkspaceAction::New(pane.to_owned()));
                }
            });
    }

    fn show_empty_pane(&self, ui: &mut egui::Ui, pane: &str, colors: &Palette,
                       action: &mut Option<WorkspaceAction>) {
        ui.add_space(((ui.available_height() - 196.0) * 0.5).max(0.0));
        ui.vertical_centered(|ui| {
            if let Some(icon) = &self.app_icon {
                ui.image((icon.id(), Vec2::splat(64.0)));
            }
            ui.add_space(14.0);
            ui.label(egui::RichText::new("EdgeTerm").size(22.0).color(colors.muted));
            ui.add_space(14.0);
            let shortcut = crate::native_shortcuts::binding_label(
                &self.preferences.shortcuts, crate::native_shortcuts::NativeShortcutCommand::NewSession,
            );
            let body = egui::FontId::proportional(12.0);
            let hint = |text| egui::RichText::new(text).font(body.clone()).color(colors.muted);
            if shortcut.is_empty() {
                ui.label(hint("Open a new session, or pick one from the Session panel."));
            } else {
                let lead = "Press";
                let tail = "for a new session, or pick one from the Session panel.";
                let text_width = ui.fonts_mut(|fonts| [lead, tail].iter().map(|text| {
                    fonts.layout_no_wrap((*text).to_owned(), body.clone(), colors.muted).size().x
                }).sum::<f32>());
                let key = ui.painter().layout_no_wrap(shortcut.clone(), egui::FontId::monospace(11.0), colors.muted);
                let chip = key.size() + Vec2::new(10.0, 3.0);
                let gap = 4.0;
                let total = text_width + 2.0 * gap + chip.x;
                if total > ui.available_width() {
                    ui.label(egui::RichText::new(format!("{lead} {shortcut} {tail}")).font(body.clone()).color(colors.muted));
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
            ui.add_space(14.0);
            if ui.add(egui::Button::new(egui::RichText::new("New Session")
                .color(Color32::WHITE)).fill(colors.accent).min_size(Vec2::new(110.0, 30.0))).clicked()
            {
                *action = Some(WorkspaceAction::New(pane.to_owned()));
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
