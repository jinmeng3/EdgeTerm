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

        egui::ScrollArea::vertical().show(ui, |ui| {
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
                    ui.label(format!("{}: {published_at}", tr("Released", "发布时间")));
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
                        ui.label(tr(
                            "Install the update from the releases page.",
                            "请从发布页面安装更新。",
                        ));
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
                                ui.label(tr(
                                    "This release has no installable package for this system.",
                                    "此版本没有适用于当前系统的安装包。",
                                ));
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
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    format!("{}: {error}", tr("Update error", "更新失败")),
                );
            }

            if let Some(notes) = check.and_then(|check| check.notes.as_deref()) {
                ui.separator();
                ui.heading(tr("Release notes", "发布说明"));
                egui::ScrollArea::vertical()
                    .max_height(180.0)
                    .show(ui, |ui| {
                        ui.label(notes);
                    });
            }
        });
        action
    }
}
