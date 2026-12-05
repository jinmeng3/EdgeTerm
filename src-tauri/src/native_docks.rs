use eframe::egui::{self, Pos2, Rect, Sense, Stroke};

use super::NativeApp;
use crate::native_preferences::PanelDocks;
use crate::native_theme::Palette;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Dock {
    Left,
    Right,
    Bottom,
}

impl Dock {
    const ALL: [Self; 3] = [Self::Left, Self::Right, Self::Bottom];

    fn panels(self, layout: &PanelDocks) -> &[String] {
        match self {
            Self::Left => &layout.left,
            Self::Right => &layout.right,
            Self::Bottom => &layout.bottom,
        }
    }

    fn panels_mut(self, layout: &mut PanelDocks) -> &mut Vec<String> {
        match self {
            Self::Left => &mut layout.left,
            Self::Right => &mut layout.right,
            Self::Bottom => &mut layout.bottom,
        }
    }

    fn coordinate(self, point: Pos2) -> f32 {
        if self == Self::Bottom { point.x } else { point.y }
    }

    fn size(self, layout: &mut PanelDocks) -> &mut f32 {
        match self {
            Self::Left => &mut layout.left_width,
            Self::Right => &mut layout.right_width,
            Self::Bottom => &mut layout.bottom_height,
        }
    }

    fn label(self, use_zh: bool) -> &'static str {
        match (self, use_zh) {
            (Self::Left, false) => "Dock to Left",
            (Self::Right, false) => "Dock to Right",
            (Self::Bottom, false) => "Dock to Bottom",
            (Self::Left, true) => "停靠在左侧",
            (Self::Right, true) => "停靠在右侧",
            (Self::Bottom, true) => "停靠在底部",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Tool {
    Sessions,
    Filer,
    Sender,
}

impl Tool {
    const ALL: [Self; 3] = [Self::Sessions, Self::Filer, Self::Sender];

    fn name(self) -> &'static str {
        match self {
            Self::Sessions => "sessions",
            Self::Filer => "filer",
            Self::Sender => "sender",
        }
    }

    fn visible(self, app: &mut NativeApp) -> &mut bool {
        match self {
            Self::Sessions => &mut app.preferences.panels.sessions,
            Self::Filer => &mut app.preferences.panels.filer,
            Self::Sender => &mut app.preferences.panels.sender,
        }
    }

    fn default_dock(self) -> Dock {
        match self {
            Self::Sessions => Dock::Left,
            Self::Filer => Dock::Right,
            Self::Sender => Dock::Bottom,
        }
    }
}

#[derive(Default)]
pub(super) struct DockInteraction {
    drag: Option<Tool>,
}

fn weight(layout: &PanelDocks, tool: Tool) -> f32 {
    layout.weights[tool as usize].clamp(0.01, 100.0)
}

struct DockArea {
    dock: Dock,
    rect: Rect,
    slots: Vec<(Tool, Rect)>,
}

impl NativeApp {
    pub(super) fn show_docks(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame, colors: &Palette, use_zh: bool) -> Option<Rect> {
        let ctx = ui.ctx().clone();
        let body = ui.available_rect_before_wrap();
        let groups = self.state.store.list_groups();
        let sessions: Vec<_> = self.terminals.values().map(|terminal| terminal.info.clone()).collect();
        let active_info = self.active.as_ref().and_then(|id| self.terminals.get(id)).map(|terminal| &terminal.info).cloned();
        let show_filer = !active_info.as_ref().is_some_and(|session| {
            matches!(session.kind, crate::model::SessionKind::Ftp | crate::model::SessionKind::Sftp)
        });
        let mut areas = Vec::with_capacity(3);
        let mut profile_action = None;
        let mut filer_action = None;
        let mut filer_rect = None;
        let mut sender_actions = Vec::new();
        let mut changed = false;
        let mut move_panel = None;
        let mut hide_panel = None;
        let mut seen = [false; 3];
        let mut docks = [Vec::new(), Vec::new(), Vec::new()];
        for dock in Dock::ALL {
            for name in dock.panels(&self.preferences.panel_docks) {
                if let Some(tool) = Tool::ALL.into_iter().find(|tool| tool.name() == name) {
                    if !std::mem::replace(&mut seen[tool as usize], true) {
                        docks[dock as usize].push(tool);
                    }
                }
            }
        }
        for tool in Tool::ALL {
            if !seen[tool as usize] {
                docks[tool.default_dock() as usize].push(tool);
            }
        }
        for dock in [Dock::Bottom, Dock::Left, Dock::Right] {
            let tools = &mut docks[dock as usize];
            tools.retain(|tool| *tool.visible(self) && (*tool != Tool::Filer || show_filer));
        }
        let compact_sender = docks[Dock::Bottom as usize].as_slice() == [Tool::Sender]
            && !self.sender_panel.is_expanded();
        let mut sizes = [0.0; 3];
        for dock in Dock::ALL {
            if docks[dock as usize].is_empty() { continue; }
            let bounds = if dock == Dock::Bottom { 80.0..=600.0 } else { 150.0..=720.0 };
            sizes[dock as usize] = if dock == Dock::Bottom && compact_sender {
                crate::native_panel_style::HEADER_HEIGHT
            } else {
                dock.size(&mut self.preferences.panel_docks).clamp(*bounds.start(), *bounds.end())
            };
        }
        const MIN_WORKSPACE_WIDTH: f32 = 240.0;
        const MIN_WORKSPACE_HEIGHT: f32 = 160.0;
        let side_total = sizes[Dock::Left as usize] + sizes[Dock::Right as usize];
        let side_capacity = (body.width() - MIN_WORKSPACE_WIDTH).max(0.0);
        if side_total > side_capacity && side_total > 0.0 {
            let scale = side_capacity / side_total;
            sizes[Dock::Left as usize] *= scale;
            sizes[Dock::Right as usize] *= scale;
        }
        sizes[Dock::Bottom as usize] = sizes[Dock::Bottom as usize]
            .min((body.height() - MIN_WORKSPACE_HEIGHT).max(0.0));
        for dock in [Dock::Bottom, Dock::Left, Dock::Right] {
            let tools = &mut docks[dock as usize];
            if tools.is_empty() { continue; }
            let compact = dock == Dock::Bottom && compact_sender;
            let can_compact = dock == Dock::Bottom && tools.as_slice() == [Tool::Sender];
            let size = sizes[dock as usize];
            let bounds = if dock == Dock::Bottom { 80.0..=600.0 } else { 150.0..=720.0 };

            let panel = match dock {
                Dock::Left => egui::Panel::left("tool-dock-left"),
                Dock::Right => egui::Panel::right("tool-dock-right"),
                Dock::Bottom => egui::Panel::bottom("tool-dock-bottom"),
            };
            let resized = panel.exact_size(size).resizable(false).show_separator_line(false)
                .frame(egui::Frame::NONE.fill(colors.panel)).show(ui, |ui| {
                let rect = ui.available_rect_before_wrap();
                ui.set_min_size(rect.size());
                let start = dock.coordinate(rect.min);
                let extent = dock.coordinate(rect.max) - start;
                let total: f32 = tools.iter().map(|&tool| weight(&self.preferences.panel_docks, tool)).sum();
                let mut at = start;
                let mut slots = Vec::with_capacity(tools.len());
                for (index, &tool) in tools.iter().enumerate() {
                    let end = if index + 1 == tools.len() { dock.coordinate(rect.max) }
                        else { at + extent * weight(&self.preferences.panel_docks, tool) / total };
                    let slot = dock_slice(dock, rect, at, end);
                    slots.push((tool, slot));
                    ui.scope_builder(egui::UiBuilder::new().id_salt(tool.name()).max_rect(slot), |ui| {
                        ui.set_clip_rect(slot);
                        let header = Rect::from_min_max(slot.min,
                            egui::pos2(slot.right(), (slot.top() + 36.0).min(slot.bottom())));
                        let grip = ui.interact(header, ui.scope_id().with("dock-header"), Sense::click_and_drag());
                        if grip.drag_started() { self.dock_interaction.drag = Some(tool); }
                        grip.context_menu(|ui| {
                            ui.set_min_width(240.0);
                            for destination in Dock::ALL {
                                if crate::native_titlebar::menu_radio(ui, dock == destination, destination.label(use_zh))
                                    .on_hover_text(destination.label(use_zh)).clicked() {
                                    if dock != destination { move_panel = Some((tool, destination, None)); }
                                }
                            }
                            ui.separator();
                            if crate::native_titlebar::menu_action(ui, if use_zh { "隐藏面板" } else { "Hide panel" }, None, true).clicked() {
                                hide_panel = Some(tool);
                            }
                        });
                        match tool {
                            Tool::Sessions => profile_action = self.profile_panel.show(ui, &self.profiles, &groups,
                                &self.state.store.list_sender_commands(), &self.serial_ports),
                            Tool::Filer => {
                                filer_rect = Some(slot);
                                let source = self.filer_target.as_ref().and_then(|id| self.terminals.get(id))
                                    .map_or("Local", |terminal| terminal.info.protocol.as_str());
                                self.filer_panel.set_source_label(source);
                                let offline_reason = match self.filer_connection {
                                    Some(super::Connection::Connecting) => Some(if use_zh { "正在连接…" } else { "Connecting…" }),
                                    Some(super::Connection::Closed) => Some(if use_zh { "会话已断开，重新连接后可浏览和上传文件" }
                                        else { "Session disconnected. Reconnect to browse and upload files." }),
                                    _ => None,
                                };
                                let source = self.filer_target.as_deref().unwrap_or_default();
                                let feedback = self.filer_jobs.feedback(source, use_zh);
                                filer_action = self.filer_panel.show(ui, &self.filer_path, self.filer_listing.as_ref(),
                                    self.filer_loading || self.filer_jobs.working(source), offline_reason.is_some(),
                                    offline_reason.or(feedback.as_deref()), self.filer_jobs.transfer(source),
                                    self.filer_target.as_ref().and_then(|id| self.filer_directory_sizes.get(id)),
                                    self.filer_target.as_ref().is_some_and(|id| self.filer_size_pending.contains_key(id)),
                                    &self.filer_open_with);
                                if self.filer_accepts_drop() && ui.input(|input| !input.raw.hovered_files.is_empty()
                                    && input.pointer.hover_pos().is_some_and(|pos| slot.contains(pos)))
                                {
                                    ui.painter().rect_filled(slot, 0.0, colors.accent.gamma_multiply(0.2));
                                    ui.painter().text(slot.center(), egui::Align2::CENTER_CENTER,
                                        if use_zh { "将文件或文件夹拖到此处" } else { "Drop files or folders here" },
                                        egui::FontId::proportional(crate::native_panel_style::text_size(ui, 3.0)), colors.text);
                                }
                            }
                            Tool::Sender => {
                                let history = if compact { Vec::new() } else { self.state.store.list_command_history() };
                                sender_actions = self.sender_panel.show(ui, &self.state.store.list_sender_commands(),
                                    &history, &groups, &self.profiles, active_info.as_ref(), &sessions,
                                    can_compact, !self.sender_runs.is_empty());
                            }
                        }
                    });
                    at = end;
                }
                for window in slots.windows(2) {
                    let [(first, first_rect), (second, second_rect)] = window else { unreachable!() };
                    let edge = dock.coordinate(second_rect.min);
                    let splitter = dock_slice(dock, rect, edge - 3.0, edge + 3.0);
                    let response = ui.interact(splitter, ui.scope_id().with(("slot-split", first.name(), second.name())), Sense::drag())
                        .on_hover_cursor(if dock == Dock::Bottom { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::ResizeVertical });
                    let color = if response.hovered() || response.dragged() { colors.accent } else { colors.border };
                    ui.painter().rect_filled(dock_slice(dock, rect, edge - 0.5, edge + 0.5), 0.0, color);
                    if response.dragged() && extent > 0.0 {
                        let delta = response.drag_delta();
                        let delta = if dock == Dock::Bottom { delta.x } else { delta.y };
                        let first_size = edge - dock.coordinate(first_rect.min);
                        let second_size = dock.coordinate(second_rect.max) - edge;
                        let min = 72.0_f32.min((first_size + second_size) / 2.0);
                        let delta = delta.clamp(min - first_size, second_size - min) * total / extent;
                        let layout = &mut self.preferences.panel_docks;
                        layout.weights[*first as usize] = weight(layout, *first) + delta;
                        layout.weights[*second as usize] = weight(layout, *second) - delta;
                    }
                    changed |= response.drag_stopped();
                }
                let (edge, splitter, cursor) = match dock {
                    Dock::Left => (rect.right(), rect.with_min_x(rect.right() - 5.0), egui::CursorIcon::ResizeHorizontal),
                    Dock::Right => (rect.left(), rect.with_max_x(rect.left() + 5.0), egui::CursorIcon::ResizeHorizontal),
                    Dock::Bottom => (rect.top(), rect.with_max_y(rect.top() + 5.0), egui::CursorIcon::ResizeVertical),
                };
                let grip = ui.interact(splitter, ui.scope_id().with("dock-resize"), Sense::drag()).on_hover_cursor(cursor);
                let stroke = Stroke::new(1.0, if grip.hovered() || grip.dragged() { colors.accent } else { colors.border });
                let movement = grip.drag_delta();
                let delta = match dock {
                    Dock::Left => { ui.painter().vline(edge, rect.y_range(), stroke); movement.x }
                    Dock::Right => { ui.painter().vline(edge, rect.y_range(), stroke); -movement.x }
                    Dock::Bottom => { ui.painter().hline(rect.x_range(), edge, stroke); -movement.y }
                };
                areas.push(DockArea { dock, rect, slots });
                (delta, grip.drag_stopped())
            }).inner;
            let (delta, finished) = resized;
            if delta != 0.0 && (!compact || delta > 0.0) {
                let size = dock.size(&mut self.preferences.panel_docks);
                let minimum = if compact { 120.0 } else { *bounds.start() };
                *size = (*size + delta).clamp(minimum, *bounds.end());
                if compact { self.sender_panel.set_expanded(true); }
            }
            changed |= finished;
        }
        if let Some(tool) = self.dock_interaction.drag {
            let (position, released, cancel) = ctx.input(|input| (input.pointer.interact_pos(), input.pointer.any_released(),
                input.key_pressed(egui::Key::Escape) || !input.focused));
            if !cancel {
                if let Some((dock, before, area, line)) = position.and_then(|pos| dock_target(body, ui.available_rect_before_wrap(), &areas, tool, pos)) {
                    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("dock-drop-preview")));
                    painter.rect_filled(area, 0.0, colors.accent.gamma_multiply(0.17));
                    if let Some(line) = line { painter.rect_filled(line, 0.0, colors.accent); }
                    if released { move_panel = Some((tool, dock, before)); }
                }
            }
            if cancel || released { self.dock_interaction.drag = None; }
        }
        if let Some((tool, dock, before)) = move_panel {
            let layout = &mut self.preferences.panel_docks;
            for source in Dock::ALL { source.panels_mut(layout).retain(|panel| panel != tool.name()); }
            let panels = dock.panels_mut(layout);
            let index = before.and_then(|before| panels.iter().position(|panel| panel == before.name())).unwrap_or(panels.len());
            panels.insert(index, tool.name().to_owned());
            changed = true;
        }
        if let Some(tool) = hide_panel {
            *tool.visible(self) = false;
            changed = true;
        }
        if changed {
            if let Err(error) = self.preferences.save() { self.notice = Some(crate::native_app::NativeNotice::failure(format!("Could not save panel layout: {error}"))); }
        }
        if let Some(action) = filer_action { self.apply_filer_action(action, frame, &ctx); }
        if let Some(action) = profile_action { self.apply_action(action); }
        sender_actions.extend(self.sender_panel.poll_schedule(&ctx, &sessions));
        for action in sender_actions { self.apply_sender_action(action); }
        filer_rect
    }
}

fn dock_slice(dock: Dock, mut rect: Rect, start: f32, end: f32) -> Rect {
    if dock == Dock::Bottom { rect.min.x = start; rect.max.x = end; }
    else { rect.min.y = start; rect.max.y = end; }
    rect
}

fn dock_target(body: Rect, workspace: Rect, areas: &[DockArea], dragged: Tool, pos: Pos2)
    -> Option<(Dock, Option<Tool>, Rect, Option<Rect>)> {
    if !body.contains(pos) { return None; }
    let under_pointer = areas.iter().find(|area| area.rect.contains(pos));
    let dock = if let Some(area) = under_pointer { area.dock } else {
        let (dock, distance) = [
            (Dock::Left, (pos.x - body.left()) / body.width()),
            (Dock::Right, (body.right() - pos.x) / body.width()),
            (Dock::Bottom, (body.bottom() - pos.y) / body.height()),
        ].into_iter().min_by(|a, b| a.1.total_cmp(&b.1))?;
        if distance > 0.25 { return None; }
        dock
    };
    if let Some(area) = areas.iter().find(|area| area.dock == dock) {
        let before = under_pointer.and_then(|_| area.slots.iter().find(|(tool, rect)|
            *tool != dragged && dock.coordinate(pos) < dock.coordinate(rect.center())));
        let line = area.slots.iter().any(|(tool, _)| *tool != dragged).then(|| {
            let edge = before.map_or(dock.coordinate(area.rect.max) - 2.0, |(_, rect)| dock.coordinate(rect.min));
            dock_slice(dock, area.rect, edge, edge + 2.0)
        });
        return Some((dock, before.map(|(tool, _)| *tool), area.rect, line));
    }
    let mut rect = workspace;
    let width = (workspace.width() * 0.3).min(240.0);
    match dock {
        Dock::Left => rect.max.x = rect.left() + width,
        Dock::Right => rect.min.x = rect.right() - width,
        Dock::Bottom => { rect = body; rect.min.y = body.bottom() - (body.height() * 0.35).min(180.0); }
    }
    Some((dock, None, rect, None))
}
