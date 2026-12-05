//! Native keyboard shortcut defaults and dispatch, kept in parity with `src/shortcuts.ts`.

use eframe::egui::{Event, Key, Modifiers};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeShortcutCommand {
    NewSession,
    CloseSession,
    Find,
    FindNext,
    Clear,
    RevealCwd,
    PrevTab,
    NextTab,
    SplitRight,
    SplitDown,
    PrevPane,
    NextPane,
    Copy,
    Paste,
    SelectAll,
    PanelSessions,
    PanelFiler,
    PanelSender,
    Tab(u8),
}

#[derive(Clone, Copy)]
struct Chord {
    code: &'static str,
    ctrl: bool,
    alt: bool,
    shift: bool,
    meta: bool,
}

impl Chord {
    const fn new(code: &'static str, ctrl: bool, alt: bool, shift: bool, meta: bool) -> Self {
        Self {
            code,
            ctrl,
            alt,
            shift,
            meta,
        }
    }
}

const COMMANDS: [(&str, NativeShortcutCommand, Chord, Chord); 18] = [
    (
        "newSession",
        NativeShortcutCommand::NewSession,
        Chord::new("KeyN", false, false, false, true),
        Chord::new("KeyN", false, true, false, false),
    ),
    (
        "closeSession",
        NativeShortcutCommand::CloseSession,
        Chord::new("KeyW", false, false, false, true),
        Chord::new("KeyW", true, false, true, false),
    ),
    (
        "prevTab",
        NativeShortcutCommand::PrevTab,
        Chord::new("BracketLeft", false, false, false, true),
        Chord::new("BracketLeft", false, true, false, false),
    ),
    (
        "nextTab",
        NativeShortcutCommand::NextTab,
        Chord::new("BracketRight", false, false, false, true),
        Chord::new("BracketRight", false, true, false, false),
    ),
    (
        "splitRight",
        NativeShortcutCommand::SplitRight,
        Chord::new("Backslash", false, false, false, true),
        Chord::new("Backslash", true, false, true, false),
    ),
    (
        "splitDown",
        NativeShortcutCommand::SplitDown,
        Chord::new("Backslash", false, false, true, true),
        Chord::new("Backslash", true, true, false, false),
    ),
    (
        "prevPane",
        NativeShortcutCommand::PrevPane,
        Chord::new("BracketLeft", false, true, false, true),
        Chord::new("BracketLeft", true, true, false, false),
    ),
    (
        "nextPane",
        NativeShortcutCommand::NextPane,
        Chord::new("BracketRight", false, true, false, true),
        Chord::new("BracketRight", true, true, false, false),
    ),
    (
        "copy",
        NativeShortcutCommand::Copy,
        Chord::new("KeyC", false, false, false, true),
        Chord::new("KeyC", true, false, true, false),
    ),
    (
        "paste",
        NativeShortcutCommand::Paste,
        Chord::new("KeyV", false, false, false, true),
        Chord::new("KeyV", true, false, true, false),
    ),
    (
        "selectAll",
        NativeShortcutCommand::SelectAll,
        Chord::new("KeyA", false, false, false, true),
        Chord::new("KeyA", true, false, true, false),
    ),
    (
        "find",
        NativeShortcutCommand::Find,
        Chord::new("KeyF", false, false, false, true),
        Chord::new("KeyF", true, false, true, false),
    ),
    (
        "findNext",
        NativeShortcutCommand::FindNext,
        Chord::new("KeyG", false, false, false, true),
        Chord::new("KeyG", true, false, true, false),
    ),
    (
        "clear",
        NativeShortcutCommand::Clear,
        Chord::new("KeyK", false, false, false, true),
        Chord::new("KeyK", false, true, false, false),
    ),
    (
        "revealCwd",
        NativeShortcutCommand::RevealCwd,
        Chord::new("KeyJ", false, false, false, true),
        Chord::new("KeyJ", true, false, true, false),
    ),
    (
        "panelSessions",
        NativeShortcutCommand::PanelSessions,
        Chord::new("ArrowLeft", false, true, false, true),
        Chord::new("ArrowLeft", true, true, false, false),
    ),
    (
        "panelFiler",
        NativeShortcutCommand::PanelFiler,
        Chord::new("ArrowRight", false, true, false, true),
        Chord::new("ArrowRight", true, true, false, false),
    ),
    (
        "panelSender",
        NativeShortcutCommand::PanelSender,
        Chord::new("ArrowDown", false, true, false, true),
        Chord::new("ArrowDown", true, true, false, false),
    ),
];

impl ShortcutDialog {
    pub(crate) fn show(&mut self, ctx: &eframe::egui::Context, zh: bool) -> Option<Option<Value>> {
        use eframe::egui;
        let mut result = None;
        egui::Modal::new(egui::Id::unique("native-keyboard-shortcuts")).show(ctx, |ui| {
            crate::native_panel_style::dialog_shell(ui);
            ui.spacing_mut().item_spacing.y = 12.0;
            let content_size = ctx.content_rect().size();
            let modal_margin = ui.spacing().window_margin.sum();
            let outer_width = (content_size.x - 32.0).min(520.0).max(1.0);
            let outer_height = (content_size.y - 32.0).min(720.0).max(1.0);
            ui.set_max_height((outer_height - modal_margin.y).max(1.0));
            let list_width = (outer_width - modal_margin.x).max(1.0);
            ui.set_width(list_width);
            let title_size = crate::native_panel_style::text_size(ui, -1.0);
            ui.label(
                egui::RichText::new(if zh {
                    "键盘快捷键"
                } else {
                    "Keyboard Shortcuts"
                })
                .size(title_size)
                .strong(),
            );
            ui.separator();
            let footer_height = ui.spacing().interact_size.y * 2.0
                + ui.spacing().item_spacing.y * 5.0
                + 15.0
                + 2.0;
            let list_height = (ui.available_height() - footer_height).max(0.0);
            let mut shortcut_list = egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .max_height(list_height);
            if !self.list_initialized {
                shortcut_list = shortcut_list.vertical_scroll_offset(0.0);
                self.list_initialized = true;
            }
            shortcut_list.show(ui, |ui| {
                    ui.set_width(list_width);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (name, command, mac, other) in COMMANDS {
                        let (english, chinese) = command.labels();
                        let (hint_english, hint_chinese) = command.hints();
                        let current = binding(&self.draft, name, mac, other);
                        ui.add_space(4.0);
                        let label = if self.recording == Some(command) {
                            if zh {
                                "请按快捷键…".into()
                            } else {
                                "Press keys…".into()
                            }
                        } else if let Some(chord) = &current {
                            chord.label()
                        } else if zh {
                            "未设置".into()
                        } else {
                            "Unassigned".into()
                        };
                        let row_width = list_width;
                        let row_height = ui.spacing().interact_size.y;
                        let record_width = 120.0;
                        let clear_width = 22.0;
                        let row_gap = 10.0;
                        let description_width =
                            (row_width - record_width - clear_width - row_gap * 2.0).max(0.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(row_width, row_height),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(row_gap, 0.0);
                                ui.allocate_ui_with_layout(
                                    egui::vec2(description_width, row_height),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.set_width(description_width);
                                        ui.spacing_mut().item_spacing.y = 3.0;
                                        ui.strong(if zh { chinese } else { english });
                                        ui.label(
                                            egui::RichText::new(if zh {
                                                hint_chinese
                                            } else {
                                                hint_english
                                            })
                                            .size(crate::native_panel_style::text_size(ui, -3.0))
                                            .weak(),
                                        );
                                    },
                                );
                                ui.spacing_mut().interact_size.y = 26.0;
                                if ui
                                    .add_sized(
                                        [record_width, 26.0],
                                        egui::Button::new(egui::RichText::new(label).monospace()),
                                    )
                                    .clicked()
                                {
                                    self.notice = None;
                                    self.recording =
                                        (self.recording != Some(command)).then_some(command);
                                }
                                let enabled = current.is_some();
                                let sense = if enabled {
                                    egui::Sense::click()
                                } else {
                                    egui::Sense::hover()
                                };
                                let (rect, response) = ui.allocate_exact_size(
                                    egui::vec2(clear_width, clear_width),
                                    sense,
                                );
                                let (hover_fill, text_color, weak_text_color) = {
                                    let visuals = ui.visuals();
                                    (
                                        visuals.widgets.hovered.weak_bg_fill,
                                        visuals.text_color(),
                                        visuals.weak_text_color(),
                                    )
                                };
                                if enabled && response.hovered() {
                                    ui.painter().rect_filled(rect, 4.0, hover_fill);
                                }
                                let clear_color = if !enabled {
                                    weak_text_color.gamma_multiply(0.3)
                                } else if response.hovered() {
                                    text_color
                                } else {
                                    weak_text_color
                                };
                                ui.painter().text(
                                    rect.center(),
                                    egui::Align2::CENTER_CENTER,
                                    "×",
                                    egui::FontId::proportional(
                                        crate::native_panel_style::text_size(ui, -1.0),
                                    ),
                                    clear_color,
                                );
                                let clear = response.on_hover_text(if zh {
                                    "清除快捷键"
                                } else {
                                    "Clear shortcut"
                                });
                                if clear.clicked() {
                                    self.draft[name] = Value::Null;
                                    self.recording = None;
                                }
                            },
                        );
                        ui.add_space(4.0);
                    }
                });
            let notice = self.notice.unwrap_or(if self.recording.is_some() {
                if zh {
                    "请按组合键，或按 Esc 保持当前设置。"
                } else {
                    "Press the combination, or Esc to keep the current one."
                }
            } else {
                ""
            });
            let notice_width = ui.available_width();
            ui.allocate_ui_with_layout(
                egui::vec2(notice_width, 15.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.label(
                        egui::RichText::new(notice)
                            .size(crate::native_panel_style::text_size(ui, -3.0))
                            .weak(),
                    );
                },
            );
            let digits = if cfg!(target_os = "macos") {
                "⌘1–⌘9"
            } else {
                "Alt+1–Alt+9"
            };
            ui.separator();
            ui.horizontal(|ui| {
                ui.strong(if zh { "固定" } else { "Fixed" });
                ui.weak(format!(
                    "{digits} · {}",
                    if zh {
                        "切换到对应标签页"
                    } else {
                        "Switch to tab N"
                    }
                ));
            });
            ui.separator();
            ui.horizontal(|ui| {
                if ui
                    .button(if zh { "重置默认" } else { "Reset Defaults" })
                    .clicked()
                {
                    *self = Self::new(&Value::Null);
                }
                let width = ui.available_width();
                ui.allocate_ui_with_layout(
                    egui::vec2(width, ui.spacing().interact_size.y),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        if ui.button(if zh { "应用" } else { "Apply" }).clicked() {
                            result = Some(Some(std::mem::take(&mut self.draft)));
                        }
                        if ui.button(if zh { "取消" } else { "Cancel" }).clicked() {
                            result = Some(None);
                        }
                    },
                );
            });
        });
        if ctx.input(|input| input.key_pressed(Key::Escape)) {
            result = Some(None);
        }
        result
    }
}

impl NativeShortcutCommand {
    pub(crate) fn labels(self) -> (&'static str, &'static str) {
        match self {
            Self::NewSession => ("New Session", "新建会话"),
            Self::CloseSession => ("Close Session", "关闭会话"),
            Self::Find => ("Find", "查找"),
            Self::FindNext => ("Find Next", "查找下一个"),
            Self::Clear => ("Clear Buffer", "清空缓冲区"),
            Self::RevealCwd => ("Reveal Working Directory", "显示工作目录"),
            Self::PrevTab => ("Previous Session", "上一个会话"),
            Self::NextTab => ("Next Session", "下一个会话"),
            Self::SplitRight => ("Split Right", "向右拆分"),
            Self::SplitDown => ("Split Down", "向下拆分"),
            Self::PrevPane => ("Previous Pane", "上一个窗格"),
            Self::NextPane => ("Next Pane", "下一个窗格"),
            Self::Copy => ("Copy", "复制"),
            Self::Paste => ("Paste", "粘贴"),
            Self::SelectAll => ("Select All", "全选"),
            Self::PanelSessions => ("Toggle Session Panel", "切换会话面板"),
            Self::PanelFiler => ("Toggle Filer Panel", "切换文件管理器面板"),
            Self::PanelSender => ("Toggle Sender Panel", "切换命令发送器面板"),
            Self::Tab(_) => ("Switch Tab", "切换标签页"),
        }
    }

    pub(crate) fn hints(self) -> (&'static str, &'static str) {
        match self {
            Self::NewSession => ("Open the new-session dialog", "打开新建会话对话框"),
            Self::CloseSession => ("Close the current tab", "关闭当前标签页"),
            Self::PrevTab => ("Select the tab on the left", "选择左侧标签页"),
            Self::NextTab => ("Select the tab on the right", "选择右侧标签页"),
            Self::SplitRight => (
                "Open the current session's profile again in a pane to the right",
                "在右侧窗格中再次打开当前会话配置",
            ),
            Self::SplitDown => (
                "Open the current session's profile again in a pane below",
                "在下方窗格中再次打开当前会话配置",
            ),
            Self::PrevPane => ("Focus the pane before this one", "聚焦上一个窗格"),
            Self::NextPane => ("Focus the pane after this one", "聚焦下一个窗格"),
            Self::Copy => ("Copy the terminal selection", "复制终端选中内容"),
            Self::Paste => (
                "Paste the clipboard into the terminal",
                "将剪贴板内容粘贴到终端",
            ),
            Self::SelectAll => ("Select the whole terminal buffer", "选中全部终端缓冲区内容"),
            Self::Find => ("Search the terminal buffer", "搜索终端缓冲区"),
            Self::FindNext => ("Jump to the next match", "跳转到下一个匹配项"),
            Self::Clear => ("Clear the screen and scrollback", "清空屏幕和回滚内容"),
            Self::RevealCwd => (
                "Point the Filer at the shell's directory",
                "让文件管理器定位到 Shell 当前目录",
            ),
            Self::PanelSessions => ("Show or hide the left panel", "显示或隐藏左侧面板"),
            Self::PanelFiler => ("Show or hide the right panel", "显示或隐藏右侧面板"),
            Self::PanelSender => ("Show or hide the bottom panel", "显示或隐藏底部面板"),
            Self::Tab(_) => ("Switch to the selected tab", "切换到对应标签页"),
        }
    }
}

fn read_chord(value: &Value) -> Option<ChordOwned> {
    let object = value.as_object()?;
    let code = object.get("code")?.as_str()?;
    if code.is_empty() {
        return None;
    }
    Some(ChordOwned {
        code: code.chars().take(40).collect(),
        ctrl: object.get("ctrl")?.as_bool()?,
        alt: object.get("alt")?.as_bool()?,
        shift: object.get("shift")?.as_bool()?,
        meta: object.get("meta")?.as_bool()?,
    })
}

#[derive(PartialEq, Eq, serde::Serialize)]
struct ChordOwned {
    code: String,
    ctrl: bool,
    alt: bool,
    shift: bool,
    meta: bool,
}

impl ChordOwned {
    fn matches(&self, key: &Key, physical_key: Option<&Key>, modifiers: Modifiers) -> bool {
        if self.ctrl != modifiers.ctrl
            || self.alt != modifiers.alt
            || self.shift != modifiers.shift
            || self.meta != event_meta(modifiers)
        {
            return false;
        }
        let logical = key_code(key);
        let physical = physical_key.map(key_code);
        if physical == Some(self.code.as_str()) || logical == self.code {
            return true;
        }
        code_character(&self.code).is_some_and(|ch| logical_character(key) == Some(ch))
    }
}

#[cfg(target_os = "macos")]
fn event_meta(modifiers: Modifiers) -> bool {
    modifiers.mac_cmd
}
#[cfg(not(target_os = "macos"))]
fn event_meta(_modifiers: Modifiers) -> bool {
    false
}

/// Resolves a pressed egui key event using a partial persisted shortcut override object.
/// Missing or malformed entries use platform defaults; explicit `null` disables a binding.
pub fn match_native_shortcut(event: &Event, overrides: &Value) -> Option<NativeShortcutCommand> {
    let Event::Key {
        key,
        physical_key,
        pressed: true,
        repeat: false,
        modifiers,
        ..
    } = event
    else {
        return None;
    };
    for (name, command, mac_default, other_default) in COMMANDS {
        let Some(chord) = binding(overrides, name, mac_default, other_default) else {
            continue;
        };
        if chord.matches(key, physical_key.as_ref(), *modifiers) {
            return Some(command);
        }
    }

    let tab_modifiers = if cfg!(target_os = "macos") {
        event_meta(*modifiers) && !modifiers.ctrl && !modifiers.alt && !modifiers.shift
    } else {
        modifiers.alt && !modifiers.ctrl && !modifiers.command && !modifiers.shift
    };
    if tab_modifiers {
        let physical = physical_key.as_ref().map(key_code);
        let number = physical
            .and_then(digit_code)
            .or_else(|| digit_code(key_code(key)));
        if let Some(number) = number {
            return Some(NativeShortcutCommand::Tab(number));
        }
        if let Some(number) = logical_character(key).and_then(digit_char) {
            return Some(NativeShortcutCommand::Tab(number));
        }
    }
    None
}

fn binding(overrides: &Value, name: &str, mac: Chord, other: Chord) -> Option<ChordOwned> {
    match overrides.get(name) {
        Some(Value::Null) => None,
        value => Some(value.and_then(read_chord).unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                mac.into()
            } else {
                other.into()
            }
        })),
    }
}

pub(crate) fn binding_label(overrides: &Value, target: NativeShortcutCommand) -> String {
    COMMANDS
        .into_iter()
        .find(|(_, command, _, _)| *command == target)
        .and_then(|(name, _, mac, other)| binding(overrides, name, mac, other))
        .map_or_else(String::new, |chord| chord.label())
}

pub(crate) fn text_clipboard_shortcut(event: &Event) -> Option<Event> {
    let Event::Key {
        key,
        pressed: true,
        modifiers,
        ..
    } = event
    else {
        return None;
    };
    let command = modifiers.command_only();
    let windows = cfg!(target_os = "windows");
    if *key == Key::Cut
        || (*key == Key::X && command)
        || (windows && *key == Key::Delete && modifiers.shift)
    {
        Some(Event::Cut)
    } else if *key == Key::Copy
        || (*key == Key::C && command)
        || (windows && *key == Key::Insert && modifiers.ctrl)
    {
        Some(Event::Copy)
    } else if *key == Key::Paste
        || (*key == Key::V && command)
        || (windows && *key == Key::Insert && modifiers.shift)
    {
        Some(Event::Paste(String::new()))
    } else {
        None
    }
}

impl ChordOwned {
    fn label(&self) -> String {
        let key = match self.code.as_str() {
            "ArrowLeft" => "←",
            "ArrowRight" => "→",
            "ArrowUp" => "↑",
            "ArrowDown" => "↓",
            "BracketLeft" => "[",
            "BracketRight" => "]",
            "Backslash" => "\\",
            code => code
                .strip_prefix("Key")
                .or_else(|| code.strip_prefix("Digit"))
                .unwrap_or(code),
        };
        let mut label = String::new();
        for (enabled, modifier) in [
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
            (self.meta, "⌘"),
        ] {
            if enabled {
                label.push_str(modifier);
            }
        }
        label.push_str(key);
        label
    }

    fn problem(&self, zh: bool) -> Option<&'static str> {
        let shift_only = self.shift
            && (matches!(
                self.code.as_str(),
                "Insert" | "Delete" | "Home" | "End" | "PageUp" | "PageDown"
            ) || self
                .code
                .strip_prefix('F')
                .is_some_and(|n| n.parse::<u8>().is_ok()));
        if !self.ctrl && !self.alt && !self.meta && !shift_only {
            return Some(if zh {
                "请同时按下修饰键。"
            } else {
                "Hold a modifier to keep ordinary keys available for typing."
            });
        }
        if !self.ctrl
            && !self.shift
            && !self.alt
            && self.meta
            && matches!(self.code.as_str(), "KeyX" | "KeyQ" | "KeyH" | "KeyM")
        {
            return Some(if zh {
                "该组合键由系统保留。"
            } else {
                "The system reserves this shortcut."
            });
        }
        if !self.ctrl
            && !self.shift
            && (if cfg!(target_os = "macos") {
                self.meta && !self.alt
            } else {
                self.alt && !self.meta
            })
            && digit_code(&self.code).is_some()
        {
            return Some(if zh {
                "该组合键用于切换标签页。"
            } else {
                "This shortcut switches to a numbered tab."
            });
        }
        None
    }
}

pub(crate) struct ShortcutDialog {
    draft: Value,
    recording: Option<NativeShortcutCommand>,
    notice: Option<&'static str>,
    list_initialized: bool,
}

impl ShortcutDialog {
    pub(crate) fn new(overrides: &Value) -> Self {
        Self {
            draft: if overrides.is_object() {
                overrides.clone()
            } else {
                serde_json::json!({})
            },
            recording: None,
            notice: None,
            list_initialized: false,
        }
    }

    pub(crate) fn capture(&mut self, ctx: &eframe::egui::Context, zh: bool) {
        let Some(target) = self.recording else {
            return;
        };
        let pressed = ctx.input_mut(|input| {
            let mut pressed = None;
            input.events.retain(|event| match event {
                Event::Key {
                    key,
                    physical_key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                } => {
                    let code = key_code(physical_key.as_ref().unwrap_or(key));
                    let code = if code.is_empty() { key_code(key) } else { code };
                    pressed.get_or_insert((code, *modifiers));
                    false
                }
                Event::Copy
                | Event::Paste(_)
                | Event::PasteImage(_)
                | Event::Cut
                | Event::Text(_)
                | Event::Key { .. } => false,
                _ => true,
            });
            pressed
        });
        let Some((code, modifiers)) = pressed else {
            return;
        };
        if code == "Escape" {
            self.recording = None;
            return;
        }
        if code.is_empty() {
            return;
        }
        let chord = ChordOwned {
            code: code.into(),
            ctrl: modifiers.ctrl,
            alt: modifiers.alt,
            shift: modifiers.shift,
            meta: event_meta(modifiers),
        };
        self.notice = chord.problem(zh);
        if self.notice.is_some() {
            return;
        }
        for (name, command, mac, other) in COMMANDS {
            if command == target {
                self.draft[name] = serde_json::json!(chord);
            } else if binding(&self.draft, name, mac, other).as_ref() == Some(&chord) {
                self.draft[name] = Value::Null;
                self.notice = Some(if zh {
                    "已移除原操作的相同快捷键。"
                } else {
                    "The previous command using this shortcut was unassigned."
                });
            }
        }
        self.recording = None;
    }
}

impl From<Chord> for ChordOwned {
    fn from(chord: Chord) -> Self {
        Self {
            code: chord.code.to_owned(),
            ctrl: chord.ctrl,
            alt: chord.alt,
            shift: chord.shift,
            meta: chord.meta,
        }
    }
}

fn key_code(key: &Key) -> &'static str {
    // Debug names mirror the DOM KeyboardEvent.code vocabulary for the keys
    // represented by egui; physical_key is preferred when available.
    match format!("{key:?}").as_str() {
        "A" => "KeyA",
        "B" => "KeyB",
        "C" => "KeyC",
        "D" => "KeyD",
        "E" => "KeyE",
        "F" => "KeyF",
        "G" => "KeyG",
        "H" => "KeyH",
        "I" => "KeyI",
        "J" => "KeyJ",
        "K" => "KeyK",
        "L" => "KeyL",
        "M" => "KeyM",
        "N" => "KeyN",
        "O" => "KeyO",
        "P" => "KeyP",
        "Q" => "KeyQ",
        "R" => "KeyR",
        "S" => "KeyS",
        "T" => "KeyT",
        "U" => "KeyU",
        "V" => "KeyV",
        "W" => "KeyW",
        "X" => "KeyX",
        "Y" => "KeyY",
        "Z" => "KeyZ",
        "Num0" => "Digit0",
        "Num1" => "Digit1",
        "Num2" => "Digit2",
        "Num3" => "Digit3",
        "Num4" => "Digit4",
        "Num5" => "Digit5",
        "Num6" => "Digit6",
        "Num7" => "Digit7",
        "Num8" => "Digit8",
        "Num9" => "Digit9",
        "ArrowDown" => "ArrowDown",
        "ArrowLeft" => "ArrowLeft",
        "ArrowRight" => "ArrowRight",
        "ArrowUp" => "ArrowUp",
        "OpenBracket" => "BracketLeft",
        "CloseBracket" => "BracketRight",
        "Backslash" => "Backslash",
        "Escape" => "Escape",
        "Tab" => "Tab",
        "Backspace" => "Backspace",
        "Enter" => "Enter",
        "Space" => "Space",
        "Insert" => "Insert",
        "Delete" => "Delete",
        "Home" => "Home",
        "End" => "End",
        "PageUp" => "PageUp",
        "PageDown" => "PageDown",
        "F1" => "F1",
        "F2" => "F2",
        "F3" => "F3",
        "F4" => "F4",
        "F5" => "F5",
        "F6" => "F6",
        "F7" => "F7",
        "F8" => "F8",
        "F9" => "F9",
        "F10" => "F10",
        "F11" => "F11",
        "F12" => "F12",
        "F13" => "F13",
        "F14" => "F14",
        "F15" => "F15",
        "F16" => "F16",
        "F17" => "F17",
        "F18" => "F18",
        "F19" => "F19",
        "F20" => "F20",
        "F21" => "F21",
        "F22" => "F22",
        "F23" => "F23",
        "F24" => "F24",
        "Comma" => "Comma",
        "Period" => "Period",
        "Slash" => "Slash",
        "Semicolon" => "Semicolon",
        "Quote" => "Quote",
        "Backtick" => "Backquote",
        "Minus" => "Minus",
        "Equals" => "Equal",
        _ => "",
    }
}

fn logical_character(key: &Key) -> Option<char> {
    let code = key_code(key);
    code_character(code)
}

fn code_character(code: &str) -> Option<char> {
    if let Some(letter) = code.strip_prefix("Key").filter(|s| s.len() == 1) {
        return letter.chars().next()?.to_ascii_lowercase().into();
    }
    if let Some(digit) = code.strip_prefix("Digit").filter(|s| s.len() == 1) {
        return digit.chars().next();
    }
    None
}

fn digit_code(code: &str) -> Option<u8> {
    let digit = code.strip_prefix("Digit")?.parse::<u8>().ok()?;
    (1..=9).contains(&digit).then_some(digit)
}

fn digit_char(ch: char) -> Option<u8> {
    ch.to_digit(10)
        .filter(|digit| (1..=9).contains(digit))
        .map(|digit| digit as u8)
}
