use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::model::Theme;
use crate::native_layout::LayoutNode;

fn default_layout() -> LayoutNode {
    LayoutNode::leaf("main")
}

/// A scrollback line costs a full row of cells (~20 bytes per column), so the limit is a direct
/// memory budget: 20 000 lines is about 80 MiB in a 200-column window.
pub(crate) const MAX_TERMINAL_SCROLLBACK: usize = 20_000;
/// Lines kept per session by default; about 16 MiB of the worst case above.
pub(crate) const DEFAULT_TERMINAL_SCROLLBACK: usize = 4_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NativePreferences {
    pub panels: PanelVisibility,
    pub panel_docks: PanelDocks,
    pub gutter_mode: String,
    pub language: String,
    pub theme: Theme,
    pub panel_font_size: u8,
    pub buffer_font_size: u8,
    pub panel_font_family: String,
    pub buffer_font_family: String,
    pub buffer_cjk_font_family: String,
    pub terminal_scrollback: usize,
    pub cursor_style: String,
    pub cursor_blink: bool,
    pub suggestions_enabled: bool,
    pub paste_warning: bool,
    pub copy_on_select: bool,
    pub program_clipboard: String,
    pub right_click_action: String,
    pub shortcuts: serde_json::Value,
    #[serde(default = "default_layout")]
    pub layout: LayoutNode,
}

impl Default for NativePreferences {
    fn default() -> Self {
        Self {
            panels: PanelVisibility::default(),
            panel_docks: PanelDocks::default(),
            gutter_mode: "both".into(),
            language: "zh-CN".into(),
            theme: Theme::default(),
            panel_font_size: 13,
            buffer_font_size: 14,
            panel_font_family: String::new(),
            buffer_font_family: String::new(),
            buffer_cjk_font_family: String::new(),
            terminal_scrollback: DEFAULT_TERMINAL_SCROLLBACK,
            cursor_style: "block".into(),
            cursor_blink: true,
            suggestions_enabled: false,
            paste_warning: true,
            copy_on_select: !cfg!(target_os = "macos"),
            program_clipboard: "ask".into(),
            right_click_action: if cfg!(target_os = "macos") {
                "menu".into()
            } else {
                "copyPaste".into()
            },
            shortcuts: serde_json::Value::Object(serde_json::Map::new()),
            layout: default_layout(),
        }
    }
}

impl NativePreferences {
    pub fn load() -> Self {
        std::fs::read(preferences_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = preferences_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, bytes)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelVisibility {
    pub sessions: bool,
    pub filer: bool,
    pub sender: bool,
}

impl Default for PanelVisibility {
    fn default() -> Self {
        Self {
            sessions: true,
            filer: true,
            sender: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelDocks {
    pub left: Vec<String>,
    pub right: Vec<String>,
    pub bottom: Vec<String>,
    #[serde(rename = "leftWidth")]
    pub left_width: f32,
    #[serde(rename = "rightWidth")]
    pub right_width: f32,
    #[serde(rename = "bottomHeight")]
    pub bottom_height: f32,
    pub weights: [f32; 3],
}

impl Default for PanelDocks {
    fn default() -> Self {
        Self {
            left: vec!["sessions".into()],
            right: vec!["filer".into()],
            bottom: vec!["sender".into()],
            left_width: 220.0,
            right_width: 220.0,
            bottom_height: 160.0,
            weights: [1.0; 3],
        }
    }
}

pub(crate) fn load_filer_open_with() -> Vec<PathBuf> {
    let mut apps: Vec<PathBuf> = std::fs::read(preferences_path().with_file_name("filer-open-with.json"))
        .ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
    apps.truncate(6);
    apps
}

pub(crate) fn save_filer_open_with(apps: &[PathBuf]) -> std::io::Result<()> {
    let path = preferences_path().with_file_name("filer-open-with.json");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec(apps).map_err(std::io::Error::other)?;
    std::fs::write(path, bytes)
}

fn preferences_path() -> PathBuf {
    let path = crate::store::portable_data_dir().unwrap_or_else(|| {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("EdgeTerm")
    });
    path.join("settings.json")
}

impl NativePreferences {
    /// Clamps the stored or edited scrollback limit to the supported maximum.
    pub(crate) fn scrollback_limit(&self) -> usize {
        self.terminal_scrollback.min(MAX_TERMINAL_SCROLLBACK)
    }
}
