use eframe::egui::{self, Ui};

use crate::native_update::{UpdateCapability, UpdateCheck};

#[derive(Clone, Debug)]
pub enum UpdateAction {
    Check,
    Apply(UpdateCheck),
    OpenReleases,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UpdateOperation {
    #[default]
    Idle,
    Checking,
    Installing,
}

#[derive(Default)]
pub struct NativeUpdatePanel;

impl NativeUpdatePanel {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        capability: UpdateCapability,
        check: Option<&UpdateCheck>,
        operation: UpdateOperation,
        error: Option<&str>,
    ) -> Option<UpdateAction> {
        let busy = operation != UpdateOperation::Idle;
        let mut action = None;
        let chinese = crate::native_panel_style::is_chinese(ui.ctx());
        let tr = |en, zh| if chinese { zh } else { en };

        let viewport = ui.ctx().content_rect();
        ui.set_max_width((viewport.width() - 32.0).max(160.0));
        ui.set_max_height(viewport.height() * 0.86);
        ui.heading(tr("Software update", "软件更新"));
        ui.add_space(4.0);
        if let Some(check) = check {
            ui.strong(format!(
                "{}: {}",
                tr("Latest version", "最新版本"),
                check.latest_version
            ));
            ui.label(format!(
                "{}: {}",
                tr("Current version", "当前版本"),
                check.current_version
            ));
            ui.colored_label(
                if check.update_available {
                    ui.visuals().warn_fg_color
                } else {
                    ui.visuals().text_color()
                },
                if check.update_available {
                    tr("An update is available.", "发现新版本。")
                } else {
                    tr("You are up to date.", "已是最新版本。")
                },
            );
            if let Some(published_at) = &check.published_at {
                ui.add(egui::Label::new(format!("{}: {published_at}", tr("Released", "发布时间"))).wrap());
            }
        } else {
            ui.strong(tr("Latest version: Not checked", "最新版本：尚未检查"));
            ui.label(format!(
                "{}: {}",
                tr("Current version", "当前版本"),
                env!("CARGO_PKG_VERSION")
            ));
        }

        if busy {
            ui.separator();
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(match operation {
                    UpdateOperation::Checking => tr("Checking for updates…", "正在检查更新…"),
                    UpdateOperation::Installing => tr("Preparing update…", "正在准备更新…"),
                    UpdateOperation::Idle => unreachable!(),
                });
            });
        }

        ui.separator();
        ui.horizontal_wrapped(|ui| {
            match capability {
                UpdateCapability::ReleasesPageOnly => {
                    ui.add(egui::Label::new(tr(
                        "Install the update from the releases page.",
                        "请从发布页面安装更新。",
                    )).wrap());
                    if ui
                        .add_enabled(
                            !busy,
                            egui::Button::new(tr("Open Releases", "打开发布页面")),
                        )
                        .clicked()
                    {
                        action = Some(UpdateAction::OpenReleases);
                    }
                }
                UpdateCapability::ApplyPortableWindowsX64 => {
                    if let Some(check) = check.filter(|check| check.update_available) {
                        if check.can_apply() {
                            if ui
                                .add_enabled(
                                    !busy,
                                    egui::Button::new(tr("Apply Update", "安装更新")),
                                )
                                .clicked()
                            {
                                action = Some(UpdateAction::Apply(check.clone()));
                            }
                        } else {
                            ui.add(egui::Label::new(tr(
                                "This release has no installable package for this system.",
                                "此版本没有适用于当前系统的安装包。",
                            )).wrap());
                            if ui
                                .add_enabled(
                                    !busy,
                                    egui::Button::new(tr("Open Releases", "打开发布页面")),
                                )
                                .clicked()
                            {
                                action = Some(UpdateAction::OpenReleases);
                            }
                        }
                    }
                }
            }
            if ui
                .add_enabled(
                    !busy,
                    egui::Button::new(tr("Check for Updates", "检查更新")),
                )
                .clicked()
            {
                action = Some(UpdateAction::Check);
            }
        });

        if let Some(error) = error {
            ui.separator();
            ui.add(egui::Label::new(egui::RichText::new(format!(
                "{}: {error}",
                tr("Update error", "更新失败")
            )).color(ui.visuals().error_fg_color)).wrap());
        }

        if let Some(notes) = check.and_then(|check| check.notes.as_deref()) {
            ui.separator();
            ui.heading(tr("Release notes", "发布说明"));
            let notes_height = (viewport.height() * 0.35).min(ui.available_height()).max(0.0);
            egui::ScrollArea::vertical()
                .max_height(notes_height)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(notes).wrap());
                });
        }
        action
    }
}
