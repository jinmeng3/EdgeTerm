use eframe::egui::{self, ComboBox, Ui};

use crate::native_preferences::NativePreferences;

#[derive(Debug, Clone)]
pub enum SettingsAction {
    Save(NativePreferences),
    ResetToDefaults,
    Cancel,
}

pub struct NativeSettingsPanel;

impl NativeSettingsPanel {
    pub fn show(
        ui: &mut Ui,
        preferences: &mut NativePreferences,
    ) -> Option<SettingsAction> {
        let zh = preferences.language.starts_with("zh");
        let tr = |en: &'static str, cn: &'static str| if zh { cn } else { en };
        egui::ScrollArea::vertical()
            .max_height((ui.available_height() - 60.0).max(40.0))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                section_heading(ui, tr("Interface", "界面"));
                setting_row(ui, tr("Panels", "面板"), tr("Filer, Session and Sender panels", "文件管理器、会话和命令发送器面板"), |ui| {
                    pixels(ui, &mut preferences.panel_font_size, 9..=18);
                });
                setting_row(ui, tr("Interface font", "界面字体"), tr("Menus, tabs, panels and dialogs", "菜单、标签页、面板和对话框"), |ui| {
                    font_row(ui, "panel-font", "", zh, &mut preferences.panel_font_family, 300.0);
                });
                section_heading(ui, tr("Terminal", "终端"));
                setting_row(ui, tr("Terminal buffer", "终端缓冲区"), tr("Terminal output and its border", "终端输出及其边框"), |ui| {
                    pixels(ui, &mut preferences.buffer_font_size, 8..=32);
                });
                setting_row(ui, tr("Terminal font", "终端字体"), tr("A monospaced font is recommended", "终端字体；建议选择等宽字体"), |ui| {
                    font_row(ui, "buffer-font", "", zh, &mut preferences.buffer_font_family, 300.0);
                });
                setting_row(ui, tr("Cursor", "光标"), tr("Terminal cursor shape", "终端光标形状"), |ui| {
                    ui.horizontal(|ui| {
                        choice(ui, "cursor", &mut preferences.cursor_style,
                            &[("block", tr("Block", "块状")), ("underline", tr("Underline", "下划线")), ("bar", tr("Bar", "竖线"))]);
                        ui.checkbox(&mut preferences.cursor_blink, tr("Blink", "闪烁"));
                    });
                });
                setting_row(ui, tr("Scrollback", "回滚缓冲区"), tr("Terminal history kept for every session", "每个会话保留的终端历史记录"), |ui| {
                    ui.horizontal(|ui| {
                        let width = (ui.available_width() - 26.0).max(80.0);
                        ui.add_sized(egui::vec2(width, 24.0),
                            egui::DragValue::new(&mut preferences.terminal_scrollback)
                                .range(0..=crate::native_preferences::MAX_TERMINAL_SCROLLBACK).speed(100.0));
                        ui.weak(tr("lines", "行"));
                    });
                });
            });
        let (primary, cancel, reset) = if ui.available_width() < 360.0 {
            ui.vertical(|ui| {
                let reset = ui.button(tr("Reset Defaults", "恢复默认值")).clicked();
                let (primary, cancel) = crate::native_panel_style::footer_row(ui, |ui| {
                    let primary = crate::native_panel_style::primary(ui, tr("Apply", "应用"), true).clicked();
                    let cancel = ui.add_sized(egui::vec2(78.0, 28.0), egui::Button::new(tr("Cancel", "取消"))).clicked();
                    (primary, cancel)
                }).inner;
                (primary, cancel, reset)
            }).inner
        } else {
            crate::native_panel_style::footer_row(ui, |ui| {
                let primary = crate::native_panel_style::primary(ui, tr("Apply", "应用"), true).clicked();
                let cancel = ui.add_sized(egui::vec2(78.0, 28.0), egui::Button::new(tr("Cancel", "取消"))).clicked();
                let reset = ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 28.0),
                    egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Button::new(tr("Reset Defaults", "恢复默认值")))
                }).inner.clicked();
                (primary, cancel, reset)
            }).inner
        };
        if primary { Some(SettingsAction::Save(preferences.clone())) }
            else if cancel { Some(SettingsAction::Cancel) }
            else if reset {
                let defaults = NativePreferences::default();
                preferences.panel_font_size = defaults.panel_font_size;
                preferences.buffer_font_size = defaults.buffer_font_size;
                preferences.panel_font_family = defaults.panel_font_family;
                preferences.buffer_font_family = defaults.buffer_font_family;
                preferences.buffer_cjk_font_family = defaults.buffer_cjk_font_family;
                preferences.terminal_scrollback = defaults.terminal_scrollback;
                preferences.cursor_style = defaults.cursor_style;
                preferences.cursor_blink = defaults.cursor_blink;
                None
            } else { None }
    }
}

fn choice(ui: &mut Ui, id: &'static str, value: &mut String, options: &[(&str, &str)]) {
    let selected = options.iter().find(|(key, _)| *key == value).map_or(value.as_str(), |(_, label)| *label);
    let width = ui.available_width().min(220.0).max(1.0);
    ComboBox::from_id_salt(id)
        .selected_text(selected)
        .width(width)
        .show_ui(ui, |ui| {
            egui::ScrollArea::vertical().max_height((ui.ctx().content_rect().height() - 48.0).clamp(80.0, 320.0))
                .show(ui, |ui| {
                    for &(key, label) in options {
                        if ui.selectable_label(*value == key, label).clicked() {
                            key.clone_into(value);
                        }
                    }
                });
        });
}

fn section_heading(ui: &mut Ui, title: &str) {
    ui.add_space(4.0);
    ui.add(egui::Label::new(egui::RichText::new(title)
        .strong().size(crate::native_panel_style::text_size(ui, 1.0))).selectable(false));
    ui.add_space(8.0);
}

fn setting_row(ui: &mut Ui, label: &str, hint: &str, add: impl FnOnce(&mut Ui)) {
    let available = ui.available_width();
    let label_width = (available * 0.36).clamp(120.0, 190.0);
    if available >= 500.0 {
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(egui::vec2(label_width, 0.0), egui::Layout::top_down(egui::Align::LEFT), |ui| {
                ui.add(egui::Label::new(egui::RichText::new(label).strong()
                    .size(crate::native_panel_style::text_size(ui, 0.0))).selectable(false));
                if !hint.is_empty() {
                    ui.add(egui::Label::new(egui::RichText::new(hint)
                        .size(crate::native_panel_style::text_size(ui, -2.0)).weak()).wrap());
                }
            });
            ui.add_space(12.0);
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 0.0),
                egui::Layout::top_down(egui::Align::LEFT), add);
        });
    } else {
        ui.vertical(|ui| {
            ui.add(egui::Label::new(egui::RichText::new(label).strong()
                .size(crate::native_panel_style::text_size(ui, 0.0))).selectable(false));
            if !hint.is_empty() {
                ui.add(egui::Label::new(egui::RichText::new(hint)
                    .size(crate::native_panel_style::text_size(ui, -2.0)).weak()).wrap());
            }
            ui.add_space(4.0);
            add(ui);
        });
    }
    ui.add_space(10.0);
}

fn pixels(ui: &mut Ui, value: &mut u8, range: std::ops::RangeInclusive<u8>) {
    crate::native_panel_style::footer_row(ui, |ui| {
        ui.weak("px");
        ui.add_space(2.0);
        ui.add_sized(egui::vec2(48.0, 24.0), egui::DragValue::new(value).range(range.clone()).fixed_decimals(0));
        ui.add_space(10.0);
        rail_slider(ui, value, range);
    });
}

/// Range slider drawn like the source `input[type=range]`: light rail, accent fill, round handle.
fn rail_slider(ui: &mut Ui, value: &mut u8, range: std::ops::RangeInclusive<u8>) {
    let (min, max) = (f32::from(*range.start()), f32::from(*range.end()));
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 18.0), egui::Sense::click_and_drag());
    if max > min && (response.dragged() || response.clicked()) {
        if let Some(pos) = response.interact_pointer_pos() {
            let t = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
            let next = (min + t * (max - min)).round().clamp(min, max) as u8;
            if next != *value {
                *value = next;
                response.mark_changed();
            }
        }
    }
    let t = if max > min { ((f32::from(*value) - min) / (max - min)).clamp(0.0, 1.0) } else { 0.0 };
    let accent = ui.visuals().selection.stroke.color;
    let rail = if ui.visuals().dark_mode { egui::Color32::from_rgb(0xe8, 0xe8, 0xe8) } else { egui::Color32::from_rgb(0xcf, 0xcf, 0xcf) };
    let painter = ui.painter().with_clip_rect(rect);
    let rail_rect = egui::Rect::from_center_size(rect.center(), egui::vec2(rect.width(), 5.0));
    let thumb = egui::pos2(rail_rect.left() + t * rail_rect.width(), rect.center().y);
    painter.rect_filled(rail_rect, 2.5, rail);
    painter.rect_filled(egui::Rect::from_min_max(rail_rect.min, egui::pos2(thumb.x, rail_rect.max.y)), 2.5, accent);
    painter.circle_filled(thumb, 7.0, accent);
    if response.hovered() || response.dragged() {
        painter.circle_stroke(thumb, 8.0, egui::Stroke::new(1.0, accent.gamma_multiply(0.7)));
    }
}

fn font_row(ui: &mut Ui, id: &'static str, label: &str, zh: bool, value: &mut String, width: f32) {
    let system_default = if zh { "系统默认" } else { "System default" };
    ui.horizontal(|ui| {
        if !label.is_empty() {
            ui.label(label);
        }
        ComboBox::from_id_salt(id)
            .selected_text(if value.is_empty() { system_default } else { value.as_str() })
            .width(width.min(ui.available_width()).max(1.0))
            .show_ui(ui, |ui| {
                let id = ui.scope_id().with("font-search");
                let mut search = ui.data_mut(|data| data.get_temp::<String>(id).unwrap_or_default());
                ui.add(egui::TextEdit::singleline(&mut search).hint_text(if zh { "查找字体" } else { "Find a font" }));
                if ui.selectable_label(value.is_empty(), system_default).clicked() {
                    value.clear();
                    search.clear();
                }
                let filter = search.to_lowercase();
                crate::native_fonts::with_names(|names| {
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        for name in names.iter().filter(|name| filter.is_empty() || name.to_lowercase().contains(&filter)) {
                            if ui.selectable_label(name == value, name).clicked() {
                                value.clone_from(name);
                                search.clear();
                            }
                        }
                    });
                });
                ui.data_mut(|data| data.insert_temp(id, search));
            });
    });
}
