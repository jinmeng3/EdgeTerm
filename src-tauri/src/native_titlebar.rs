use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Pos2, Rect, ResizeDirection, Sense, Stroke, Vec2, ViewportCommand};

use crate::native_panel_style::{draw_icon, text_size, Icon};
use crate::{native_layout::Side, native_theme::Palette};

pub(super) const CUSTOM_CAPTION: bool = cfg!(any(windows, target_os = "linux"));

pub(super) fn menu(ui: &mut egui::Ui, label: &str, colors: &Palette,
    content: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    ui.scope(|ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        widgets.inactive.bg_stroke = Stroke::NONE;
        widgets.noninteractive.weak_bg_fill = Color32::TRANSPARENT;
        let text = egui::RichText::new(label).size(text_size(ui, -1.0)).color(colors.text);
        let button = egui::Button::new(text)
            .min_size(Vec2::new(38.0, 26.0))
            .corner_radius(4);
        egui::containers::menu::MenuButton::from_button(button).ui(ui, |ui| {
            ui.set_min_width(MENU_ITEM_WIDTH);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.spacing_mut().button_padding = Vec2::new(8.0, 4.0);
            content(ui);
        }).0
    }).inner
}
const MENU_ITEM_WIDTH: f32 = 240.0;
const MENU_ITEM_HEIGHT: f32 = 30.0;
const MENU_LABEL_LEFT: f32 = 36.0;
const MENU_SHORTCUT_RIGHT: f32 = 12.0;

fn menu_item_colors(ui: &egui::Ui, hovered: bool, focused: bool, enabled: bool) -> (Color32, Color32) {
    let visuals = ui.visuals();
    let bg = if hovered || focused { visuals.selection.bg_fill } else { Color32::TRANSPARENT };
    let fg = if !enabled {
        visuals.weak_text_color()
    } else if hovered || focused {
        visuals.selection.stroke.color
    } else {
        visuals.text_color()
    };
    (bg, fg)
}

fn shortcut_width(ui: &mut egui::Ui, shortcut: &str) -> f32 {
    ui.painter().layout_no_wrap(shortcut.to_owned(), FontId::proportional(text_size(ui, -3.0)), ui.visuals().text_color()).size().x
}

fn draw_menu_label(ui: &mut egui::Ui, rect: Rect, label: &str, left: f32, right: f32, color: Color32) {
    let width = (rect.right() - right - left).max(0.0);
    let mut job = egui::text::LayoutJob::simple_singleline(
        label.to_owned(), FontId::proportional(text_size(ui, -1.0)), color,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(Pos2::new(left, rect.center().y - galley.size().y / 2.0), galley, color);
}

pub(crate) fn menu_action(ui: &mut egui::Ui, label: &str, shortcut: Option<&str>, enabled: bool) -> egui::Response {
    menu_action_inner(ui, label, shortcut, enabled, None)
}

pub(crate) fn menu_action_icon(ui: &mut egui::Ui, label: &str, shortcut: Option<&str>, enabled: bool, icon: Icon) -> egui::Response {
    menu_action_inner(ui, label, shortcut, enabled, Some(icon))
}

fn menu_action_inner(ui: &mut egui::Ui, label: &str, shortcut: Option<&str>, enabled: bool, icon: Option<Icon>) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(MENU_ITEM_WIDTH, MENU_ITEM_HEIGHT), if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    let focused = enabled && response.has_focus();
    let hovered = enabled && response.hovered();
    let (background, foreground) = menu_item_colors(ui, hovered, focused, enabled);
    if background != Color32::TRANSPARENT { ui.painter().rect_filled(rect, 6.0, background); }
    let label_left = rect.left() + MENU_LABEL_LEFT;
    if let Some(icon) = icon {
        draw_icon(ui, Pos2::new(rect.left() + 16.0, rect.center().y), icon, foreground);
    }
    let shortcut = shortcut.filter(|text| !text.is_empty());
    let shortcut_width_px = shortcut.map_or(0.0, |text| shortcut_width(ui, text));
    let show_shortcut = shortcut.is_some() && shortcut_width_px + 12.0 <= rect.right() - MENU_SHORTCUT_RIGHT - label_left;
    let label_right = if show_shortcut { MENU_SHORTCUT_RIGHT + shortcut_width_px + 12.0 } else { MENU_SHORTCUT_RIGHT };
    draw_menu_label(ui, rect, label, label_left, label_right, foreground);
    if let Some(shortcut) = shortcut.filter(|_| show_shortcut) {
        let color = if hovered || focused { foreground.gamma_multiply(0.75) } else { ui.visuals().weak_text_color() };
        ui.painter().text(Pos2::new(rect.right() - MENU_SHORTCUT_RIGHT, rect.center().y), Align2::RIGHT_CENTER,
            shortcut, FontId::proportional(text_size(ui, -3.0)), color);
    }
    if focused { ui.painter().rect_stroke(rect.shrink(1.0), 6.0, ui.visuals().selection.stroke, egui::StrokeKind::Inside); }
    if response.clicked() { ui.close(); }
    response
}

pub(crate) fn menu_submenu_icon(ui: &mut egui::Ui, label: &str, icon: Icon,
    content: impl FnOnce(&mut egui::Ui)) {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.horizontal(|ui| {
            let (icon_rect, _) = ui.allocate_exact_size(Vec2::new(MENU_LABEL_LEFT, MENU_ITEM_HEIGHT), Sense::hover());
            draw_icon(ui, Pos2::new(icon_rect.left() + 16.0, icon_rect.center().y), icon, ui.visuals().text_color());
            let button = egui::Button::new(egui::RichText::new("").size(text_size(ui, -1.0)))
                .min_size(Vec2::new(MENU_ITEM_WIDTH - MENU_LABEL_LEFT, MENU_ITEM_HEIGHT))
                .right_text(egui::containers::menu::SubMenuButton::arrow_atom(None))
                .corner_radius(6.0);
            let response = egui::containers::menu::SubMenuButton::from_button(button).ui(ui, content).0;
            let (_, foreground) = menu_item_colors(ui, response.hovered(), response.has_focus(), true);
            draw_menu_label(ui, response.rect, label, response.rect.left(), 24.0, foreground);
        });
    });
}
pub(crate) fn menu_checkbox(ui: &mut egui::Ui, checked: &mut bool, label: &str, shortcut: Option<&str>) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(MENU_ITEM_WIDTH, MENU_ITEM_HEIGHT), egui::Sense::click());
    let focused = response.has_focus();
    let hovered = response.hovered();
    let (background, foreground) = menu_item_colors(ui, hovered, focused, true);
    if background != Color32::TRANSPARENT { ui.painter().rect_filled(rect, 6.0, background); }
    let mark_rect = egui::Rect::from_center_size(Pos2::new(rect.left() + 16.0, rect.center().y), Vec2::splat(14.0));
    let mark_border = if hovered || focused { foreground.gamma_multiply(0.75) } else { ui.visuals().weak_text_color().gamma_multiply(0.7) };
    if *checked {
        ui.painter().rect_filled(mark_rect, 4.0, ui.visuals().selection.bg_fill);
        ui.painter().add(egui::Shape::line(vec![
            Pos2::new(mark_rect.left() + 3.0, mark_rect.center().y),
            Pos2::new(mark_rect.left() + 6.0, mark_rect.bottom() - 3.0),
            Pos2::new(mark_rect.right() - 2.5, mark_rect.top() + 3.0),
        ], Stroke::new(1.5, ui.visuals().selection.stroke.color)));
    } else {
        ui.painter().rect_stroke(mark_rect, 4.0, Stroke::new(1.0, mark_border), egui::StrokeKind::Inside);
    }
    let shortcut = shortcut.filter(|text| !text.is_empty());
    let shortcut_width_px = shortcut.map_or(0.0, |text| shortcut_width(ui, text));
    let show_shortcut = shortcut.is_some()
        && shortcut_width_px + 12.0 <= rect.right() - MENU_SHORTCUT_RIGHT - rect.left() - MENU_LABEL_LEFT;
    let label_right = if show_shortcut { MENU_SHORTCUT_RIGHT + shortcut_width_px + 12.0 } else { MENU_SHORTCUT_RIGHT };
    draw_menu_label(ui, rect, label, rect.left() + MENU_LABEL_LEFT, label_right, foreground);
    if let Some(shortcut) = shortcut.filter(|_| show_shortcut) {
        let color = if hovered || focused { foreground.gamma_multiply(0.75) } else { ui.visuals().weak_text_color() };
        ui.painter().text(Pos2::new(rect.right() - MENU_SHORTCUT_RIGHT, rect.center().y), Align2::RIGHT_CENTER,
            shortcut, FontId::proportional(text_size(ui, -3.0)), color);
    }
    if focused { ui.painter().rect_stroke(rect.shrink(1.0), 6.0, ui.visuals().selection.stroke, egui::StrokeKind::Inside); }
    if response.clicked() {
        *checked = !*checked;
        ui.close();
    }
    response
}
pub(crate) fn menu_radio(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(MENU_ITEM_WIDTH, MENU_ITEM_HEIGHT), egui::Sense::click());
    let focused = response.has_focus();
    let hovered = response.hovered();
    let (background, foreground) = menu_item_colors(ui, hovered, focused, true);
    if background != Color32::TRANSPARENT { ui.painter().rect_filled(rect, 6.0, background); }
    let center = Pos2::new(rect.left() + 16.0, rect.center().y);
    let outline = if hovered || focused { foreground.gamma_multiply(0.75) } else { ui.visuals().weak_text_color().gamma_multiply(0.7) };
    ui.painter().circle_stroke(center, 6.5, Stroke::new(1.0, if selected { ui.visuals().selection.stroke.color } else { outline }));
    if selected { ui.painter().circle_filled(center, 3.2, ui.visuals().selection.stroke.color); }
    draw_menu_label(ui, rect, label, rect.left() + MENU_LABEL_LEFT, MENU_SHORTCUT_RIGHT, foreground);
    if focused { ui.painter().rect_stroke(rect.shrink(1.0), 6.0, ui.visuals().selection.stroke, egui::StrokeKind::Inside); }
    if response.clicked() { ui.close(); }
    response
}

pub(super) fn show(ui: &mut egui::Ui, header: Rect, left: f32, title: &str, colors: &Palette,
    can_split: bool, chinese: bool) -> Option<Side> {
    let ctx = ui.ctx();
    let maximized = ui.input(|input| input.viewport().maximized.unwrap_or(false));
    let full = header.expand2(Vec2::new(8.0, 1.0));
    let mut right = full.right();
    let center_y = full.center().y;
    if CUSTOM_CAPTION {
        let buttons = [
            ("close", Caption::Close, ViewportCommand::Close, if chinese { "关闭" } else { "Close" }),
            ("maximize", if maximized { Caption::Restore } else { Caption::Maximize },
                ViewportCommand::Maximized(!maximized), match (maximized, chinese) {
                    (true, true) => "还原", (true, false) => "Restore",
                    (false, true) => "最大化", (false, false) => "Maximize",
                }),
            ("minimize", Caption::Minimize, ViewportCommand::Minimized(true), if chinese { "最小化" } else { "Minimize" }),
        ];
        for (id, icon, command, label) in buttons {
            let rect = full.with_min_x(right - 46.0).with_max_x(right);
            right -= 46.0;
            let response = ui.interact(rect.intersect(ui.clip_rect()), ui.make_persistent_id(id), Sense::click());
            let is_close = matches!(icon, Caption::Close);
            let hover = response.hovered();
            if hover {
                ui.painter().rect_filled(rect, 0.0, if is_close { Color32::from_rgb(196, 43, 28) } else { colors.hover });
            }
            icon.paint(ui.painter(), rect.center(), if is_close && hover { Color32::WHITE } else { colors.text });
            if response.on_hover_text(label).clicked() { ctx.send_viewport_cmd(command); }
        }
    }
    let mut split = None;
    right -= 4.0;
    for (side, label) in [(Side::Down, if chinese { "向下分栏" } else { "Split Down" }),
        (Side::Right, if chinese { "向右分栏" } else { "Split Right" })] {
        let rect = Rect::from_center_size(Pos2::new(right - 12.0, center_y), Vec2::new(24.0, 24.0));
        right -= 26.0;
        let response = ui.interact(rect, ui.make_persistent_id(label), if can_split { Sense::click() } else { Sense::hover() });
        if can_split && response.hovered() { ui.painter().rect_filled(rect, 4.0, colors.hover); }
        let stroke = Stroke::new(1.0, if can_split { colors.text } else { colors.muted.gamma_multiply(0.6) });
        let glyph = Rect::from_center_size(rect.center(), Vec2::splat(12.0));
        ui.painter().rect_stroke(glyph, 1.0, stroke, egui::StrokeKind::Inside);
        match side {
            Side::Left | Side::Right => ui.painter().vline(glyph.center().x, glyph.y_range(), stroke),
            Side::Up | Side::Down => ui.painter().hline(glyph.x_range(), glyph.center().y, stroke),
        };
        if response.on_hover_text(label).clicked() { split = Some(side); }
    }
    if CUSTOM_CAPTION && right > left {
        let drag = full.with_min_x(left).with_max_x(right);
        let response = ui.interact(drag, ui.make_persistent_id("caption-drag"), Sense::click_and_drag());
        if response.double_clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        } else if response.drag_started() {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        ui.painter().with_clip_rect(drag).text(Pos2::new(full.center().x, center_y), Align2::CENTER_CENTER,
            title, FontId::proportional(text_size(ui, 0.0)), colors.text);
    }
    split
}

pub(super) fn resize_edges(ctx: &egui::Context) {
    if !CUSTOM_CAPTION { return; }
    use ResizeDirection::*;
    let edge = ctx.input(|input| {
        if input.viewport().maximized == Some(true) || input.viewport().fullscreen == Some(true) { return None; }
        let pos = input.pointer.hover_pos()?;
        let rect = input.content_rect();
        let left = pos.x <= rect.left() + 5.0;
        let right = pos.x >= rect.right() - 5.0;
        let top = pos.y <= rect.top() + 4.0;
        let bottom = pos.y >= rect.bottom() - 5.0;
        let (direction, cursor) = match (left, right, top, bottom) {
            (true, _, true, _) => (NorthWest, CursorIcon::ResizeNwSe),
            (_, true, _, true) => (SouthEast, CursorIcon::ResizeNwSe),
            (_, true, true, _) => (NorthEast, CursorIcon::ResizeNeSw),
            (true, _, _, true) => (SouthWest, CursorIcon::ResizeNeSw),
            (true, _, _, _) => (West, CursorIcon::ResizeHorizontal),
            (_, true, _, _) => (East, CursorIcon::ResizeHorizontal),
            (_, _, true, _) => (North, CursorIcon::ResizeVertical),
            (_, _, _, true) => (South, CursorIcon::ResizeVertical),
            _ => return None,
        };
        Some((direction, cursor, input.pointer.primary_pressed()))
    });
    if let Some((direction, cursor, pressed)) = edge {
        ctx.set_cursor_icon(cursor);
        if pressed { ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction)); }
    }
}

#[derive(Clone, Copy)]
enum Caption { Minimize, Maximize, Restore, Close }

impl Caption {
    fn paint(self, painter: &egui::Painter, center: Pos2, color: Color32) {
        let stroke = Stroke::new(1.0, color);
        let rect = Rect::from_center_size(center, Vec2::splat(10.0));
        match self {
            Self::Minimize => { painter.hline(rect.x_range(), center.y, stroke); }
            Self::Maximize => { painter.rect_stroke(rect, 0.0, stroke, egui::StrokeKind::Inside); }
            Self::Restore => {
                let front = rect.with_max_x(rect.right() - 2.0).with_min_y(rect.top() + 2.0);
                painter.rect_stroke(front, 0.0, stroke, egui::StrokeKind::Inside);
                painter.line_segment([Pos2::new(rect.left() + 2.0, rect.top()), rect.right_top()], stroke);
                painter.line_segment([rect.right_top(), Pos2::new(rect.right(), rect.bottom() - 2.0)], stroke);
            }
            Self::Close => {
                painter.line_segment([rect.left_top(), rect.right_bottom()], stroke);
                painter.line_segment([rect.left_bottom(), rect.right_top()], stroke);
            }
        }
    }
}
