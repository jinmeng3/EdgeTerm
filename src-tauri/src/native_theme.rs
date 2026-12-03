use eframe::egui::{self, Color32, Stroke};

use crate::model::Theme;

pub(crate) struct Palette {
    pub(crate) chrome: Color32,
    pub(crate) panel: Color32,
    pub(crate) editor: Color32,
    pub(crate) hover: Color32,
    pub(crate) border: Color32,
    pub(crate) text: Color32,
    pub(crate) muted: Color32,
    pub(crate) gutter_time: Color32,
    pub(crate) gutter_line: Color32,
    pub(crate) gutter_cursor: Color32,
    pub(crate) accent: Color32,
    field: Color32,
    active: Color32,
    pub(crate) strong_border: Color32,
    menu: Color32,
    menu_border: Color32,
    pub(crate) danger: Color32,
    pub(crate) danger_button_fill: Color32,
    pub(crate) danger_button_text: Color32,
    pub(crate) primary_fill: Color32,
    pub(crate) primary_text: Color32,
    pub(crate) warning: Color32,
}

const fn rgb(value: u32) -> [u8; 3] {
    [(value >> 16) as u8, (value >> 8) as u8, value as u8]
}

const fn color(value: u32) -> Color32 {
    let [red, green, blue] = rgb(value);
    Color32::from_rgb(red, green, blue)
}

fn active_theme_id() -> egui::Id {
    egui::Id::unique("native-theme-active")
}

pub(crate) fn palette_for_context(ctx: &egui::Context) -> Palette {
    let theme = ctx.data(|data| data.get_temp::<Theme>(active_theme_id()).unwrap_or_default());
    palette(theme)
}

pub(crate) fn palette(theme: Theme) -> Palette {
    let (chrome, panel, editor, field, active, hover, border, strong_border, text, muted,
        accent, menu, menu_border, danger, danger_button_fill, danger_button_text,
        primary_fill, primary_text, warning) = match theme {
        Theme::Dark => (
            0x181818, 0x181818, 0x1f1f1f, 0x313131, 0x04395e, 0x2a2d2e, 0x2b2b2b,
            0x3c3c3c, 0xe6e6e6, 0xb0b0b0, 0x0078d4, 0x202020, 0x3f3f3f, 0xf85149,
            0xa61b1b, 0xffffff, 0x0078d4, 0xffffff, 0xcca700,
        ),
        Theme::Light => (
            0xf8f8f8, 0xf8f8f8, 0xffffff, 0xffffff, 0xe8e8e8, 0xf2f2f2, 0xe5e5e5,
            0xcecece, 0x3b3b3b, 0x616161, 0x005fb8, 0xffffff, 0xd6d6d6, 0xcd3131,
            0xa61b1b, 0xffffff, 0x005fb8, 0xffffff, 0x805900,
        ),
        Theme::SerialxDark => (
            0x0f1116, 0x0e1015, 0x0b0d11, 0x13161c, 0x34365e, 0x181b23, 0x1f232c,
            0x252a34, 0xb2b8c4, 0x767d8c, 0x8b87ff, 0x171b22, 0x2b313c, 0xef8a83,
            0xa61b1b, 0xffffff, 0x8b87ff, 0x11131b, 0xe0b070,
        ),
        Theme::SerialxLight => (
            0xf4f4f2, 0xfbfbf9, 0xffffff, 0xffffff, 0xe7e7e2, 0xf0f0ec, 0xe4e4e0,
            0xdededa, 0x3b3b42, 0x86868f, 0x5b57d8, 0xffffff, 0xdededa, 0xc24130,
            0xa61b1b, 0xffffff, 0x5b57d8, 0xffffff, 0x755000,
        ),
    };
    let (gutter_time, gutter_line, gutter_cursor) = match theme {
        Theme::Dark => (0x6e7681, 0x6e7681, 0x75beff),
        Theme::Light => (0x616161, 0x6e7681, 0x005fb8),
        Theme::SerialxDark => (0x6e7681, 0x767d8c, 0xa3a0ff),
        Theme::SerialxLight => (0x616161, 0x86868f, 0x5b57d8),
    };
    Palette {
        chrome: color(chrome),
        panel: color(panel),
        editor: color(editor),
        hover: color(hover),
        border: color(border),
        text: color(text),
        muted: color(muted),
        gutter_time: color(gutter_time),
        gutter_line: color(gutter_line),
        gutter_cursor: color(gutter_cursor),
        accent: color(accent),
        field: color(field),
        active: color(active),
        strong_border: color(strong_border),
        menu: color(menu),
        menu_border: color(menu_border),
        danger: color(danger),
        danger_button_fill: color(danger_button_fill),
        danger_button_text: color(danger_button_text),
        primary_fill: color(primary_fill),
        primary_text: color(primary_text),
        warning: color(warning),
    }
}

pub(crate) fn terminal_theme(theme: Theme) -> egui_xterm::Theme {
    let mut terminal = match theme {
        Theme::Light | Theme::SerialxLight => egui_xterm::Theme::light(),
        Theme::Dark | Theme::SerialxDark => egui_xterm::Theme::dark(),
    };
    let (background, foreground, cursor, selection, ansi) = match theme {
        Theme::Dark => (0x1f1f1f, 0xcccccc, 0xaeafad, 0x264f78, [
            0x000000, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5,
            0x666666, 0xf14c4c, 0x23d18b, 0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xe5e5e5,
        ]),
        Theme::Light => (0xffffff, 0x3b3b3b, 0x005fb8, 0xadd6ff, [
            0x000000, 0xcd3131, 0x107c10, 0x949800, 0x0451a5, 0xbc05bc, 0x0598bc, 0x555555,
            0x666666, 0xcd3131, 0x14ce14, 0xb5ba00, 0x0451a5, 0xbc05bc, 0x0598bc, 0xa5a5a5,
        ]),
        Theme::SerialxDark => (0x0b0d11, 0xb2b8c4, 0x8b87ff, 0x34365e, [
            0x1b1f27, 0xef8a83, 0x4fc38a, 0xe0b070, 0x7aa2f7, 0xc792ea, 0x5fd1d8, 0xb2b8c4,
            0x767d8c, 0xff9f98, 0x6ee0a2, 0xf0c88a, 0x99b8ff, 0xd8aaff, 0x7fe6ec, 0xedf0f5,
        ]),
        Theme::SerialxLight => (0xffffff, 0x3b3b42, 0x5b57d8, 0xc4c2f2, [
            0x17171b, 0xcb4b40, 0x2f8a5b, 0xa8730f, 0x2f6fd6, 0x8e44ad, 0x1a8a96, 0x3b3b42,
            0x86868f, 0xe0665b, 0x3aa66f, 0xc08a2a, 0x4f89e8, 0xa85ec8, 0x2aa3b1, 0x5c5c66,
        ]),
    };
    terminal.scheme.background = rgb(background);
    terminal.scheme.foreground = rgb(foreground);
    terminal.scheme.cursor = rgb(cursor);
    terminal.scheme.cursor_text = rgb(background);
    terminal.scheme.selection_bg = rgb(selection);
    terminal.scheme.ansi = ansi.map(rgb);
    terminal
}

pub(crate) fn apply_visuals(ctx: &egui::Context, theme: Theme, font_size: u8) {
    ctx.data_mut(|data| data.insert_temp(active_theme_id(), theme));
    let colors = palette(theme);
    let (mode, mut visuals) = match theme {
        Theme::Light | Theme::SerialxLight => (egui::Theme::Light, egui::Visuals::light()),
        Theme::Dark | Theme::SerialxDark => (egui::Theme::Dark, egui::Visuals::dark()),
    };
    visuals.panel_fill = colors.panel;
    visuals.window_fill = colors.panel;
    visuals.window_stroke = Stroke::new(1.0, colors.strong_border);
    visuals.window_corner_radius = 12.into();
    visuals.menu_corner_radius = 5.into();
    visuals.extreme_bg_color = colors.field;
    visuals.faint_bg_color = colors.editor;
    visuals.override_text_color = None;
    visuals.hyperlink_color = colors.accent;
    visuals.error_fg_color = colors.danger;
    visuals.warn_fg_color = colors.warning;
    visuals.selection.bg_fill = colors.active;
    visuals.selection.stroke = Stroke::new(1.0, colors.accent);
    for (widget, fill, weak_fill, border, text) in [
        (&mut visuals.widgets.noninteractive, colors.panel, colors.panel, colors.border, colors.text),
        (&mut visuals.widgets.inactive, colors.field, colors.panel, colors.strong_border, colors.text),
        (&mut visuals.widgets.hovered, colors.hover, colors.hover, colors.border, colors.text),
        (&mut visuals.widgets.active, colors.active, colors.active, colors.accent, colors.text),
        (&mut visuals.widgets.open, colors.active, colors.hover, colors.accent, colors.text),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = weak_fill;
        widget.bg_stroke = Stroke::new(1.0, border);
        widget.fg_stroke = Stroke::new(1.0, text);
        widget.corner_radius = 4.into();
        widget.expansion = 0.0;
    }
    ctx.set_visuals_of(mode, visuals);
    ctx.set_theme(mode);
    ctx.all_styles_mut(|style| {
        let size = f32::from(font_size);
        style.text_styles.clear();
        style.text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(size));
        style.text_styles.insert(egui::TextStyle::Button, egui::FontId::proportional(size));
        style.text_styles.insert(egui::TextStyle::Small, egui::FontId::proportional(size - 1.0));
        style.text_styles.insert(egui::TextStyle::Heading, egui::FontId::proportional(size + 2.0));
        style.text_styles.insert(egui::TextStyle::Monospace, egui::FontId::monospace(size));
        style.spacing.window_margin = egui::Margin::same(16);
        style.spacing.item_spacing = egui::vec2(6.0, 4.0);
        style.spacing.button_padding = egui::vec2(7.0, 3.0);
        style.spacing.indent = 12.0;
        style.spacing.interact_size.y = 26.0;
    });
}
