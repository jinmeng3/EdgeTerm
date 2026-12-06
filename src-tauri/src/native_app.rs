const SESSION_EVENT_BUDGET: usize = 256;
const SESSION_OUTPUT_BYTE_BUDGET: usize = 1024 * 1024;
const IDLE_POLL_INTERVAL: Duration = Duration::from_secs(1);
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, SendError, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use egui_xterm::{ChannelInput, CursorShape, Osc52ReadPolicy, TerminalConfig, TerminalRuntime};
use tokio::sync::mpsc as tokio_mpsc;

use crate::fs_local;
use crate::model::{
    AuthPrompt, DirListing, FileEntry, OpenSessionOutcome, SessionInfo, SessionProfile, Theme,
};
use crate::native_file_service::{self, TransferDirection};
use crate::native_filer::{self, NativeFilerAction, NativeFilerPanel};
use crate::native_layout::{LayoutNode, Side};
use crate::native_preferences::NativePreferences;
use crate::native_sender::{NativeSenderAction, NativeSenderPanel};
use crate::native_services::{self, AppState};
use crate::native_sessions::{NativeSessionAction, NativeSessionPanel};
use crate::native_settings_panel::{NativeSettingsPanel, SettingsAction};
use crate::native_theme::{apply_visuals, palette, terminal_theme};
use crate::native_tmux::TmuxWorkspace;
use crate::native_update::{self, UpdateCheck};
use crate::native_update_panel::{NativeUpdatePanel, UpdateAction, UpdateOperation};
use crate::native_zmodem::{NativeZmodemAction, ZmodemBridge};
use crate::remote_edit::RemoteEditEvent;
use crate::session::{SessionCommand, SessionEvent};
use crate::store::{Store, WindowGeometry};

pub(crate) fn import_modal_width(content_width: f32) -> f32 {
    (content_width - 40.0).clamp(1.0, 620.0)
}

pub(crate) fn app_modal_width(content_width: f32, max_width: f32) -> f32 {
    (content_width - 40.0).clamp(1.0, max_width)
}

#[path = "native_command.rs"]
pub(crate) mod command;
#[path = "native_completion.rs"]
mod completion;
#[path = "native_docks.rs"]
mod docks;
#[path = "native_filer_jobs.rs"]
mod filer_jobs;
#[path = "native_ftp_workspace.rs"]
mod ftp_workspace;
#[path = "native_terminal.rs"]
pub(crate) mod terminal;
#[path = "native_titlebar.rs"]
pub(crate) mod titlebar;
#[path = "native_transfer.rs"]
mod transfer;
#[path = "native_workspace.rs"]
mod workspace;

use transfer::{XmodemRequest, XmodemTransfer, XmodemWriteResult};

struct FilerLoadResult {
    request: u64,
    quiet: bool,
    result: crate::error::Result<DirListing>,
}

enum FilerAuxResult {
    OpenedWith(PathBuf),
    DirectorySizes {
        session_id: String,
        directory: String,
        request: u64,
        name: String,
        result: crate::error::Result<HashMap<String, u64>>,
    },
}

enum FileOpener {
    Default,
    Application(PathBuf),
    #[cfg(windows)]
    SystemChooser,
}

impl FileOpener {
    fn open(&self, path: &Path) -> std::io::Result<()> {
        match self {
            Self::Default => open::that(path),
            #[cfg(windows)]
            Self::SystemChooser => Command::new("rundll32.exe")
                .arg("shell32.dll,OpenAs_RunDLL")
                .arg(path)
                .spawn()
                .map(|_| ()),
            Self::Application(application) => {
                #[cfg(target_os = "macos")]
                let mut command = Command::new("open");
                #[cfg(not(target_os = "macos"))]
                let mut command = Command::new(application);
                #[cfg(target_os = "macos")]
                command.arg("-a").arg(application);
                command.arg(path).spawn().map(|_| ())
            }
        }
    }
}

struct FilerDownloadConfirmation {
    session_id: String,
    files: Vec<(String, String, bool)>,
    message: String,
    merge: bool,
}

struct ZmodemWriteResult {
    id: String,
    written: usize,
    result: Result<(), String>,
}

struct ZmodemOffer {
    id: String,
    name: String,
    size: u64,
}

struct RemoteDragSource {
    session_id: String,
    remote_path: String,
    is_dir: bool,
    ended: bool,
    pending_writes: usize,
    expires_at: Option<Instant>,
}

struct RemoteDragResult {
    drag_id: String,
    token: String,
    error: Option<String>,
}

enum NativeUpdateResult {
    Checked(Result<UpdateCheck, String>),
    Applied(Result<(), String>),
}

enum FilerOperation {
    CreateFile(String),
    CreateFolder(String),
    Rename(String, String),
    Remove(String, bool),
}

/// Channel endpoints for connecting a terminal service to the native shell.
pub struct TerminalChannels {
    output_tx: Sender<Vec<u8>>,
    input_rx: Receiver<Vec<u8>>,
}

impl TerminalChannels {
    pub fn send_output(&self, bytes: Vec<u8>) -> Result<(), SendError<Vec<u8>>> {
        self.output_tx.send(bytes)
    }

    pub fn try_recv_input(&self) -> Result<Vec<u8>, TryRecvError> {
        self.input_rx.try_recv()
    }
}

pub fn terminal_channel_pair() -> (ChannelInput, TerminalChannels) {
    let (output_tx, input_rx, terminal_input) = ChannelInput::duplex_pair();
    (
        terminal_input,
        TerminalChannels {
            output_tx,
            input_rx,
        },
    )
}

struct NativeTerminal {
    runtime: TerminalRuntime<ChannelInput>,
    channels: TerminalChannels,
    info: SessionInfo,
    profile: SessionProfile,
    tab_number: usize,
    tab_ordinal: usize,
    activity: command::CommandActivity,
    tmux: TmuxWorkspace,
    interaction: terminal::TerminalInteraction,
    decoder: Option<encoding_rs::Decoder>,
    connection: Connection,
    events: Option<tokio_mpsc::UnboundedReceiver<SessionEvent>>,
    output_budget: std::sync::Arc<crate::session::OutputBudget>,
    files: Option<Box<ftp_workspace::FtpWorkspace>>,
    status: String,
    grid_size: (u16, u16),
    config: TerminalConfig,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Connection {
    Connecting,
    Connected,
    Closed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NoticeLevel {
    Connection,
    Success,
    Failure,
}

impl NoticeLevel {
    fn display_duration(self) -> Duration {
        match self {
            Self::Connection | Self::Success => Duration::from_secs(3),
            Self::Failure => Duration::from_secs(5),
        }
    }
}

pub(crate) struct NativeNotice {
    level: NoticeLevel,
    text: String,
}
impl NativeNotice {
    pub(crate) fn connection(text: impl Into<String>) -> Self {
        Self {
            level: NoticeLevel::Connection,
            text: text.into(),
        }
    }

    pub(crate) fn success(text: impl Into<String>) -> Self {
        Self {
            level: NoticeLevel::Success,
            text: text.into(),
        }
    }

    pub(crate) fn failure(text: impl Into<String>) -> Self {
        Self {
            level: NoticeLevel::Failure,
            text: text.into(),
        }
    }
}

struct OpenResult {
    id: String,
    result: crate::error::Result<OpenSessionOutcome>,
}

struct CwdQueryResult {
    id: String,
    result: crate::error::Result<String>,
}

pub struct NativeApp {
    ui_ctx: egui::Context,
    event_source_cursor: usize,
    state: Arc<AppState>,
    runtime: tokio::runtime::Runtime,
    remote_edit_tx: tokio_mpsc::UnboundedSender<RemoteEditEvent>,
    remote_edit_rx: tokio_mpsc::UnboundedReceiver<RemoteEditEvent>,
    open_tx: Sender<OpenResult>,
    open_rx: Receiver<OpenResult>,
    profiles: Vec<SessionProfile>,
    serial_ports: Vec<crate::model::SerialPortDesc>,
    profile_panel: NativeSessionPanel,
    terminals: HashMap<String, NativeTerminal>,
    app_icon: Option<egui::TextureHandle>,
    save_session_profile: Option<SessionProfile>,
    terminal_order: Vec<String>,
    active: Option<String>,
    layout: LayoutNode,
    active_pane: String,
    pane_active: HashMap<String, String>,
    pane_tabs: HashMap<String, Vec<String>>,
    notice: Option<NativeNotice>,
    host_key_changes: VecDeque<(String, crate::model::HostKeyChange)>,
    auth_prompts: VecDeque<(AuthPrompt, Vec<String>)>,
    preferences: NativePreferences,
    dock_interaction: docks::DockInteraction,
    shortcut_dialog: Option<crate::native_shortcuts::ShortcutDialog>,
    settings_draft: Option<NativePreferences>,
    menu_dialog: Option<MenuDialog>,
    close_prompt: Option<ClosePrompt>,
    quit_confirmed: bool,
    filer_panel: NativeFilerPanel,
    filer_tx: Sender<FilerLoadResult>,
    filer_rx: Receiver<FilerLoadResult>,
    filer_jobs: filer_jobs::FilerJobs,
    filer_target: Option<String>,
    filer_connection: Option<Connection>,
    filer_request: u64,
    filer_paths: HashMap<Option<String>, String>,
    filer_path: String,
    filer_listing: Option<DirListing>,
    filer_loading: bool,
    filer_aux_tx: Sender<FilerAuxResult>,
    filer_aux_rx: Receiver<FilerAuxResult>,
    filer_open_with: Vec<PathBuf>,
    filer_directory_sizes: HashMap<String, HashMap<String, native_filer::CachedDirectorySize>>,
    filer_size_pending: HashMap<String, u64>,
    filer_size_result: Option<(String, bool, u64)>,
    sender_panel: NativeSenderPanel,
    sender_runs: HashMap<String, command::SenderRun>,
    upload_dialog: Option<String>,
    confirm_remove: Option<(String, bool)>,
    confirm_download: Option<FilerDownloadConfirmation>,
    pending_app_import: Option<crate::model::AppData>,
    pending_ssh_import: Option<(
        crate::ssh_config::SshConfigPreview,
        Vec<bool>,
        bool,
        bool,
        Option<String>,
    )>,
    import_settings: bool,
    import_credential_ack: bool,
    app_import_cancel_focus: bool,
    ssh_import_cancel_focus: bool,
    remote_drag_tx: Sender<crate::native_drag::RemoteDragEvent>,
    remote_drag_rx: Receiver<crate::native_drag::RemoteDragEvent>,
    remote_drag_done_tx: Sender<RemoteDragResult>,
    remote_drag_done_rx: Receiver<RemoteDragResult>,
    remote_drag_sources: HashMap<String, RemoteDragSource>,
    cwd_tx: Sender<CwdQueryResult>,
    cwd_rx: Receiver<CwdQueryResult>,
    saved_window_geometry: Option<WindowGeometry>,
    pending_window_geometry: Option<WindowGeometry>,
    window_geometry_changed_at: Option<Instant>,
    window_geometry_pending_since: Option<Instant>,
    update_tx: Sender<NativeUpdateResult>,
    update_rx: Receiver<NativeUpdateResult>,
    update_panel: NativeUpdatePanel,
    show_updates: bool,
    update_check: Option<UpdateCheck>,
    update_operation: UpdateOperation,
    update_error: Option<String>,
    close_after_update: bool,
    ready_drag: Option<(PathBuf, bool)>,
    zmodem: HashMap<String, ZmodemBridge>,
    zmodem_timeout: HashMap<String, Instant>,
    zmodem_tx: Sender<ZmodemWriteResult>,
    zmodem_rx: Receiver<ZmodemWriteResult>,
    zmodem_offer: VecDeque<ZmodemOffer>,
    zmodem_progress: HashMap<String, (String, u64, u64)>,
    xmodem: HashMap<String, XmodemTransfer>,
    xmodem_tx: Sender<XmodemWriteResult>,
    xmodem_rx: Receiver<XmodemWriteResult>,
}

impl NativeApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let preferences = NativePreferences::load();
        crate::native_fonts::apply(&cc.egui_ctx, &preferences);
        apply_visuals(&cc.egui_ctx, preferences.theme, preferences.panel_font_size);
        let (remote_edit_tx, remote_edit_rx) = tokio_mpsc::unbounded_channel();
        let (open_tx, open_rx) = std::sync::mpsc::channel();
        let (filer_tx, filer_rx) = std::sync::mpsc::channel();
        let (filer_aux_tx, filer_aux_rx) = std::sync::mpsc::channel();
        let (zmodem_tx, zmodem_rx) = std::sync::mpsc::channel();
        let (xmodem_tx, xmodem_rx) = std::sync::mpsc::channel();
        let (remote_drag_tx, remote_drag_rx) = std::sync::mpsc::channel();
        let (remote_drag_done_tx, remote_drag_done_rx) = std::sync::mpsc::channel();
        let (update_tx, update_rx) = std::sync::mpsc::channel();
        let (cwd_tx, cwd_rx) = std::sync::mpsc::channel();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("create Tokio runtime");
        let state = Arc::new(AppState {
            sessions: Default::default(),
            store: Store::load(),
            remote_edits: Default::default(),
            auth_prompts: Default::default(),
        });
        let profiles = state.store.list();
        let serial_ports = crate::session::serial::list_ports().unwrap_or_default();
        let layout = preferences.layout.clone();
        let pane_ids = layout.pane_ids();
        let active_pane = pane_ids.first().cloned().unwrap_or_else(|| "main".into());
        let pane_tabs = pane_ids
            .into_iter()
            .map(|pane_id| (pane_id, Vec::new()))
            .collect();
        let pane_active = HashMap::new();
        let saved_window_geometry = crate::store::startup_window();
        let mut app = Self {
            ui_ctx: cc.egui_ctx.clone(),
            event_source_cursor: 0,
            state,
            runtime,
            remote_edit_tx,
            remote_edit_rx,
            open_tx,
            open_rx,
            profiles,
            serial_ports,
            profile_panel: NativeSessionPanel::default(),
            terminals: HashMap::new(),
            app_icon: eframe::icon_data::from_png_bytes(include_bytes!("../icons/128x128@2x.png"))
                .ok()
                .map(|icon| {
                    cc.egui_ctx.load_texture(
                        "EdgeTerm icon",
                        egui::ColorImage::from_rgba_unmultiplied(
                            [icon.width as usize, icon.height as usize],
                            &icon.rgba,
                        ),
                        egui::TextureOptions::LINEAR,
                    )
                }),
            save_session_profile: None,
            terminal_order: Vec::new(),
            active: None,
            layout,
            active_pane,
            pane_tabs,
            pane_active,
            notice: None,
            host_key_changes: Default::default(),
            auth_prompts: VecDeque::new(),
            preferences,
            shortcut_dialog: None,
            settings_draft: None,
            menu_dialog: None,
            close_prompt: None,
            quit_confirmed: false,
            filer_panel: NativeFilerPanel::default(),
            filer_tx,
            filer_rx,
            filer_jobs: filer_jobs::FilerJobs::default(),
            filer_target: None,
            filer_connection: None,
            filer_request: 0,
            filer_paths: HashMap::new(),
            filer_path: crate::fs_local::home(),
            filer_listing: None,
            filer_loading: false,
            filer_aux_tx,
            filer_aux_rx,
            filer_open_with: crate::native_preferences::load_filer_open_with(),
            filer_directory_sizes: HashMap::new(),
            filer_size_pending: HashMap::new(),
            filer_size_result: None,
            sender_panel: NativeSenderPanel::new(),
            sender_runs: HashMap::new(),
            dock_interaction: Default::default(),
            confirm_remove: None,
            confirm_download: None,
            upload_dialog: None,
            pending_app_import: None,
            import_settings: false,
            import_credential_ack: false,
            app_import_cancel_focus: false,
            ssh_import_cancel_focus: false,
            remote_drag_tx,
            remote_drag_rx,
            remote_drag_done_tx,
            remote_drag_done_rx,
            cwd_tx,
            cwd_rx,
            saved_window_geometry,
            pending_window_geometry: None,
            window_geometry_changed_at: None,
            window_geometry_pending_since: None,
            remote_drag_sources: HashMap::new(),
            update_tx,
            update_rx,
            update_panel: NativeUpdatePanel::default(),
            show_updates: false,
            update_check: None,
            update_operation: UpdateOperation::Idle,
            update_error: None,
            close_after_update: false,
            ready_drag: None,
            pending_ssh_import: None,
            zmodem: HashMap::new(),
            zmodem_timeout: HashMap::new(),
            zmodem_tx,
            zmodem_rx,
            zmodem_offer: VecDeque::new(),
            zmodem_progress: HashMap::new(),
            xmodem: HashMap::new(),
            xmodem_tx,
            xmodem_rx,
        };
        app.request_filer_listing(None, true);
        app
    }

    fn terminal_config(&self) -> TerminalConfig {
        let mut config = TerminalConfig::default();
        config.font_size = f32::from(self.preferences.buffer_font_size);
        config.line_height_scale = 1.2;
        config.lcd_subpixel = cfg!(windows);
        config.scrollback_limit = self.preferences.terminal_scrollback;
        config.cursor_shape = match self.preferences.cursor_style.as_str() {
            "underline" => CursorShape::Underline,
            "bar" => CursorShape::Bar,
            _ => CursorShape::Block,
        };
        config.cursor_blink = self.preferences.cursor_blink;
        config.copy_on_ctrl_c_when_selected = self.preferences.copy_on_select;
        config.copy_behavior = if self.preferences.copy_on_select {
            egui_xterm::CopyBehavior::CopyIfSelectionElseSendEtx
        } else {
            egui_xterm::CopyBehavior::AlwaysSendEtx
        };
        config.osc52_write_enabled = self.preferences.program_clipboard == "allow";
        config.osc52_read_policy = Osc52ReadPolicy::Deny;
        config.theme = terminal_theme(self.preferences.theme);
        config
    }

    fn refresh_profiles(&mut self) {
        self.profiles = self.state.store.list();
    }

    fn save_layout(&mut self) {
        self.preferences.layout = self.layout.clone();
        if let Err(error) = self.preferences.save() {
            self.notice = Some(NativeNotice {
                level: NoticeLevel::Failure,
                text: format!("Could not save pane layout: {error}"),
            });
        }
    }

    fn split_active_pane(&mut self, side: Side) {
        let profile = if let Some(session) = self
            .active
            .as_ref()
            .and_then(|id| self.terminals.get_mut(id))
        {
            if session.tmux.split(matches!(side, Side::Left | Side::Right)) {
                return;
            }
            Some(session.profile.clone())
        } else {
            None
        };
        let pane_id = self.active_pane.clone();
        let new_pane_id = uuid::Uuid::new_v4().to_string();
        self.layout = self.layout.split_pane(&pane_id, side, new_pane_id.clone());
        self.pane_tabs.insert(new_pane_id.clone(), Vec::new());
        self.pane_active.remove(&new_pane_id);
        self.active_pane = new_pane_id.clone();
        self.active = None;
        self.save_layout();
        if let Some(profile) = profile {
            self.open_profile_by_data(profile, new_pane_id);
        }
    }

    fn activate_pane(&mut self, pane_id: &str) {
        if !self.layout.pane_ids().iter().any(|id| id == pane_id) {
            return;
        }
        self.active_pane = pane_id.to_owned();
        self.active = self
            .pane_active
            .get(pane_id)
            .filter(|id| self.terminals.contains_key(*id))
            .cloned();
    }

    fn activate_session(&mut self, session_id: &str) {
        if let Some((pane_id, _)) = self
            .pane_tabs
            .iter()
            .find(|(_, tabs)| tabs.iter().any(|id| id == session_id))
        {
            self.active_pane = pane_id.clone();
            self.pane_active
                .insert(pane_id.clone(), session_id.to_owned());
            self.active = Some(session_id.to_owned());
        }
    }

    fn load_filer_path(&mut self, path: String) {
        if !self.filer_is_offline() {
            self.filer_jobs
                .clear_error(self.filer_target.as_deref().unwrap_or_default());
            self.request_filer_listing(Some(path), false);
        }
    }

    fn request_filer_listing(&mut self, path: Option<String>, fallback_home: bool) {
        self.spawn_filer_listing(path, fallback_home, false);
    }

    fn refresh_filer_after_work(&mut self) {
        if !self.filer_is_offline() && !self.filer_loading && !self.filer_path.is_empty() {
            self.spawn_filer_listing(Some(self.filer_path.clone()), false, true);
        }
    }

    fn spawn_filer_listing(&mut self, path: Option<String>, fallback_home: bool, quiet: bool) {
        self.filer_request += 1;
        self.filer_loading = true;
        let request = self.filer_request;
        let target = self.filer_target.clone();
        let state = Arc::clone(&self.state);
        let sender = self.filer_tx.clone();
        self.runtime.spawn(async move {
            let result = async {
                if let Some(path) = path {
                    let result = native_file_service::list(&state, target.as_deref(), &path).await;
                    if result.is_ok() || !fallback_home {
                        return result;
                    }
                }
                let home = native_file_service::home(&state, target.as_deref()).await?;
                native_file_service::list(&state, target.as_deref(), &home).await
            }
            .await;
            let _ = sender.send(FilerLoadResult {
                request,
                quiet,
                result,
            });
        });
    }

    fn filer_is_offline(&self) -> bool {
        self.filer_connection
            .is_some_and(|connection| connection != Connection::Connected)
    }

    fn filer_accepts_drop(&self) -> bool {
        !self.filer_is_offline()
            && !self.filer_loading
            && !self
                .filer_jobs
                .busy(self.filer_target.as_deref().unwrap_or_default())
            && self.filer_listing.is_some()
            && self.filer_path != "This PC"
    }

    fn sync_filer_target(&mut self) {
        let source = self
            .active
            .as_ref()
            .and_then(|id| self.terminals.get(id))
            .filter(|terminal| {
                terminal.info.kind == crate::model::SessionKind::Ssh
                    && terminal.info.supports_remote_files
            });
        let target = source.map(|terminal| terminal.info.id.as_str());
        let connection = source.map(|terminal| terminal.connection);
        if target == self.filer_target.as_deref() && connection == self.filer_connection {
            return;
        }
        self.filer_jobs
            .cancel_stage(self.filer_target.as_deref().unwrap_or_default());
        self.filer_target = target.map(str::to_owned);
        self.filer_connection = connection;
        self.filer_path.clear();
        self.filer_listing = None;
        self.filer_size_result = None;
        self.confirm_remove = None;
        self.confirm_download = None;
        self.upload_dialog = None;
        if let Some((path, _)) = self.ready_drag.take() {
            if let Err(error) = fs_local::remove_drag_staging(&path) {
                eprintln!("EdgeTerm: could not remove stale drag staging: {error}");
            }
        }
        if self.filer_is_offline() {
            self.filer_request += 1;
            self.filer_loading = false;
        } else {
            let last = self.filer_paths.get(&self.filer_target).cloned();
            self.request_filer_listing(last, true);
        }
    }

    fn open_profile(&mut self, profile_id: String) {
        let Some(profile) = self.profiles.iter().find(|p| p.id == profile_id).cloned() else {
            self.notice = Some(NativeNotice {
                level: NoticeLevel::Failure,
                text: "Saved profile no longer exists".into(),
            });
            return;
        };
        let profile_name = profile.name.clone();
        self.open_profile_by_data(profile, self.active_pane.clone());
        self.notice = Some(NativeNotice {
            level: NoticeLevel::Connection,
            text: format!("Connecting to {}…", profile_name),
        });
    }

    fn apply_action(&mut self, action: NativeSessionAction) {
        if matches!(&action, NativeSessionAction::RefreshSerialPorts) {
            match crate::session::serial::list_ports() {
                Ok(ports) => {
                    self.notice = Some(NativeNotice {
                        level: NoticeLevel::Success,
                        text: format!("Found {} serial ports", ports.len()),
                    });
                    self.serial_ports = ports;
                }
                Err(error) => {
                    self.notice = Some(NativeNotice {
                        level: NoticeLevel::Failure,
                        text: format!("Could not list serial ports: {error}"),
                    })
                }
            }
            return;
        }
        let result = match action {
            NativeSessionAction::Open { profile_id } => {
                self.open_profile(profile_id);
                return;
            }
            NativeSessionAction::CreateAndConnect(profile) => {
                match self.state.store.save(profile) {
                    Ok(saved) => {
                        self.profile_panel.close_editor();
                        let name = saved.name.clone();
                        self.refresh_profiles();
                        self.open_profile_by_data(saved, self.active_pane.clone());
                        self.notice = Some(NativeNotice {
                            level: NoticeLevel::Connection,
                            text: format!("Connecting to {name}…"),
                        });
                    }
                    Err(error) => {
                        self.profile_panel.set_editor_error(error.to_string());
                        self.notice = Some(NativeNotice {
                            level: NoticeLevel::Failure,
                            text: format!("Profile operation failed: {error}"),
                        });
                    }
                }
                return;
            }
            NativeSessionAction::Connect(profile) => {
                self.open_profile_by_data(profile, self.active_pane.clone());
                return;
            }
            NativeSessionAction::Create(profile) | NativeSessionAction::Update(profile) => {
                match self.state.store.save(profile) {
                    Ok(_) => {
                        self.profile_panel.close_editor();
                        self.refresh_profiles();
                        self.notice = Some(NativeNotice {
                            level: NoticeLevel::Success,
                            text: "Session data saved".into(),
                        });
                    }
                    Err(error) => {
                        self.profile_panel.set_editor_error(error.to_string());
                        self.notice = Some(NativeNotice {
                            level: NoticeLevel::Failure,
                            text: format!("Profile operation failed: {error}"),
                        });
                    }
                }
                return;
            }
            NativeSessionAction::Delete { profile_id } => self.state.store.delete(&profile_id),
            NativeSessionAction::Duplicate { profile_id } => {
                self.state.store.duplicate(&profile_id).map(|_| ())
            }
            NativeSessionAction::SaveGroup(group) => self.state.store.save_group(group).map(|_| ()),
            NativeSessionAction::DeleteGroup { group_id } => {
                self.state.store.delete_group(&group_id)
            }
            NativeSessionAction::ImportOpenSshConfig => {
                self.choose_ssh_config_import();
                return;
            }
            NativeSessionAction::RefreshSerialPorts => unreachable!(),
        };
        match result {
            Ok(()) => {
                self.refresh_profiles();
                self.notice = Some(NativeNotice {
                    level: NoticeLevel::Success,
                    text: "Session data saved".into(),
                });
            }
            Err(error) => {
                self.notice = Some(NativeNotice {
                    level: NoticeLevel::Failure,
                    text: format!("Profile operation failed: {error}"),
                })
            }
        }
    }

    fn apply_sender_action(&mut self, action: NativeSenderAction) {
        let result = match action {
            NativeSenderAction::Send {
                session_ids,
                text,
                ending,
                repeat,
            } => {
                self.start_sender_run(session_ids, text, ending, repeat);
                return;
            }
            NativeSenderAction::Stop => {
                self.sender_runs.clear();
                return;
            }
            NativeSenderAction::Save(command) | NativeSenderAction::Update(command) => {
                self.state.store.save_sender_command(command).map(|_| ())
            }
            NativeSenderAction::Delete { id } => self.state.store.delete_sender_command(&id),
        };
        match result {
            Ok(()) => {
                self.notice = Some(NativeNotice {
                    level: NoticeLevel::Success,
                    text: "Sender action completed".into(),
                })
            }
            Err(error) => {
                self.notice = Some(NativeNotice {
                    level: NoticeLevel::Failure,
                    text: format!("Sender action failed: {error}"),
                })
            }
        }
    }

    fn send_terminal_input(
        &mut self,
        id: &str,
        target: command::SenderTarget,
        text: &str,
    ) -> crate::error::Result<()> {
        if self.xmodem.contains_key(id) || self.zmodem.get(id).is_some_and(ZmodemBridge::is_active)
        {
            return Err(crate::error::AppError::new(
                "A terminal file transfer is in progress",
            ));
        }
        let session = self
            .terminals
            .get_mut(id)
            .filter(|session| session.connection == Connection::Connected)
            .ok_or_else(|| crate::error::AppError::new("The target session is disconnected"))?;
        match target {
            command::SenderTarget::Tmux(pane) => {
                session.tmux.send_target_input(pane, text.as_bytes())
            }
            command::SenderTarget::Shell if !session.tmux.is_active() => {
                self.state.sessions.write_text(id, text)
            }
            command::SenderTarget::Shell => Err(crate::error::AppError::new(
                "The target session has entered tmux",
            )),
        }
    }

    fn start_new_session(&mut self) {
        self.preferences.panels.sessions = true;
        self.profile_panel.start_new_ssh_profile();
        if let Err(error) = self.preferences.save() {
            self.notice = Some(NativeNotice {
                level: NoticeLevel::Failure,
                text: format!("Could not save panel layout: {error}"),
            });
        }
    }

    fn search_active_terminal(&mut self, next: bool) {
        if let Some(session) = self
            .active
            .as_ref()
            .and_then(|id| self.terminals.get_mut(id))
        {
            if !session.tmux.find(next) && session.files.is_none() {
                session
                    .interaction
                    .search
                    .request(session.runtime.terminal(), next);
            }
        }
    }

    fn clear_active_terminal(&mut self) {
        if let Some(session) = self
            .active
            .as_ref()
            .and_then(|id| self.terminals.get_mut(id))
        {
            if !session.tmux.clear() {
                let _ = session
                    .channels
                    .send_output(b"\x1b[3J\x1b[H\x1b[2J".to_vec());
            }
        }
    }

    fn cycle_session(&mut self, direction: i32) {
        if self
            .active
            .as_ref()
            .and_then(|id| self.terminals.get_mut(id))
            .is_some_and(|session| session.tmux.switch_window(direction))
        {
            return;
        }
        let tabs = self
            .pane_tabs
            .get(&self.active_pane)
            .map_or(&[][..], Vec::as_slice);
        if tabs.is_empty() {
            return;
        }
        let current = self
            .active
            .as_ref()
            .and_then(|id| tabs.iter().position(|tab| tab == id))
            .unwrap_or(0);
        let next = (current as i32 + direction).rem_euclid(tabs.len() as i32) as usize;
        let id = tabs[next].clone();
        self.activate_session(&id);
    }

    fn reveal_active_cwd(&mut self) {
        let Some(id) = self.active.clone() else {
            return;
        };
        if self
            .terminals
            .get_mut(&id)
            .is_some_and(|session| session.tmux.request_cwd())
        {
            return;
        }
        let cwd = self.terminals.get(&id).and_then(|session| {
            session
                .runtime
                .terminal()
                .cwd()
                .map(|path| (path.to_owned(), session.info.supports_remote_files))
        });
        if let Some((path, supports_remote_files)) = cwd {
            self.reveal_cwd(&id, path, supports_remote_files);
            if let Err(error) = self.preferences.save() {
                self.notice = Some(NativeNotice {
                    level: NoticeLevel::Failure,
                    text: format!("Could not save panel layout: {error}"),
                });
            }
        } else {
            let state = self.state.clone();
            let sender = self.cwd_tx.clone();
            self.runtime.spawn(async move {
                let result = state.sessions.query_cwd(&id).await;
                let _ = sender.send(CwdQueryResult { id, result });
            });
        }
    }
    fn export_app_data(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title(if self.preferences.language.starts_with("zh") {
                "导出 EdgeTerm 数据"
            } else {
                "Export EdgeTerm Data"
            })
            .add_filter("EdgeTerm data (*.edgeterm)", &["edgeterm"])
            .set_directory(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
            .set_file_name("EdgeTerm.edgeterm")
            .save_file()
        else {
            return;
        };
        let settings = match serde_json::to_value(&self.preferences) {
            Ok(settings) => settings,
            Err(error) => {
                self.notice = Some(NativeNotice {
                    level: NoticeLevel::Failure,
                    text: format!("Could not serialize preferences: {error}"),
                });
                return;
            }
        };
        let exported_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|time| time.as_secs().to_string())
            .unwrap_or_else(|_| "0".to_owned());
        match native_services::export_app_data(
            &self.state,
            &path.to_string_lossy(),
            settings,
            exported_at,
        ) {
            Ok(summary) => {
                self.notice = Some(NativeNotice {
                    level: NoticeLevel::Success,
                    text: format!(
                        "Exported {} profiles, {} groups and {} Sender commands",
                        summary.profiles, summary.groups, summary.sender_commands
                    ),
                });
            }
            Err(error) => {
                self.notice = Some(NativeNotice {
                    level: NoticeLevel::Failure,
                    text: format!("Could not export data: {error}"),
                })
            }
        }
    }

    fn choose_app_data_import(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title(if self.preferences.language.starts_with("zh") {
                "导入 EdgeTerm 数据"
            } else {
                "Import EdgeTerm Data"
            })
            .add_filter("EdgeTerm data (*.edgeterm)", &["edgeterm"])
            .set_directory(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
            .pick_file()
        else {
            return;
        };
        match native_services::read_app_data(&path.to_string_lossy()) {
            Ok(data) => {
                self.pending_app_import = Some(data);
                self.import_settings = false;
                self.import_credential_ack = false;
                self.app_import_cancel_focus = true;
            }
            Err(error) => {
                self.notice = Some(NativeNotice {
                    level: NoticeLevel::Failure,
                    text: format!("Could not read data file: {error}"),
                })
            }
        }
    }
    fn choose_ssh_config_import(&mut self) {
        let context = crate::ssh_config::Context::from_environment();
        let default_path = context.default_config_path();
        let Some(path) = rfd::FileDialog::new()
            .set_title(if self.preferences.language.starts_with("zh") {
                "导入 OpenSSH 配置"
            } else {
                "Import OpenSSH Config"
            })
            .add_filter("OpenSSH config", &["config"])
            .set_directory(
                default_path
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new(".")),
            )
            .pick_file()
        else {
            return;
        };
        match crate::ssh_config::preview(&self.state.store, &path, &context) {
            Ok(preview) => {
                let selected = vec![true; preview.entries.len()];
                self.pending_ssh_import = Some((preview, selected, true, true, None));
                self.ssh_import_cancel_focus = true;
            }
            Err(error) => {
                self.notice = Some(NativeNotice {
                    level: NoticeLevel::Failure,
                    text: format!("Could not read SSH config: {error}"),
                })
            }
        }
    }

    fn apply_ssh_config_import(&mut self) {
        let Some((preview, selected, include_new, include_existing, group_id)) =
            self.pending_ssh_import.take()
        else {
            return;
        };
        let aliases = preview
            .entries
            .iter()
            .zip(selected)
            .filter_map(|(entry, selected)| {
                (selected
                    && if entry.existing_id.is_some() {
                        include_existing
                    } else {
                        include_new
                    })
                .then(|| entry.alias.clone())
            })
            .collect::<Vec<_>>();
        let context = crate::ssh_config::Context::from_environment();
        let result = crate::ssh_config::parse_file(std::path::Path::new(&preview.path), &context)
            .and_then(|entries| {
                crate::ssh_config::import(
                    &self.state.store,
                    &entries,
                    &aliases,
                    group_id,
                    &context,
                    include_new,
                    include_existing,
                )
            });
        match result {
            Ok(summary) => {
                self.refresh_profiles();
                let warning = summary.warnings.first().map(String::as_str).unwrap_or("");
                self.notice = Some(NativeNotice {
                    level: NoticeLevel::Success,
                    text: format!(
                        "Imported {} SSH profiles, updated {}, added {} jump hosts{}{}",
                        summary.added,
                        summary.updated,
                        summary.jump_hosts,
                        if warning.is_empty() { "" } else { ": " },
                        warning
                    ),
                });
            }
            Err(error) => {
                self.notice = Some(NativeNotice {
                    level: NoticeLevel::Failure,
                    text: format!("Could not import SSH config: {error}"),
                })
            }
        }
    }

    fn apply_app_data_import(&mut self, ctx: &egui::Context, import_settings: bool) {
        let Some(data) = self.pending_app_import.take() else {
            return;
        };
        let imported_preferences = import_settings
            .then(|| data.settings.as_ref())
            .flatten()
            .map(|settings| serde_json::from_value::<NativePreferences>(settings.clone()));
        let has_settings = data.settings.is_some();
        self.import_settings = false;
        match native_services::import_app_data(&self.state, data) {
            Ok(summary) => {
                self.refresh_profiles();
                let settings_note = match imported_preferences {
                    Some(Ok(preferences)) => {
                        self.apply_settings_action(SettingsAction::Save(preferences), ctx);
                        "; settings imported (including clipboard security preferences)"
                    }
                    Some(Err(_)) => "; settings format was not recognized",
                    None if has_settings => "; settings skipped",
                    None => "; no settings included",
                };
                self.notice = Some(NativeNotice {
                    level: NoticeLevel::Success,
                    text: format!(
                        "Imported {} profiles, {} groups and {} Sender commands{settings_note}",
                        summary.profiles, summary.groups, summary.sender_commands
                    ),
                });
            }
            Err(error) => {
                self.notice = Some(NativeNotice {
                    level: NoticeLevel::Failure,
                    text: format!("Could not import data: {error}"),
                })
            }
        }
    }

    fn apply_settings_action(&mut self, action: SettingsAction, ctx: &egui::Context) {
        let font_families = (
            &self.preferences.panel_font_family,
            &self.preferences.buffer_font_family,
            &self.preferences.buffer_cjk_font_family,
        );
        let fonts_changed = match &action {
            SettingsAction::Save(next) => {
                font_families
                    != (
                        &next.panel_font_family,
                        &next.buffer_font_family,
                        &next.buffer_cjk_font_family,
                    )
            }
            SettingsAction::ResetToDefaults => [
                &self.preferences.panel_font_family,
                &self.preferences.buffer_font_family,
                &self.preferences.buffer_cjk_font_family,
            ]
            .into_iter()
            .any(|family| !family.is_empty()),
            SettingsAction::Cancel => return,
        };
        match action {
            SettingsAction::Save(preferences) => {
                self.preferences = preferences;
                self.preferences.layout = self.layout.clone();
                match self.preferences.save() {
                    Ok(()) => {
                        self.notice = Some(NativeNotice {
                            level: NoticeLevel::Success,
                            text: "Settings saved".into(),
                        })
                    }
                    Err(error) => {
                        self.notice = Some(NativeNotice {
                            level: NoticeLevel::Failure,
                            text: format!("Could not save settings: {error}"),
                        })
                    }
                }
            }
            SettingsAction::ResetToDefaults => {
                let layout = self.layout.clone();
                self.preferences = NativePreferences::default();
                self.preferences.layout = layout;
                match self.preferences.save() {
                    Ok(()) => {
                        self.notice = Some(NativeNotice {
                            level: NoticeLevel::Success,
                            text: "Settings reset".into(),
                        })
                    }
                    Err(error) => {
                        self.notice = Some(NativeNotice {
                            level: NoticeLevel::Failure,
                            text: format!("Could not save settings: {error}"),
                        })
                    }
                }
            }
            SettingsAction::Cancel => return,
        }
        if fonts_changed {
            crate::native_fonts::apply(ctx, &self.preferences);
        }
        apply_visuals(
            ctx,
            self.preferences.theme,
            self.preferences.panel_font_size,
        );
        let config = self.terminal_config();
        for terminal in self.terminals.values_mut() {
            terminal.config = config.clone();
        }
    }

    fn apply_filer_action(
        &mut self,
        action: NativeFilerAction,
        frame: &eframe::Frame,
        ctx: &egui::Context,
    ) {
        if self.filer_is_offline() {
            return;
        }
        match action {
            NativeFilerAction::Navigate(path) => self.load_filer_path(path),
            NativeFilerAction::Parent => {
                if let Some(path) = Path::new(&self.filer_path).parent() {
                    self.load_filer_path(path.to_string_lossy().into_owned());
                }
            }
            NativeFilerAction::Refresh => self.load_filer_path(self.filer_path.clone()),
            NativeFilerAction::RevealTerminalFolder => self.reveal_active_cwd(),
            NativeFilerAction::CreateFile { path } => {
                self.run_filer_operation(FilerOperation::CreateFile(path))
            }
            NativeFilerAction::CreateFolder { path } => {
                self.run_filer_operation(FilerOperation::CreateFolder(path))
            }
            NativeFilerAction::Rename { path, new_name } => {
                let destination = if self.filer_target.is_some() {
                    let parent = path
                        .rsplit_once('/')
                        .map(|(parent, _)| parent)
                        .unwrap_or("");
                    if parent.is_empty() {
                        format!("/{new_name}")
                    } else {
                        join_path(parent, &new_name)
                    }
                } else {
                    Path::new(&path)
                        .parent()
                        .unwrap_or(Path::new(""))
                        .join(new_name)
                        .to_string_lossy()
                        .into_owned()
                };
                self.run_filer_operation(FilerOperation::Rename(path, destination));
            }
            NativeFilerAction::Remove { path } => {
                let is_dir = self
                    .filer_listing
                    .as_ref()
                    .and_then(|listing| listing.entries.iter().find(|entry| entry.path == path))
                    .is_some_and(|entry| entry.is_dir);
                self.confirm_remove = Some((path, is_dir));
            }
            NativeFilerAction::Open { path } => {
                if let Some(target) = self.filer_target.clone() {
                    self.open_remote_file(target, path, FileOpener::Default);
                } else if let Err(error) = open::that(&path) {
                    self.filer_jobs.error("", error.to_string());
                }
            }
            NativeFilerAction::OpenWith { path, application } => {
                let opener = if let Some(application) = application {
                    FileOpener::Application(application)
                } else {
                    #[cfg(windows)]
                    {
                        FileOpener::SystemChooser
                    }
                    #[cfg(not(windows))]
                    {
                        let dialog = rfd::FileDialog::new().set_title(
                            if crate::native_panel_style::is_chinese(ctx) {
                                "选择应用程序"
                            } else {
                                "Choose Application"
                            },
                        );
                        #[cfg(target_os = "macos")]
                        let application = dialog
                            .set_directory("/Applications")
                            .add_filter("Applications", &["app"])
                            .pick_file();
                        #[cfg(not(target_os = "macos"))]
                        let application = dialog.set_directory("/usr/bin").pick_file();
                        let Some(application) = application else {
                            return;
                        };
                        FileOpener::Application(application)
                    }
                };
                if let Some(target) = self.filer_target.clone() {
                    self.open_remote_file(target, path, opener);
                } else {
                    match opener.open(Path::new(&path)) {
                        Ok(()) => {
                            if let FileOpener::Application(application) = opener {
                                self.remember_filer_application(application);
                            }
                        }
                        Err(error) => self.filer_jobs.error("", error.to_string()),
                    }
                }
            }
            NativeFilerAction::CalculateSize(entry) => self.calculate_filer_size(entry),
            NativeFilerAction::CopyText(text) => ctx.copy_text(text),
            NativeFilerAction::Upload { directory } => self.upload_dialog = Some(directory),
            NativeFilerAction::UploadFolder { directory } => {
                if let Some(source) = rfd::FileDialog::new()
                    .set_title(if crate::native_panel_style::is_chinese(ctx) {
                        "选择要上传的文件夹"
                    } else {
                        "Choose Folder to Upload"
                    })
                    .set_directory(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
                    .pick_folder()
                {
                    self.upload_filer_sources(vec![source], directory);
                }
            }
            NativeFilerAction::Download(entries) => {
                let use_zh = crate::native_panel_style::is_chinese(ctx);
                if let Err(error) = self.request_filer_download(entries, use_zh) {
                    self.filer_jobs.error(
                        self.filer_target.as_deref().unwrap_or_default(),
                        error.to_string(),
                    );
                }
            }
            NativeFilerAction::DragOut { path, is_dir } => {
                if let Some(session_id) = self.filer_target.clone() {
                    let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
                    if cfg!(target_os = "macos") {
                        let drag_id = uuid::Uuid::new_v4().to_string();
                        self.remote_drag_sources.insert(
                            drag_id.clone(),
                            RemoteDragSource {
                                session_id: session_id.clone(),
                                remote_path: path,
                                is_dir,
                                ended: false,
                                pending_writes: 0,
                                expires_at: None,
                            },
                        );
                        if let Err(error) = crate::native_drag::start_remote_file_drag(
                            frame,
                            drag_id.clone(),
                            name,
                            is_dir,
                            self.remote_drag_tx.clone(),
                        ) {
                            self.remote_drag_sources.remove(&drag_id);
                            crate::native_drag::cancel_remote_file_drag(&drag_id);
                            self.filer_jobs.error(
                                &session_id,
                                format!("Could not start remote drag: {error}"),
                            );
                        }
                    } else if let Err(error) = crate::native_drag::check_file_drag_support(frame) {
                        self.filer_jobs
                            .error(&session_id, format!("Could not start remote drag: {error}"));
                    } else {
                        match fs_local::drag_staging_path(&name) {
                            Ok(local_path) => self
                                .start_remote_drag_download(session_id, path, local_path, is_dir),
                            Err(error) => {
                                self.filer_jobs
                                    .error(&session_id, format!("Could not prepare drag: {error}"));
                            }
                        }
                    }
                } else {
                    self.start_file_drag(frame, PathBuf::from(path), is_dir);
                }
            }
            NativeFilerAction::Cancel => {
                self.filer_jobs
                    .cancel(self.filer_target.as_deref().unwrap_or_default());
            }
        }
    }

    fn remember_filer_application(&mut self, application: PathBuf) {
        self.filer_open_with.retain(|known| known != &application);
        self.filer_open_with.insert(0, application);
        self.filer_open_with.truncate(6);
        if let Err(error) = crate::native_preferences::save_filer_open_with(&self.filer_open_with) {
            eprintln!("EdgeTerm: could not save recent applications: {error}");
        }
    }

    fn calculate_filer_size(&mut self, entry: FileEntry) {
        let Some(session_id) = self.filer_target.clone() else {
            return;
        };
        if !entry.is_dir {
            self.filer_size_result = Some((entry.name, false, entry.size));
            return;
        }
        if self.filer_size_pending.contains_key(&session_id) {
            return;
        }
        let state = Arc::clone(&self.state);
        let sender = self.filer_aux_tx.clone();
        let request = self.filer_request;
        self.filer_size_pending.insert(session_id.clone(), request);
        self.filer_jobs.clear_error(&session_id);
        self.runtime.spawn(async move {
            let result =
                native_file_service::directory_sizes(&state, &session_id, entry.path.clone()).await;
            let _ = sender.send(FilerAuxResult::DirectorySizes {
                session_id,
                directory: entry.path,
                request,
                name: entry.name,
                result,
            });
        });
    }

    fn request_filer_download(
        &mut self,
        entries: Vec<FileEntry>,
        use_zh: bool,
    ) -> crate::error::Result<()> {
        let Some(entry) = entries.first() else {
            return Ok(());
        };
        let dialog = rfd::FileDialog::new();
        let Some(session_id) = self.filer_target.clone() else {
            if let Some(destination) = dialog
                .set_title(if use_zh {
                    "选择下载文件夹"
                } else {
                    "Choose Download Folder"
                })
                .set_directory(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
                .pick_folder()
            {
                self.start_local_copy(
                    entries
                        .into_iter()
                        .map(|entry| PathBuf::from(entry.path))
                        .collect(),
                    destination.to_string_lossy().into_owned(),
                );
            }
            return Ok(());
        };
        if entries.len() == 1 && !entry.is_dir {
            crate::session::transfer::safe_local_child(Path::new(""), &entry.name)?;
            if let Some(destination) = dialog
                .set_title(if use_zh {
                    "保存下载文件"
                } else {
                    "Save Downloaded File"
                })
                .set_directory(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
                .set_file_name(&entry.name)
                .save_file()
            {
                self.start_remote_transfer(
                    session_id,
                    TransferDirection::Download,
                    vec![(
                        destination.to_string_lossy().into_owned(),
                        entry.path.clone(),
                        false,
                    )],
                );
            }
            return Ok(());
        }
        let Some(destination) = dialog
            .set_title(if use_zh {
                "选择下载文件夹"
            } else {
                "Choose Download Folder"
            })
            .set_directory(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
            .pick_folder()
        else {
            return Ok(());
        };
        let present = fs_local::list(&destination.to_string_lossy())?;
        let files = entries
            .iter()
            .map(|entry| {
                let path = crate::session::transfer::safe_local_child(&destination, &entry.name)?;
                Ok((
                    path.to_string_lossy().into_owned(),
                    entry.path.clone(),
                    entry.is_dir,
                ))
            })
            .collect::<crate::error::Result<_>>()?;
        let existing = native_file_service::transfer_collisions(
            entries.iter(),
            &present.entries,
            true,
            cfg!(any(windows, target_os = "macos")),
            use_zh,
        )?;
        if let Some((message, merge)) = native_file_service::replace_prompt(&existing, true, use_zh)
        {
            self.confirm_download = Some(FilerDownloadConfirmation {
                session_id,
                files,
                message,
                merge,
            });
        } else {
            self.start_remote_transfer(session_id, TransferDirection::Download, files);
        }
        Ok(())
    }

    fn upload_filer_sources(&mut self, mut sources: Vec<PathBuf>, directory: String) {
        sources.retain(|path| path.file_name().is_some());
        if sources.is_empty() {
            return;
        }
        if let Some(target) = self.filer_target.clone() {
            let files = sources
                .iter()
                .filter_map(|path| {
                    let name = path.file_name()?.to_string_lossy();
                    Some((
                        path.to_string_lossy().into_owned(),
                        join_path(&directory, &name),
                        path.is_dir(),
                    ))
                })
                .collect();
            self.start_remote_transfer(target, TransferDirection::Upload, files);
        } else {
            self.start_local_copy(sources, directory);
        }
    }

    fn start_file_drag(&mut self, frame: &eframe::Frame, path: PathBuf, is_dir: bool) -> bool {
        match crate::native_drag::start_file_drag(frame, path, is_dir) {
            Ok(()) => true,
            Err(error) => {
                self.filer_jobs.error(
                    self.filer_target.as_deref().unwrap_or_default(),
                    format!("Could not start file drag: {error}"),
                );
                false
            }
        }
    }

    fn handle_update_action(&mut self, action: UpdateAction) {
        match action {
            UpdateAction::Check => {
                if self.update_operation != UpdateOperation::Idle {
                    return;
                }
                self.show_updates = true;
                self.update_operation = UpdateOperation::Checking;
                self.update_error = None;
                let sender = self.update_tx.clone();
                self.runtime.spawn(async move {
                    let result = native_update::check_latest_release()
                        .await
                        .map_err(|error| error.to_string());
                    let _ = sender.send(NativeUpdateResult::Checked(result));
                });
            }
            UpdateAction::Apply(check) => {
                if self.update_operation != UpdateOperation::Idle {
                    return;
                }
                self.show_updates = true;
                self.update_check = Some(check.clone());
                self.update_operation = UpdateOperation::Installing;
                self.update_error = None;
                let sender = self.update_tx.clone();
                self.runtime.spawn(async move {
                    let result = native_update::apply_update(&check)
                        .await
                        .map_err(|error| error.to_string());
                    let _ = sender.send(NativeUpdateResult::Applied(result));
                });
            }
            UpdateAction::OpenReleases => {
                if let Err(error) = native_update::open_releases_page() {
                    self.update_error = Some(error.to_string());
                    self.show_updates = true;
                }
            }
        }
    }

    fn start_zmodem_send(&mut self, paths: Vec<PathBuf>) {
        let Some(id) = self.active.clone() else {
            self.notice = Some(NativeNotice {
                level: NoticeLevel::Failure,
                text: "Open a session before sending files with ZMODEM".into(),
            });
            return;
        };
        if self.xmodem.contains_key(&id)
            || self
                .terminals
                .get(&id)
                .is_some_and(|terminal| terminal.tmux.is_active())
        {
            self.notice = Some(NativeNotice {
                level: NoticeLevel::Failure,
                text: "ZMODEM is unavailable during XMODEM or tmux control mode".into(),
            });
            return;
        }
        let actions = self.zmodem.entry(id.clone()).or_default().start_send(paths);
        self.apply_zmodem_actions(&id, actions);
        if self.zmodem.get(&id).is_some_and(ZmodemBridge::is_active) {
            self.zmodem_timeout
                .insert(id, Instant::now() + Duration::from_secs(10));
        }
    }

    fn apply_zmodem_actions(&mut self, id: &str, actions: Vec<NativeZmodemAction>) {
        for action in actions {
            match action {
                NativeZmodemAction::Terminal(bytes) => self.handle_terminal_output(id, bytes),
                NativeZmodemAction::WriteWire(bytes) => {
                    let state = self.state.clone();
                    let sender = self.zmodem_tx.clone();
                    let id = id.to_owned();
                    let written = bytes.len();
                    self.runtime.spawn(async move {
                        let result = state
                            .sessions
                            .write_confirmed(&id, bytes)
                            .await
                            .map_err(|error| error.to_string());
                        let _ = sender.send(ZmodemWriteResult {
                            id,
                            written,
                            result,
                        });
                    });
                }
                NativeZmodemAction::Offer { name, size } => {
                    self.zmodem_offer.push_back(ZmodemOffer {
                        id: id.to_owned(),
                        name,
                        size,
                    });
                }
                NativeZmodemAction::Progress {
                    name,
                    transferred,
                    total,
                } => {
                    self.zmodem_progress
                        .insert(id.to_owned(), (name, transferred, total));
                }
                NativeZmodemAction::Finished { files } => {
                    self.zmodem_progress.remove(id);
                    self.zmodem_timeout.remove(id);
                    self.notice = Some(NativeNotice {
                        level: NoticeLevel::Success,
                        text: format!("ZMODEM transfer finished: {files} file(s)"),
                    });
                }
                NativeZmodemAction::Aborted { files } => {
                    self.zmodem_progress.remove(id);
                    self.zmodem_timeout.remove(id);
                    self.notice = Some(NativeNotice {
                        level: NoticeLevel::Failure,
                        text: format!("ZMODEM transfer aborted after {files} file(s)"),
                    });
                }
                NativeZmodemAction::Error(error) => {
                    self.notice = Some(NativeNotice {
                        level: NoticeLevel::Failure,
                        text: format!("ZMODEM error: {error}"),
                    });
                }
            }
        }
        if self.zmodem.get(id).is_some_and(ZmodemBridge::is_active) {
            self.zmodem_timeout
                .entry(id.to_owned())
                .or_insert_with(|| Instant::now() + Duration::from_secs(10));
        } else {
            self.zmodem_timeout.remove(id);
        }
    }

    fn resolve_zmodem_offer(&mut self, accept: bool) {
        let Some(offer) = self.zmodem_offer.pop_front() else {
            return;
        };
        let actions = if accept {
            let Some(path) = rfd::FileDialog::new()
                .set_title(if self.preferences.language.starts_with("zh") {
                    "保存收到的 ZMODEM 文件"
                } else {
                    "Save Incoming ZMODEM File"
                })
                .set_directory(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
                .set_file_name(&offer.name)
                .save_file()
            else {
                self.zmodem_offer.push_front(offer);
                return;
            };
            self.zmodem
                .get_mut(&offer.id)
                .map(|bridge| bridge.accept_offer(path))
        } else {
            self.zmodem
                .get_mut(&offer.id)
                .map(|bridge| bridge.skip_offer())
        };
        if let Some(actions) = actions {
            self.apply_zmodem_actions(&offer.id, actions);
        }
        if self
            .zmodem
            .get(&offer.id)
            .is_some_and(ZmodemBridge::is_active)
        {
            self.zmodem_timeout
                .insert(offer.id, Instant::now() + Duration::from_secs(10));
        }
    }

    fn cancel_zmodem(&mut self, id: &str) {
        if let Some(actions) = self.zmodem.get_mut(id).map(ZmodemBridge::cancel) {
            self.apply_zmodem_actions(id, actions);
            self.zmodem_progress.remove(id);
            self.zmodem_offer.retain(|offer| offer.id != id);
            if self.zmodem.get(id).is_some_and(ZmodemBridge::is_active) {
                self.zmodem_timeout
                    .insert(id.to_owned(), Instant::now() + Duration::from_secs(10));
            } else {
                self.zmodem_timeout.remove(id);
            }
        }
    }

    fn toggle_connection(&mut self, id: &str) {
        match self.terminals.get(id).map(|terminal| terminal.connection) {
            Some(Connection::Connected) => {
                let result = native_services::close_session_native(&self.state, id);
                let status =
                    result.map_or_else(|error| error.to_string(), |_| "Disconnected".into());
                self.end_connection(id, status);
            }
            Some(Connection::Closed) => self.connect_session(id),
            _ => {}
        }
    }

    fn end_connection(&mut self, id: &str, status: String) {
        self.filer_jobs.clear(id);
        self.filer_size_pending.remove(id);
        self.state
            .remote_edits
            .stop_session(&self.remote_edit_tx, id);
        self.xmodem.remove(id);
        self.sender_runs.remove(id);
        self.zmodem.remove(id);
        self.zmodem_timeout.remove(id);
        self.zmodem_progress.remove(id);
        self.zmodem_offer.retain(|offer| offer.id != id);
        if let Some(terminal) = self.terminals.get_mut(id) {
            let tail = terminal.tmux.transport_closed();
            terminal.advance_output(&tail, true);
            terminal.interaction.prompt = None;
            terminal.activity = command::CommandActivity::default();
            terminal.connection = Connection::Closed;
            terminal.events = None;
            terminal.status = status.clone();
            let message = format!("\r\n[{status}]\r\n");
            terminal.runtime.terminal_mut().advance(message.as_bytes());
        }
        self.sync_filer_target();
        self.notice = Some(NativeNotice {
            level: if status.to_lowercase().contains("cancel") {
                NoticeLevel::Connection
            } else {
                NoticeLevel::Failure
            },
            text: status,
        });
    }
    fn request_close_sessions(&mut self, ids: Vec<String>) {
        let mut live = Vec::new();
        for id in ids {
            match self.terminals.get(&id).map(|terminal| terminal.connection) {
                Some(Connection::Closed) => self.close_session(&id),
                Some(_) => live.push(id),
                None => {}
            }
        }
        if !live.is_empty() {
            self.close_prompt = Some(ClosePrompt::Sessions(live));
        }
    }

    fn close_session(&mut self, id: &str) {
        self.auth_prompts.retain(|(prompt, _)| {
            if prompt.session_id != id {
                return true;
            }
            let _ = self.state.auth_prompts.answer(&prompt.id, None);
            false
        });
        self.host_key_changes.retain(|(owner, _)| owner != id);
        match native_services::close_session_native(&self.state, id) {
            Ok(()) => {
                self.filer_jobs.clear(id);
                self.filer_size_pending.remove(id);
                self.state
                    .remote_edits
                    .stop_session(&self.remote_edit_tx, id);
                let drag_ids: Vec<_> = self
                    .remote_drag_sources
                    .iter()
                    .filter_map(|(drag_id, source)| {
                        (source.session_id.as_str() == id).then(|| drag_id.clone())
                    })
                    .collect();
                for drag_id in drag_ids {
                    self.remote_drag_sources.remove(&drag_id);
                    crate::native_drag::cancel_remote_file_drag(&drag_id);
                }
                self.zmodem.remove(id);
                self.xmodem.remove(id);
                self.sender_runs.remove(id);
                self.zmodem_timeout.remove(id);
                self.zmodem_progress.remove(id);
                self.zmodem_offer.retain(|offer| offer.id != id);
                self.terminals.remove(id);
                self.filer_directory_sizes.remove(id);
                self.filer_paths.remove(&Some(id.to_owned()));
                self.terminal_order.retain(|session_id| session_id != id);
                let was_active = self.active.as_deref() == Some(id);
                let pane_id = self.pane_tabs.iter().find_map(|(pane_id, tabs)| {
                    tabs.iter()
                        .any(|session_id| session_id == id)
                        .then(|| pane_id.clone())
                });
                if let Some(pane_id) = pane_id {
                    if let Some(tabs) = self.pane_tabs.get_mut(&pane_id) {
                        tabs.retain(|session_id| session_id != id);
                    }
                    let pane_empty = self.pane_tabs.get(&pane_id).is_some_and(Vec::is_empty);
                    let was_pane_active = self
                        .pane_active
                        .get(&pane_id)
                        .is_some_and(|active| active == id);
                    if pane_empty {
                        self.pane_active.remove(&pane_id);
                        if was_active && self.active_pane == pane_id {
                            self.active = None;
                        }
                        if self.layout.pane_ids().len() > 1 {
                            let adjacent = self.layout.adjacent_pane(&pane_id, 1);
                            self.layout = self.layout.remove_pane(&pane_id).unwrap();
                            self.pane_tabs.remove(&pane_id);
                            if self.active_pane == pane_id {
                                self.active_pane =
                                    adjacent.unwrap_or_else(|| self.layout.pane_ids()[0].clone());
                                self.active = self.pane_active.get(&self.active_pane).cloned();
                            }
                            self.save_layout();
                        }
                    } else if was_pane_active {
                        let next_active = self
                            .pane_tabs
                            .get(&pane_id)
                            .and_then(|tabs| tabs.last())
                            .cloned();
                        if let Some(next_active) = &next_active {
                            self.pane_active
                                .insert(pane_id.clone(), next_active.clone());
                        } else {
                            self.pane_active.remove(&pane_id);
                        }
                        if was_active {
                            self.active = next_active;
                        }
                    }
                } else if was_active {
                    self.active = self.terminal_order.last().cloned();
                }
                if was_active {
                    self.sync_filer_target();
                }
            }
            Err(error) => {
                self.notice = Some(NativeNotice {
                    level: NoticeLevel::Failure,
                    text: format!("Could not close session: {error}"),
                })
            }
        }
    }

    fn terminal_edit(
        &mut self,
        ctx: &egui::Context,
        command: crate::native_shortcuts::NativeShortcutCommand,
    ) {
        use crate::native_shortcuts::NativeShortcutCommand as Command;
        let Some(session) = self
            .active
            .as_ref()
            .and_then(|id| self.terminals.get_mut(id))
        else {
            return;
        };
        if command == Command::Paste && session.connection == Connection::Connected {
            let focus = if session.tmux.is_active() {
                session.tmux.active_terminal_focus()
            } else {
                session.interaction.focus
            };
            if let Some(focus) = focus {
                ctx.memory_mut(|memory| memory.request_focus(focus));
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
            return;
        }
        let runtime = if session.tmux.is_active() {
            session.tmux.active_runtime()
        } else {
            Some(&mut session.runtime)
        };
        let Some(runtime) = runtime else {
            return;
        };
        match command {
            Command::Copy => {
                if let Some(text) = runtime
                    .terminal()
                    .selection_text()
                    .filter(|text| !text.is_empty())
                {
                    ctx.copy_text(text);
                }
            }
            Command::SelectAll => terminal::select_all(runtime.terminal_mut()),
            _ => {}
        }
    }

    fn process_shortcuts(&mut self, ctx: &egui::Context, app_commands: bool) {
        use crate::native_shortcuts::NativeShortcutCommand as Command;
        let overrides = &self.preferences.shortcuts;
        let terminal_focused = app_commands
            && self
                .active
                .as_ref()
                .and_then(|id| self.terminals.get(id))
                .is_some_and(|session| {
                    if session.tmux.is_active() {
                        session.tmux.has_terminal_focus(ctx)
                    } else {
                        session
                            .interaction
                            .focus
                            .is_some_and(|id| ctx.memory(|memory| memory.has_focus(id)))
                    }
                });
        let mut commands = Vec::new();
        let mut text_paste = false;
        ctx.input_mut(|input| {
            input.events.retain_mut(|event| {
                if app_commands {
                    if let Some(command) =
                        crate::native_shortcuts::match_native_shortcut(event, overrides)
                    {
                        if terminal_focused
                            || !matches!(
                                command,
                                Command::Copy | Command::Paste | Command::SelectAll
                            )
                        {
                            commands.push(command);
                            return false;
                        }
                    }
                }
                if !terminal_focused {
                    if let Some(clipboard) = crate::native_shortcuts::text_clipboard_shortcut(event)
                    {
                        if matches!(clipboard, egui::Event::Paste(_)) {
                            text_paste = true;
                            return false;
                        }
                        *event = clipboard;
                    }
                }
                true
            });
        });
        if text_paste {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }
        let mut preferences_changed = false;
        for command in commands {
            match command {
                Command::NewSession => self.start_new_session(),
                Command::CloseSession => {
                    if let Some(id) = self.active.clone() {
                        self.request_close_sessions(vec![id]);
                    }
                }
                Command::SplitRight => self.split_active_pane(Side::Right),
                Command::SplitDown => self.split_active_pane(Side::Down),
                Command::PrevPane | Command::NextPane => {
                    if let Some(pane_id) = self.layout.adjacent_pane(
                        &self.active_pane,
                        if command == Command::NextPane { 1 } else { -1 },
                    ) {
                        self.activate_pane(&pane_id);
                    }
                }
                Command::Find => self.search_active_terminal(false),
                Command::FindNext => self.search_active_terminal(true),
                Command::Clear => self.clear_active_terminal(),
                Command::RevealCwd => self.reveal_active_cwd(),
                Command::PrevTab | Command::NextTab => {
                    self.cycle_session(if command == Command::NextTab { 1 } else { -1 })
                }
                Command::Tab(number) => {
                    let target = self
                        .terminals
                        .values()
                        .find(|session| session.tab_number == usize::from(number))
                        .map(|session| session.info.id.clone());
                    if let Some(id) = target {
                        self.activate_session(&id);
                    }
                }
                Command::PanelSessions => {
                    self.preferences.panels.sessions = !self.preferences.panels.sessions;
                    preferences_changed = true;
                }
                Command::PanelFiler => {
                    self.preferences.panels.filer = !self.preferences.panels.filer;
                    preferences_changed = true;
                }
                Command::PanelSender => {
                    self.preferences.panels.sender = !self.preferences.panels.sender;
                    preferences_changed = true;
                }
                Command::Copy | Command::Paste | Command::SelectAll => {
                    self.terminal_edit(ctx, command)
                }
            }
        }
        if preferences_changed {
            if let Err(error) = self.preferences.save() {
                self.notice = Some(NativeNotice {
                    level: NoticeLevel::Failure,
                    text: format!("Could not save shortcuts: {error}"),
                });
            }
        }
    }

    fn reveal_cwd(&mut self, id: &str, path: String, supports_remote_files: bool) {
        if self.active.as_deref() != Some(id) {
            return;
        }
        self.sync_filer_target();
        if self.filer_is_offline()
            || (supports_remote_files && self.filer_target.as_deref() != Some(id))
        {
            return;
        }
        self.preferences.panels.filer = true;
        self.load_filer_path(path);
    }

    /// Feeds one queued output block to whatever consumes it for this session.
    ///
    /// Every exit path here consumes the block, so the caller can release the
    /// output budget exactly once afterwards.
    fn consume_output(&mut self, id: &str, data: Vec<u8>) {
        if !self
            .terminals
            .get(id)
            .is_some_and(|terminal| terminal.connection != Connection::Closed)
        {
            return;
        }
        if let Some(transfer) = self
            .xmodem
            .get_mut(id)
            .filter(|transfer| transfer.accepts_input())
        {
            let actions = transfer.protocol.ingest(&data);
            self.apply_xmodem_actions(id, actions);
            return;
        }
        if self
            .terminals
            .get(id)
            .is_some_and(|terminal| terminal.tmux.is_active())
        {
            self.handle_terminal_output(id, data);
            return;
        }
        let actions = self.zmodem.entry(id.to_owned()).or_default().ingest(&data);
        self.apply_zmodem_actions(id, actions);
        if self.zmodem.get(id).is_some_and(ZmodemBridge::is_active) {
            self.zmodem_timeout
                .insert(id.to_owned(), Instant::now() + Duration::from_secs(10));
        }
    }

    fn handle_terminal_output(&mut self, id: &str, bytes: Vec<u8>) {
        if let Some(terminal) = self.terminals.get_mut(id) {
            terminal.tmux.set_config(&terminal.config);
            let was_tmux = terminal.tmux.is_active();
            let bytes = terminal.tmux.ingest(bytes);
            if was_tmux && !terminal.tmux.is_active() {
                terminal.grid_size = (0, 0);
            }
            terminal.advance_output(&bytes, false);
        }
    }

    fn poll_messages(&mut self, ctx: &egui::Context) {
        self.sync_filer_target();
        while let Ok(result) = self.cwd_rx.try_recv() {
            match result.result {
                Ok(path) if self.terminals.contains_key(&result.id) => {
                    let supports_remote_files = self
                        .terminals
                        .get(&result.id)
                        .is_some_and(|session| session.info.supports_remote_files);
                    self.reveal_cwd(&result.id, path, supports_remote_files);
                    if let Err(error) = self.preferences.save() {
                        self.notice = Some(NativeNotice {
                            level: NoticeLevel::Failure,
                            text: format!("Could not save panel layout: {error}"),
                        });
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    self.notice = Some(NativeNotice {
                        level: NoticeLevel::Failure,
                        text: format!("Could not query working directory: {error}"),
                    })
                }
            }
        }
        while let Ok(opened) = self.open_rx.try_recv() {
            match opened.result {
                Ok(OpenSessionOutcome::Connected { info }) => {
                    if let Some(terminal) = self
                        .terminals
                        .get_mut(&opened.id)
                        .filter(|terminal| terminal.connection == Connection::Connecting)
                    {
                        terminal.info = info;
                        terminal.connection = Connection::Connected;
                        terminal.status = "Connected".into();
                        self.notice = Some(NativeNotice {
                            level: NoticeLevel::Success,
                            text: "Connected".into(),
                        });
                    } else {
                        let _ = native_services::close_session_native(&self.state, &opened.id);
                    }
                    self.sync_filer_target();
                }
                Ok(OpenSessionOutcome::HostKeyChanged { change }) => {
                    if self.terminals.contains_key(&opened.id) {
                        self.host_key_changes.push_back((opened.id, change));
                    }
                }
                Err(error) => {
                    if self.terminals.contains_key(&opened.id) {
                        self.end_connection(&opened.id, format!("Connection failed: {error}"));
                    }
                }
            }
        }
        while let Ok(result) = self.zmodem_rx.try_recv() {
            match result.result {
                Ok(()) => {
                    let actions = self
                        .zmodem
                        .get_mut(&result.id)
                        .map(|bridge| bridge.wire_written(result.written))
                        .unwrap_or_default();
                    self.zmodem_timeout
                        .insert(result.id.clone(), Instant::now() + Duration::from_secs(10));
                    self.apply_zmodem_actions(&result.id, actions);
                }
                Err(error) => {
                    let actions = self
                        .zmodem
                        .get_mut(&result.id)
                        .map(|bridge| bridge.wire_failed(error.to_string()))
                        .unwrap_or_default();
                    self.zmodem_timeout.remove(&result.id);
                    self.apply_zmodem_actions(&result.id, actions);
                    self.notice = Some(NativeNotice {
                        level: NoticeLevel::Failure,
                        text: format!("ZMODEM wire write failed: {error}"),
                    });
                }
            }
        }
        while let Ok(event) = self.remote_drag_rx.try_recv() {
            match event {
                crate::native_drag::RemoteDragEvent::Write {
                    drag_id,
                    token,
                    destination,
                } => {
                    let Some(source) = self.remote_drag_sources.get_mut(&drag_id) else {
                        crate::native_drag::finish_remote_file_drag(
                            &token,
                            Some("Remote drag source is no longer available".into()),
                        );
                        continue;
                    };
                    source.pending_writes += 1;
                    source.expires_at = None;
                    self.start_remote_promise_write(drag_id, token, destination);
                }
                crate::native_drag::RemoteDragEvent::Ended { drag_id, dropped } => {
                    if dropped {
                        if let Some(source) = self.remote_drag_sources.get_mut(&drag_id) {
                            source.ended = true;
                            if source.pending_writes == 0 {
                                source.expires_at = Some(Instant::now() + Duration::from_secs(60));
                            }
                        }
                    } else {
                        self.remote_drag_sources.remove(&drag_id);
                        crate::native_drag::cancel_remote_file_drag(&drag_id);
                    }
                }
            }
        }
        let mut event_sources: Vec<_> = self
            .terminals
            .iter()
            .filter(|(_, terminal)| {
                terminal
                    .events
                    .as_ref()
                    .is_some_and(|events| !events.is_empty())
            })
            .map(|(id, _)| id.clone())
            .collect();
        if !event_sources.is_empty() {
            let start = self.event_source_cursor % event_sources.len();
            event_sources.rotate_left(start);
            self.event_source_cursor =
                self.event_source_cursor.wrapping_add(1) % event_sources.len();
        }
        let mut processed_events = 0;
        let mut processed_output_bytes = 0;
        'sources: for source in event_sources {
            while processed_events < SESSION_EVENT_BUDGET
                && processed_output_bytes < SESSION_OUTPUT_BYTE_BUDGET
            {
                let Some(event) = self
                    .terminals
                    .get_mut(&source)
                    .and_then(|terminal| terminal.events.as_mut())
                    .and_then(|events| events.try_recv().ok())
                else {
                    break;
                };
                processed_events += 1;
                match event {
                    SessionEvent::Output { id, data } => {
                        let bytes = data.len();
                        processed_output_bytes = processed_output_bytes.saturating_add(bytes);
                        self.consume_output(&id, data);
                        if let Some(terminal) = self.terminals.get(&id) {
                            terminal.output_budget.release(&id, bytes);
                        }
                    }
                    SessionEvent::State { id, state, message } => {
                        if !self
                            .terminals
                            .get(&id)
                            .is_some_and(|terminal| terminal.connection != Connection::Closed)
                        {
                            continue;
                        }
                        let text =
                            message.map_or_else(|| state.clone(), |m| format!("{state}: {m}"));
                        if state == "closed" || state == "error" {
                            let _ = native_services::close_session_native(&self.state, &id);
                            self.end_connection(&id, text);
                        } else if let Some(terminal) = self.terminals.get_mut(&id) {
                            terminal.status = text;
                        }
                    }
                    SessionEvent::AuthPrompt(prompt) => {
                        let answers = vec![String::new(); prompt.prompts.len()];
                        self.auth_prompts.push_back((prompt, answers));
                    }
                }
                if processed_events >= SESSION_EVENT_BUDGET
                    || processed_output_bytes >= SESSION_OUTPUT_BYTE_BUDGET
                {
                    break 'sources;
                }
            }
        }
        if self.terminals.values().any(|terminal| {
            terminal
                .events
                .as_ref()
                .is_some_and(|events| !events.is_empty())
        }) {
            ctx.request_repaint();
        }
        while let Ok(event) = self.remote_edit_rx.try_recv() {
            self.handle_filer_edit_event(event);
        }
        self.poll_xmodem();
        let mut tmux_cwd = None;
        for (id, terminal) in &mut self.terminals {
            if let Some(result) = terminal.tmux.take_cwd() {
                if self.active.as_ref() == Some(id) {
                    tmux_cwd = Some((id.clone(), terminal.info.supports_remote_files, result));
                }
            }
            for bytes in terminal.tmux.take_writes() {
                if let Err(error) = self.state.sessions.send(id, SessionCommand::Write(bytes)) {
                    self.notice = Some(NativeNotice {
                        level: NoticeLevel::Failure,
                        text: format!("tmux input failed: {error}"),
                    });
                }
            }
            let active = self.active.as_deref() == Some(id.as_str());
            while let Ok(bytes) = terminal.channels.try_recv_input() {
                if self.xmodem.contains_key(id)
                    || self.zmodem.get(id).is_some_and(ZmodemBridge::is_active)
                    || terminal.tmux.is_active()
                    || terminal.connection != Connection::Connected
                {
                    continue;
                }
                let text = String::from_utf8_lossy(&bytes);
                if let Err(error) = self.state.sessions.write_text(id, &text) {
                    self.notice = Some(NativeNotice {
                        level: NoticeLevel::Failure,
                        text: format!("Input failed: {error}"),
                    });
                } else if active {
                    terminal
                        .activity
                        .note_input(terminal.runtime.terminal(), &text);
                }
            }
        }
        if let Some((id, remote, result)) = tmux_cwd {
            match result {
                Ok(path) => {
                    self.reveal_cwd(&id, path, remote);
                    if let Err(error) = self.preferences.save() {
                        self.notice = Some(NativeNotice {
                            level: NoticeLevel::Failure,
                            text: format!("Could not save panel layout: {error}"),
                        });
                    }
                }
                Err(error) => {
                    self.notice = Some(NativeNotice {
                        level: NoticeLevel::Failure,
                        text: error.to_string(),
                    })
                }
            }
        }
        let now = Instant::now();
        let expired_remote_drags: Vec<String> = self
            .remote_drag_sources
            .iter()
            .filter_map(|(drag_id, source)| {
                source
                    .expires_at
                    .is_some_and(|deadline| deadline <= now)
                    .then(|| drag_id.clone())
            })
            .collect();
        for drag_id in expired_remote_drags {
            self.remote_drag_sources.remove(&drag_id);
            crate::native_drag::cancel_remote_file_drag(&drag_id);
        }
        let expired: Vec<_> = self
            .zmodem_timeout
            .iter()
            .filter_map(|(id, deadline)| {
                (*deadline <= now
                    && !self
                        .zmodem_offer
                        .iter()
                        .any(|offer| offer.id.as_str() == id.as_str()))
                .then(|| id.clone())
            })
            .collect();
        for id in expired {
            let actions = self
                .zmodem
                .get_mut(&id)
                .filter(|bridge| bridge.is_active())
                .map(ZmodemBridge::timeout)
                .unwrap_or_default();
            self.zmodem_timeout
                .insert(id.clone(), Instant::now() + Duration::from_secs(10));
            self.apply_zmodem_actions(&id, actions);
        }
        while let Ok(result) = self.filer_aux_rx.try_recv() {
            match result {
                FilerAuxResult::OpenedWith(path) => self.remember_filer_application(path),
                FilerAuxResult::DirectorySizes {
                    session_id,
                    directory,
                    request,
                    name,
                    result,
                } => {
                    if self.filer_size_pending.get(&session_id) != Some(&request) {
                        continue;
                    }
                    self.filer_size_pending.remove(&session_id);
                    if !self
                        .terminals
                        .get(&session_id)
                        .is_some_and(|terminal| terminal.connection == Connection::Connected)
                    {
                        continue;
                    }
                    let active = request == self.filer_request
                        && self.filer_target.as_deref() == Some(&session_id);
                    match result {
                        Ok(sizes) => {
                            if active {
                                self.filer_size_result =
                                    sizes.get(&directory).map(|&size| (name, true, size));
                            }
                            let now = Instant::now();
                            self.filer_directory_sizes.retain(|_, cached| {
                                cached.retain(|_, size| size.at(now).is_some());
                                !cached.is_empty()
                            });
                            self.filer_directory_sizes
                                .entry(session_id)
                                .or_default()
                                .extend(sizes.into_iter().map(|(path, bytes)| {
                                    (path, native_filer::CachedDirectorySize::new(bytes, now))
                                }));
                        }
                        Err(error) => self.filer_jobs.error(&session_id, error.to_string()),
                    }
                }
            }
        }
        while let Ok(result) = self.filer_rx.try_recv() {
            if result.request != self.filer_request {
                continue;
            }
            self.filer_loading = false;
            match result.result {
                Ok(listing) => {
                    self.filer_path.clone_from(&listing.path);
                    self.filer_paths
                        .insert(self.filer_target.clone(), listing.path.clone());
                    self.filer_listing = Some(listing);
                }
                Err(error) if !result.quiet => {
                    self.filer_listing = None;
                    self.filer_jobs.error(
                        self.filer_target.as_deref().unwrap_or_default(),
                        error.to_string(),
                    );
                }
                Err(_) => {}
            }
        }
        while let Ok(result) = self.remote_drag_done_rx.try_recv() {
            self.finish_filer_promise(&result.drag_id, &result.token, result.error);
        }
        self.poll_filer_jobs();
        while let Ok(result) = self.update_rx.try_recv() {
            match result {
                NativeUpdateResult::Checked(Ok(check)) => {
                    self.update_operation = UpdateOperation::Idle;
                    self.update_error = None;
                    if !check.update_available {
                        self.notice = Some(NativeNotice {
                            level: NoticeLevel::Success,
                            text: "EdgeTerm is up to date".into(),
                        });
                    }
                    self.update_check = Some(check);
                }
                NativeUpdateResult::Checked(Err(error)) => {
                    self.update_operation = UpdateOperation::Idle;
                    self.update_error = Some(error);
                }
                NativeUpdateResult::Applied(Ok(())) => {
                    self.update_operation = UpdateOperation::Idle;
                    self.close_after_update = true;
                }
                NativeUpdateResult::Applied(Err(error)) => {
                    self.update_operation = UpdateOperation::Idle;
                    self.update_error = Some(error);
                }
            }
        }
    }

    fn show_menu_dialog(&mut self, ctx: &egui::Context, use_zh: bool, prompt_escape: bool) {
        let Some(dialog) = self.menu_dialog else {
            return;
        };
        let tr = |en, zh| if use_zh { zh } else { en };
        let mut confirm_clicked = false;
        let mut cancel_clicked = false;
        let modal = egui::Modal::new(egui::Id::unique("native-menu-dialog")).show(ctx, |ui| {
            crate::native_panel_style::dialog_shell(ui);
            ui.set_width(app_modal_width(ctx.content_rect().width(), 460.0));
            ui.set_max_height(ctx.content_rect().height() * 0.82);
            let confirm = match dialog {
                MenuDialog::ClearHistory => {
                    ui.heading(tr("Clear Command History", "清除命令历史"));
                    ui.separator();
                    ui.label(tr("Delete the recorded command history used for inline suggestions?", "删除用于行内建议的命令历史记录？"));
                    Some(tr("Clear", "清除"))
                }
                MenuDialog::RestoreDefaults => {
                    ui.heading(tr("Restore Default Settings", "恢复默认设置"));
                    ui.separator();
                    ui.label(tr(
                        "Restore the default panel layout, theme, fonts, scrollback, command suggestions, keyboard shortcuts and clipboard settings?",
                        "将面板布局、主题、字体、回滚、命令建议、键盘快捷键和剪贴板设置恢复为默认设置？",
                    ));
                    Some(tr("Restore", "恢复"))
                }
                MenuDialog::About => {
                    ui.heading(tr("About EdgeTerm", "关于 EdgeTerm"));
                    ui.separator();
                    ui.strong(format!("EdgeTerm {}", env!("CARGO_PKG_VERSION")));
                    ui.label(tr("A small, fast terminal, SSH, SFTP, FTP and serial client.", "轻量快速的终端、SSH、SFTP、FTP 和串口客户端。"));
                    ui.horizontal_wrapped(|ui| {
                        ui.label(tr("Made by miskin", "作者 miskin"));
                        ui.hyperlink_to("github.com/jinmeng3/EdgeTerm", "https://github.com/jinmeng3/EdgeTerm");
                    });
                    ui.collapsing(tr("Material Icon Theme license", "Material Icon Theme 许可证"), |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, true])
                            .max_height(ctx.content_rect().height() * 0.42)
                            .show(ui, |ui| {
                                ui.label(crate::native_file_icons::LICENSE);
                            });
                    });
                    None
                }

            };
            ui.separator();
            crate::native_panel_style::footer_row(ui, |ui| {
                let cancel = ui.button(tr("Close", "关闭"));
                if let Some(label) = confirm {
                    let confirm = if matches!(dialog, MenuDialog::RestoreDefaults) {
                        crate::native_panel_style::danger_button(ui, label, true)
                    } else { crate::native_panel_style::primary(ui, label, true) };
                    if !confirm.has_focus() && !cancel.has_focus() { cancel.request_focus(); }
                    confirm_clicked = confirm.clicked();
                } else if !cancel.has_focus() {
                    cancel.request_focus();
                }
                cancel_clicked = cancel.clicked();
            });
        });
        if confirm_clicked
            || cancel_clicked
            || modal.should_close()
            || (modal.is_top_modal && prompt_escape)
        {
            self.menu_dialog = None;
        }
        if !confirm_clicked {
            return;
        }
        match dialog {
            MenuDialog::ClearHistory => {
                let result = self.state.store.clear_command_history();
                self.notice = Some(NativeNotice {
                    level: if result.is_ok() {
                        NoticeLevel::Success
                    } else {
                        NoticeLevel::Failure
                    },
                    text: match result {
                        Ok(()) => tr("Command history cleared", "命令历史已清除").to_owned(),
                        Err(error) => format!(
                            "{}: {error}",
                            tr("Could not clear command history", "无法清除命令历史")
                        ),
                    },
                });
            }
            MenuDialog::RestoreDefaults => {
                self.apply_settings_action(SettingsAction::ResetToDefaults, ctx)
            }
            MenuDialog::About => {}
        }
    }

    fn show_close_prompt(&mut self, ctx: &egui::Context, use_zh: bool, enter: bool, escape: bool) {
        let Some(prompt) = &self.close_prompt else {
            return;
        };
        let quitting = matches!(prompt, ClosePrompt::Quit);
        let live: Vec<_> = match prompt {
            ClosePrompt::Quit => self
                .terminal_order
                .iter()
                .filter_map(|id| self.terminals.get(id))
                .filter(|terminal| terminal.connection != Connection::Closed)
                .collect(),
            ClosePrompt::Sessions(ids) => {
                ids.iter().filter_map(|id| self.terminals.get(id)).collect()
            }
        };
        let tr = |en, zh| if use_zh { zh } else { en };
        let modal = egui::Modal::new(egui::Id::unique("native-close-prompt"));
        let modal = if quitting {
            modal.frame(
                egui::Frame::popup(&ctx.style_of(ctx.theme()))
                    .inner_margin(egui::Margin::symmetric(16, 12)),
            )
        } else {
            modal
        };
        let dialog = modal.show(ctx, |ui| {
            let max_width = if quitting { 400.0 } else { 420.0 };
            ui.set_width(app_modal_width(ctx.content_rect().width(), max_width));
            ui.set_max_height(ctx.content_rect().height() * 0.86);
            if quitting {
                crate::native_panel_style::dialog_shell(ui);
                ui.spacing_mut().item_spacing.y = 6.0;
            } else {
                ui.spacing_mut().item_spacing.y = 10.0;
            }
            let separator = || egui::Separator::default().grow(if quitting { 16.0 } else { 0.0 });
            let count = live.len();
            if quitting {
                ui.add(egui::Label::new(
                    egui::RichText::new(tr("Quit EdgeTerm", "退出 EdgeTerm"))
                        .size(crate::native_panel_style::text_size(ui, 0.0))
                        .strong(),
                ).selectable(false));
            } else if count == 1 {
                ui.heading(tr("Close Session", "关闭会话"));
            } else {
                ui.heading(tr("Close Sessions", "关闭会话"));
                ui.label(if use_zh { format!("关闭 {count} 个会话？") }
                    else { format!("Close {count} sessions?") });
            }
            ui.add(separator());
            if quitting {
                ui.add_space(4.0);
                ui.strong(if use_zh { format!("退出时仍有 {count} 个活动会话？") }
                    else if count == 1 { "Quit with 1 active session?".to_owned() }
                    else { format!("Quit with {count} active sessions?") });
            }
            let limit = if quitting { 4 } else { 6 };
            let visible_items = count.min(limit);
            let overflow_items = usize::from(count > limit);
            let preview_height = (visible_items as f32 * 44.0 + overflow_items as f32 * 24.0 + 8.0)
                .min((ui.available_height() - 100.0).max(40.0));
            egui::ScrollArea::vertical().max_height(preview_height).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                for terminal in live.iter().take(limit) {
                    let info = &terminal.info;
                    ui.horizontal(|ui| {
                        if quitting {
                            ui.label(&info.name);
                        } else {
                            ui.strong(&info.name);
                        }
                        ui.label(egui::RichText::new(format!("· {}", info.protocol)).weak());
                    });
                    if !quitting {
                        ui.weak(&info.address);
                    }
                }
                if count > limit {
                    let remaining = count - limit;
                    ui.label(if use_zh { format!("… 以及另外 {remaining} 个会话") }
                        else { format!("… and {remaining} more sessions") });
                }
            });
            let connecting = live.iter().any(|terminal| terminal.connection == Connection::Connecting);
            let connected = live.iter().any(|terminal| terminal.connection == Connection::Connected);
            let description = egui::RichText::new(match (quitting, connecting, connected, count) {
                (true, ..) => tr("All connections will be disconnected and their terminal output discarded.", "所有连接将断开，并丢弃终端输出。"),
                (_, true, true, _) => tr("Connected sessions will be disconnected and their terminal output discarded. Connection attempts will be cancelled.", "已连接的会话将断开，终端输出将丢弃。正在连接的会话将取消。"),
                (_, true, false, 1) => tr("The connection attempt will be cancelled.", "连接尝试将取消。"),
                (_, true, false, _) => tr("The connection attempts will be cancelled.", "连接尝试将取消。"),
                (_, false, _, 1) => tr("The session will be disconnected and its terminal output discarded.", "会话将断开，终端输出将丢弃。"),
                _ => tr("The sessions will be disconnected and their terminal output discarded.", "会话将断开，终端输出将丢弃。"),
            });
            ui.label(if quitting { description } else { description.weak() });
            if quitting {
                ui.add_space(4.0);
            }
            ui.add(separator());
            crate::native_panel_style::footer_row(ui, |ui| {
                use crate::native_panel_style::{danger_button, secondary_button};
                let confirm_label = if quitting { tr("Quit", "退出") } else { tr("Close", "关闭") };
                let confirm = danger_button(ui, confirm_label, true);
                let cancel_label = tr("Cancel", "取消");
                let cancel = if quitting {
                    secondary_button(ui, cancel_label, true)
                } else {
                    ui.button(cancel_label)
                };
                if !quitting && !confirm.has_focus() && !cancel.has_focus() {
                    cancel.request_focus();
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if quitting {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let size = crate::native_panel_style::text_size(ui, -2.0);
                        let text_color = palette(self.preferences.theme).muted;
                        let key = |ui: &mut egui::Ui, label: &str| {
                            let visuals = ui.visuals();
                            let fill = visuals.faint_bg_color;
                            let stroke = visuals.widgets.inactive.bg_stroke;
                            let galley = ui.painter().layout_no_wrap(
                                label.to_owned(), egui::FontId::monospace(size), text_color,
                            );
                            let (rect, response) = ui.allocate_exact_size(
                                galley.size() + egui::vec2(10.0, 4.0), egui::Sense::hover(),
                            );
                            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
                            ui.painter().rect(rect, 3.0, fill, stroke, egui::StrokeKind::Inside);
                            ui.painter().galley(rect.center() - galley.size() / 2.0, galley, text_color);
                        };
                        key(ui, "Enter");
                        ui.label(egui::RichText::new(tr("to quit ·", "退出 ·")).size(size).color(text_color));
                        key(ui, "Esc");
                        ui.label(egui::RichText::new(tr("to cancel", "取消")).size(size).color(text_color));
                    } else {
                        ui.weak(tr("Enter to confirm · Esc to cancel", "Enter 确认 · Esc 取消"));
                    }
                });
                (confirm.clicked(), cancel.clicked())
            }).inner
        });
        let (confirm, cancel) = dialog.inner;
        if confirm || enter {
            match self.close_prompt.take() {
                Some(ClosePrompt::Quit) => {
                    self.quit_confirmed = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Some(ClosePrompt::Sessions(ids)) => {
                    for id in ids {
                        self.close_session(&id);
                    }
                }
                None => {}
            }
        } else if cancel || escape || dialog.should_close() {
            self.close_prompt = None;
        }
    }
}

#[derive(Clone, Copy)]
enum MenuDialog {
    ClearHistory,
    RestoreDefaults,
    About,
}

enum ClosePrompt {
    Sessions(Vec<String>),
    Quit,
}

impl eframe::App for NativeApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if !ui.input(|input| input.pointer.primary_down()) {
            self.filer_jobs
                .cancel_stage(self.filer_target.as_deref().unwrap_or_default());
        }
        self.poll_messages(ui.ctx());
        self.host_key_changes.retain(|(id, _)| {
            self.terminals
                .get(id)
                .is_some_and(|terminal| terminal.connection != Connection::Closed)
        });
        let ctx = ui.ctx().clone();
        self.update_command_activity();
        let use_zh = self.preferences.language.starts_with("zh");
        crate::native_panel_style::set_chinese(&ctx, use_zh);
        let tr = |en, zh| if use_zh { zh } else { en };
        if ctx.input(|input| input.viewport().close_requested())
            && !self.quit_confirmed
            && self
                .terminals
                .values()
                .any(|terminal| terminal.connection != Connection::Closed)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_prompt = Some(ClosePrompt::Quit);
        }
        let close_enter = matches!(self.close_prompt, Some(ClosePrompt::Quit))
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let close_escape = self.close_prompt.is_some()
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let modal_prompt = !self.host_key_changes.is_empty()
            || !self.auth_prompts.is_empty()
            || self.confirm_remove.is_some()
            || self.upload_dialog.is_some()
            || self.confirm_download.is_some()
            || self.filer_size_result.is_some()
            || self.pending_app_import.is_some()
            || self.pending_ssh_import.is_some()
            || self.save_session_profile.is_some()
            || self.settings_draft.is_some()
            || self.menu_dialog.is_some()
            || self.close_prompt.is_some()
            || self.profile_panel.has_open_modal()
            || self
                .terminals
                .values()
                .any(|terminal| terminal.interaction.prompt.is_some())
            || self.shortcut_dialog.is_some();
        #[cfg(target_os = "macos")]
        if !modal_prompt
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::MAC_CMD, egui::Key::Q))
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let prompt_enter = false;
        let prompt_escape = modal_prompt
            && self.close_prompt.is_none()
            && self.shortcut_dialog.is_none()
            && !self.profile_panel.has_open_modal()
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if let Some(dialog) = &mut self.shortcut_dialog {
            dialog.capture(&ctx, use_zh);
        } else {
            self.process_shortcuts(&ctx, !modal_prompt);
        }
        let mut preferences_changed = false;
        let mut file_action = None;
        let mut xmodem_request = None;
        let mut detach_tmux = false;
        let mut start_new_session = false;
        let mut close_active_session = false;
        let mut toggle_active_connection = false;
        let mut clear_terminal = false;
        let mut edit_terminal = None;
        let mut find_terminal = false;
        let mut find_next_match = false;
        let mut split_side = None;
        let mut visuals_changed = false;
        let mut reveal_current_directory = false;
        let mut session_delta = 0_i32;
        let mut pane_delta = 0_i32;
        let shortcut_bindings = self.preferences.shortcuts.clone();
        let colors = palette(self.preferences.theme);
        use crate::native_shortcuts::NativeShortcutCommand as Command;
        let shortcut_hint =
            |command| crate::native_shortcuts::binding_label(&shortcut_bindings, command);
        let header = egui::Panel::top("native-header")
            .exact_size(28.0)
            .frame(
                egui::Frame::NONE
                    .fill(colors.chrome)
                    .inner_margin(egui::Margin::symmetric(8, 1)),
            )
            .show(ui, |ui| {
                let header_rect = ui.max_rect();
                let menus = egui::MenuBar::new().ui(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.spacing_mut().button_padding = egui::vec2(6.0, 0.0);
                    if let Some(icon) = &self.app_icon {
                        let icon = ui.image((icon.id(), egui::Vec2::splat(16.0)));
                        if titlebar::CUSTOM_CAPTION
                            && icon.interact(egui::Sense::click()).double_clicked()
                        {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        ui.add_space(4.0);
                    }
                    titlebar::menu(
                        ui,
                        if use_zh { "会话" } else { "Session" },
                        &colors,
                        |ui| {
                            let hint = shortcut_hint(Command::NewSession);
                            if titlebar::menu_action_icon(
                                ui,
                                if use_zh {
                                    "新建会话…"
                                } else {
                                    "New Session…"
                                },
                                Some(&hint),
                                true,
                                crate::native_panel_style::Icon::Terminal,
                            )
                            .clicked()
                            {
                                start_new_session = true;
                                ui.close();
                            }
                            ui.separator();
                            for (command, label, delta) in [
                                (
                                    Command::PrevTab,
                                    if use_zh {
                                        "上一个会话"
                                    } else {
                                        "Previous Session"
                                    },
                                    -1,
                                ),
                                (
                                    Command::NextTab,
                                    if use_zh {
                                        "下一个会话"
                                    } else {
                                        "Next Session"
                                    },
                                    1,
                                ),
                            ] {
                                let hint = shortcut_hint(command);
                                if titlebar::menu_action_icon(
                                    ui,
                                    label,
                                    Some(&hint),
                                    true,
                                    if delta < 0 {
                                        crate::native_panel_style::Icon::Up
                                    } else {
                                        crate::native_panel_style::Icon::Down
                                    },
                                )
                                .clicked()
                                {
                                    session_delta = delta;
                                    ui.close();
                                }
                            }
                            for (command, label, delta) in [
                                (
                                    Command::PrevPane,
                                    if use_zh {
                                        "上一个窗格"
                                    } else {
                                        "Previous Pane"
                                    },
                                    -1,
                                ),
                                (
                                    Command::NextPane,
                                    if use_zh {
                                        "下一个窗格"
                                    } else {
                                        "Next Pane"
                                    },
                                    1,
                                ),
                            ] {
                                let hint = shortcut_hint(command);
                                if titlebar::menu_action_icon(
                                    ui,
                                    label,
                                    Some(&hint),
                                    true,
                                    if delta < 0 {
                                        crate::native_panel_style::Icon::Up
                                    } else {
                                        crate::native_panel_style::Icon::Down
                                    },
                                )
                                .clicked()
                                {
                                    pane_delta = delta;
                                    ui.close();
                                }
                            }
                            ui.separator();
                            let active_session =
                                self.active.as_ref().and_then(|id| self.terminals.get(id));
                            let connection_label =
                                match active_session.map(|session| session.connection) {
                                    Some(Connection::Connected) if use_zh => "断开会话",
                                    Some(Connection::Connected) => "Disconnect Session",
                                    _ if use_zh => "重新连接会话",
                                    _ => "Reconnect Session",
                                };
                            if titlebar::menu_action_icon(
                                ui,
                                connection_label,
                                None,
                                active_session.is_some_and(|session| {
                                    session.connection != Connection::Connecting
                                }),
                                crate::native_panel_style::Icon::Plug,
                            )
                            .clicked()
                            {
                                toggle_active_connection = true;
                                ui.close();
                            }
                            let hint = shortcut_hint(Command::CloseSession);
                            if titlebar::menu_action_icon(
                                ui,
                                if use_zh {
                                    "关闭会话"
                                } else {
                                    "Close Session"
                                },
                                Some(&hint),
                                self.active.is_some(),
                                crate::native_panel_style::Icon::Close,
                            )
                            .clicked()
                            {
                                close_active_session = true;
                                ui.close();
                            }
                            titlebar::menu_submenu_icon(
                                ui,
                                tr("File Transfer", "文件传输"),
                                crate::native_panel_style::Icon::Upload,
                                |ui| {
                                    let can_start = self.can_start_xmodem();
                                    for (label, request) in [
                                        (
                                            tr("Send via XMODEM…", "通过 XMODEM 发送…"),
                                            XmodemRequest::Send(
                                                crate::native_xmodem::BlockSize::Bytes128,
                                            ),
                                        ),
                                        (
                                            tr("Send via XMODEM-1K…", "通过 XMODEM-1K 发送…"),
                                            XmodemRequest::Send(
                                                crate::native_xmodem::BlockSize::Bytes1024,
                                            ),
                                        ),
                                        (
                                            tr("Receive via XMODEM…", "通过 XMODEM 接收…"),
                                            XmodemRequest::Receive,
                                        ),
                                    ] {
                                        let icon = if matches!(&request, XmodemRequest::Receive) {
                                            crate::native_panel_style::Icon::Download
                                        } else {
                                            crate::native_panel_style::Icon::Upload
                                        };
                                        if titlebar::menu_action_icon(
                                            ui, label, None, can_start, icon,
                                        )
                                        .clicked()
                                        {
                                            xmodem_request = Some(request);
                                            ui.close();
                                        }
                                    }
                                    if self
                                        .active
                                        .as_ref()
                                        .is_some_and(|id| self.xmodem.contains_key(id))
                                        && titlebar::menu_action_icon(
                                            ui,
                                            if use_zh {
                                                "取消 XMODEM 传输"
                                            } else {
                                                "Cancel Transfer"
                                            },
                                            None,
                                            true,
                                            crate::native_panel_style::Icon::Close,
                                        )
                                        .clicked()
                                    {
                                        xmodem_request = Some(XmodemRequest::Cancel);
                                        ui.close();
                                    }
                                    ui.separator();
                                    if titlebar::menu_action_icon(
                                        ui,
                                        if use_zh {
                                            "通过 ZMODEM 发送文件…"
                                        } else {
                                            "Send files with ZMODEM…"
                                        },
                                        None,
                                        true,
                                        crate::native_panel_style::Icon::Upload,
                                    )
                                    .clicked()
                                    {
                                        file_action = Some(4);
                                        ui.close();
                                    }
                                    if self
                                        .active
                                        .as_ref()
                                        .and_then(|id| self.zmodem.get(id))
                                        .is_some_and(ZmodemBridge::is_active)
                                        && titlebar::menu_action_icon(
                                            ui,
                                            if use_zh {
                                                "取消 ZMODEM 传输"
                                            } else {
                                                "Cancel ZMODEM transfer"
                                            },
                                            None,
                                            true,
                                            crate::native_panel_style::Icon::Close,
                                        )
                                        .clicked()
                                    {
                                        file_action = Some(5);
                                        ui.close();
                                    }
                                },
                            );
                            titlebar::menu_submenu_icon(
                                ui,
                                tr("Timestamp & Line", "时间戳和行号"),
                                crate::native_panel_style::Icon::Clock,
                                |ui| {
                                    for (mode, label) in [
                                        ("both", tr("Timestamp + Line Number", "时间戳和行号")),
                                        ("line", tr("Line Number Only", "仅行号")),
                                        ("time", tr("Timestamp Only", "仅时间戳")),
                                        ("off", tr("No Gutter", "不显示边栏")),
                                    ] {
                                        if titlebar::menu_radio(
                                            ui,
                                            self.preferences.gutter_mode == mode,
                                            label,
                                        )
                                        .clicked()
                                        {
                                            self.preferences.gutter_mode = mode.to_owned();
                                            preferences_changed = true;
                                            visuals_changed = true;
                                            ui.close();
                                        }
                                    }
                                },
                            );
                            ui.separator();
                            for (label, action) in [
                                (tr("Export Data…", "导出数据…"), 0),
                                (tr("Import Data…", "导入数据…"), 1),
                                (tr("Import OpenSSH Config…", "导入 OpenSSH 配置…"), 3),
                            ] {
                                if titlebar::menu_action_icon(
                                    ui,
                                    label,
                                    None,
                                    true,
                                    if action == 0 {
                                        crate::native_panel_style::Icon::Upload
                                    } else {
                                        crate::native_panel_style::Icon::Download
                                    },
                                )
                                .clicked()
                                {
                                    file_action = Some(action);
                                    ui.close();
                                }
                            }
                            if self
                                .active
                                .as_ref()
                                .and_then(|id| self.terminals.get(id))
                                .is_some_and(|session| session.tmux.is_active())
                            {
                                if titlebar::menu_action_icon(
                                    ui,
                                    if use_zh { "分离 tmux" } else { "Detach tmux" },
                                    None,
                                    true,
                                    crate::native_panel_style::Icon::Terminal,
                                )
                                .clicked()
                                {
                                    detach_tmux = true;
                                    ui.close();
                                }
                            }
                            ui.separator();
                            if titlebar::menu_action_icon(
                                ui,
                                if use_zh { "退出" } else { "Quit" },
                                None,
                                true,
                                crate::native_panel_style::Icon::Close,
                            )
                            .clicked()
                            {
                                file_action = Some(2);
                                ui.close();
                            }
                        },
                    );
                    titlebar::menu(ui, if use_zh { "编辑" } else { "Edit" }, &colors, |ui| {
                        for (command, label) in [
                            (Command::Copy, tr("Copy", "复制")),
                            (Command::Paste, tr("Paste", "粘贴")),
                            (Command::SelectAll, tr("Select All", "全选")),
                        ] {
                            let hint = shortcut_hint(command);
                            if titlebar::menu_action_icon(
                                ui,
                                label,
                                Some(&hint),
                                self.active.is_some(),
                                match command {
                                    Command::Copy => crate::native_panel_style::Icon::Copy,
                                    Command::Paste => crate::native_panel_style::Icon::Paste,
                                    _ => crate::native_panel_style::Icon::ListSelection,
                                },
                            )
                            .clicked()
                            {
                                edit_terminal = Some(command);
                                ui.close();
                            }
                        }
                        ui.separator();
                        if titlebar::menu_checkbox(
                            ui,
                            &mut self.preferences.copy_on_select,
                            tr("Copy on Select", "选中即复制"),
                            None,
                        )
                        .clicked()
                        {
                            preferences_changed = true;
                            visuals_changed = true;
                        }
                        if titlebar::menu_checkbox(
                            ui,
                            &mut self.preferences.paste_warning,
                            tr("Warn Before Multi-line Paste", "多行粘贴前警告"),
                            None,
                        )
                        .clicked()
                        {
                            preferences_changed = true;
                            visuals_changed = true;
                        }
                        titlebar::menu_submenu_icon(
                            ui,
                            tr("Programs Can Set Clipboard", "程序可设置剪贴板"),
                            crate::native_panel_style::Icon::Copy,
                            |ui| {
                                for (value, label) in [
                                    ("ask", tr("Ask", "询问")),
                                    ("allow", tr("Allow", "允许")),
                                    ("deny", tr("Deny", "拒绝")),
                                ] {
                                    if titlebar::menu_radio(
                                        ui,
                                        self.preferences.program_clipboard == value,
                                        label,
                                    )
                                    .clicked()
                                    {
                                        value.clone_into(&mut self.preferences.program_clipboard);
                                        preferences_changed = true;
                                        visuals_changed = true;
                                        ui.close();
                                    }
                                }
                            },
                        );
                        if !cfg!(target_os = "macos") {
                            ui.separator();
                            titlebar::menu_submenu_icon(
                                ui,
                                tr("Right Click", "右键操作"),
                                crate::native_panel_style::Icon::Move,
                                |ui| {
                                    for (value, label) in [
                                        ("menu", tr("Show Menu", "显示菜单")),
                                        (
                                            "copyPaste",
                                            if self.preferences.copy_on_select {
                                                tr("Paste", "粘贴")
                                            } else {
                                                tr("Copy or Paste", "复制或粘贴")
                                            },
                                        ),
                                    ] {
                                        if titlebar::menu_radio(
                                            ui,
                                            self.preferences.right_click_action == value,
                                            label,
                                        )
                                        .clicked()
                                        {
                                            value.clone_into(
                                                &mut self.preferences.right_click_action,
                                            );
                                            preferences_changed = true;
                                            ui.close();
                                        }
                                    }
                                },
                            );
                        }
                        ui.separator();
                        let hint = shortcut_hint(Command::Clear);
                        if titlebar::menu_action_icon(
                            ui,
                            tr("Clear Buffer", "清空终端内容"),
                            Some(&hint),
                            self.active.is_some(),
                            crate::native_panel_style::Icon::ClearAll,
                        )
                        .clicked()
                        {
                            clear_terminal = true;
                            ui.close();
                        }
                        ui.separator();
                        if titlebar::menu_checkbox(
                            ui,
                            &mut self.preferences.suggestions_enabled,
                            tr("Command Suggestions", "命令建议"),
                            None,
                        )
                        .clicked()
                        {
                            preferences_changed = true;
                        }
                        if titlebar::menu_action_icon(
                            ui,
                            tr("Clear Command History…", "清除命令历史…"),
                            None,
                            true,
                            crate::native_panel_style::Icon::History,
                        )
                        .clicked()
                        {
                            self.menu_dialog = Some(MenuDialog::ClearHistory);
                            ui.close();
                        }
                    });
                    titlebar::menu(ui, if use_zh { "搜索" } else { "Search" }, &colors, |ui| {
                        let hint = shortcut_hint(Command::Find);
                        if titlebar::menu_action_icon(
                            ui,
                            if use_zh { "查找…" } else { "Find…" },
                            Some(&hint),
                            self.active.is_some(),
                            crate::native_panel_style::Icon::Search,
                        )
                        .clicked()
                        {
                            find_terminal = true;
                            ui.close();
                        }
                        let hint = shortcut_hint(Command::FindNext);
                        if titlebar::menu_action_icon(
                            ui,
                            if use_zh {
                                "查找下一个"
                            } else {
                                "Find Next"
                            },
                            Some(&hint),
                            self.active.is_some(),
                            crate::native_panel_style::Icon::Down,
                        )
                        .clicked()
                        {
                            find_next_match = true;
                            ui.close();
                        }
                    });
                    titlebar::menu(ui, if use_zh { "视图" } else { "View" }, &colors, |ui| {
                        if titlebar::menu_checkbox(
                            ui,
                            &mut self.preferences.panels.sessions,
                            if use_zh { "会话" } else { "Session" },
                            Some(&shortcut_hint(Command::PanelSessions)),
                        )
                        .clicked()
                        {
                            preferences_changed = true;
                        }
                        if titlebar::menu_checkbox(
                            ui,
                            &mut self.preferences.panels.filer,
                            if use_zh { "文件管理器" } else { "Filer" },
                            Some(&shortcut_hint(Command::PanelFiler)),
                        )
                        .clicked()
                        {
                            preferences_changed = true;
                        }
                        if titlebar::menu_checkbox(
                            ui,
                            &mut self.preferences.panels.sender,
                            if use_zh { "命令发送器" } else { "Sender" },
                            Some(&shortcut_hint(Command::PanelSender)),
                        )
                        .clicked()
                        {
                            preferences_changed = true;
                        }
                        titlebar::menu_submenu_icon(
                            ui,
                            if use_zh {
                                "面板布局"
                            } else {
                                "Panel Layout"
                            },
                            crate::native_panel_style::Icon::CircuitBoard,
                            |ui| {
                                for (panel_index, (panel, panel_en, panel_zh)) in [
                                    ("sessions", "Session", "会话面板"),
                                    ("filer", "Filer", "文件管理器"),
                                    ("sender", "Sender", "命令发送器"),
                                ]
                                .into_iter()
                                .enumerate()
                                {
                                    if panel_index > 0 {
                                        ui.separator();
                                    }
                                    for (dock, dock_en, dock_zh) in [
                                        ("left", "Left", "左侧"),
                                        ("right", "Right", "右侧"),
                                        ("bottom", "Bottom", "底部"),
                                    ] {
                                        let label = if use_zh {
                                            format!("{panel_zh}放在{dock_zh}")
                                        } else {
                                            format!("{panel_en} on {dock_en}")
                                        };
                                        if titlebar::menu_radio(
                                            ui,
                                            panel_dock(&self.preferences, panel, "left") == dock,
                                            &label,
                                        )
                                        .clicked()
                                        {
                                            self.preferences
                                                .panel_docks
                                                .left
                                                .retain(|item| item != panel);
                                            self.preferences
                                                .panel_docks
                                                .right
                                                .retain(|item| item != panel);
                                            self.preferences
                                                .panel_docks
                                                .bottom
                                                .retain(|item| item != panel);
                                            match dock {
                                                "right" => self
                                                    .preferences
                                                    .panel_docks
                                                    .right
                                                    .push(panel.to_owned()),
                                                "bottom" => self
                                                    .preferences
                                                    .panel_docks
                                                    .bottom
                                                    .push(panel.to_owned()),
                                                _ => self
                                                    .preferences
                                                    .panel_docks
                                                    .left
                                                    .push(panel.to_owned()),
                                            }
                                            preferences_changed = true;
                                        }
                                    }
                                }
                                ui.separator();
                                if titlebar::menu_action_icon(
                                    ui,
                                    if use_zh {
                                        "重置面板布局"
                                    } else {
                                        "Reset Panel Layout"
                                    },
                                    None,
                                    true,
                                    crate::native_panel_style::Icon::Refresh,
                                )
                                .clicked()
                                {
                                    self.preferences.panel_docks = Default::default();
                                    preferences_changed = true;
                                    ui.close();
                                }
                            },
                        );
                        ui.separator();
                        let hint = shortcut_hint(Command::SplitRight);
                        if titlebar::menu_action_icon(
                            ui,
                            if use_zh {
                                "向右分栏"
                            } else {
                                "Split Right"
                            },
                            Some(&hint),
                            true,
                            crate::native_panel_style::Icon::CircuitBoard,
                        )
                        .clicked()
                        {
                            split_side = Some(Side::Right);
                            ui.close();
                        }
                        let hint = shortcut_hint(Command::SplitDown);
                        if titlebar::menu_action_icon(
                            ui,
                            if use_zh { "向下分栏" } else { "Split Down" },
                            Some(&hint),
                            true,
                            crate::native_panel_style::Icon::CircuitBoard,
                        )
                        .clicked()
                        {
                            split_side = Some(Side::Down);
                            ui.close();
                        }
                        ui.separator();
                        let hint = shortcut_hint(Command::RevealCwd);
                        if titlebar::menu_action_icon(
                            ui,
                            if use_zh {
                                "在文件管理器中显示工作目录"
                            } else {
                                "Reveal Working Directory in Filer"
                            },
                            Some(&hint),
                            true,
                            crate::native_panel_style::Icon::FolderOpen,
                        )
                        .clicked()
                        {
                            reveal_current_directory = true;
                            ui.close();
                        }
                        ui.separator();
                        titlebar::menu_submenu_icon(
                            ui,
                            if use_zh { "语言" } else { "Language" },
                            crate::native_panel_style::Icon::Info,
                            |ui| {
                                if titlebar::menu_radio(ui, !use_zh, "English").clicked() {
                                    self.preferences.language = "en".into();
                                    preferences_changed = true;
                                    ui.close();
                                }
                                if titlebar::menu_radio(ui, use_zh, "简体中文").clicked() {
                                    self.preferences.language = "zh-CN".into();
                                    preferences_changed = true;
                                    ui.close();
                                }
                            },
                        );
                        titlebar::menu_submenu_icon(
                            ui,
                            if use_zh { "主题" } else { "Theme" },
                            crate::native_panel_style::Icon::CircuitBoard,
                            |ui| {
                                for (theme, label) in [
                                    (Theme::Dark, "Dark"),
                                    (Theme::Light, "Light"),
                                    (Theme::SerialxDark, "Dark (serialX)"),
                                    (Theme::SerialxLight, "Light (serialX)"),
                                ] {
                                    if titlebar::menu_radio(
                                        ui,
                                        self.preferences.theme == theme,
                                        label,
                                    )
                                    .clicked()
                                    {
                                        self.preferences.theme = theme;
                                        visuals_changed = true;
                                        preferences_changed = true;
                                        ui.close();
                                    }
                                }
                            },
                        );
                        ui.separator();
                        if titlebar::menu_action_icon(
                            ui,
                            tr("Display Settings…", "显示设置…"),
                            None,
                            true,
                            crate::native_panel_style::Icon::Edit,
                        )
                        .clicked()
                        {
                            self.settings_draft = Some(self.preferences.clone());
                            ui.close();
                        }
                        if titlebar::menu_action_icon(
                            ui,
                            tr("Keyboard Shortcuts…", "键盘快捷键…"),
                            None,
                            true,
                            crate::native_panel_style::Icon::ListSelection,
                        )
                        .clicked()
                        {
                            self.shortcut_dialog =
                                Some(crate::native_shortcuts::ShortcutDialog::new(
                                    &self.preferences.shortcuts,
                                ));
                            ui.close();
                        }
                    });
                    titlebar::menu(ui, if use_zh { "帮助" } else { "Help" }, &colors, |ui| {
                        if titlebar::menu_action_icon(
                            ui,
                            tr("Tutorial", "使用教程"),
                            None,
                            true,
                            crate::native_panel_style::Icon::Info,
                        )
                        .clicked()
                        {
                            ctx.open_url(egui::OpenUrl::new_tab(
                                "https://miskin-lee.github.io/EdgeTerm/tutorial.html",
                            ));
                            ui.close();
                        }
                        if titlebar::menu_action_icon(
                            ui,
                            tr("Check for Updates…", "检查更新…"),
                            None,
                            true,
                            crate::native_panel_style::Icon::Refresh,
                        )
                        .clicked()
                        {
                            file_action = Some(6);
                            ui.close();
                        }
                        ui.separator();
                        if titlebar::menu_action_icon(
                            ui,
                            tr("Restore Default Settings…", "恢复默认设置…"),
                            None,
                            true,
                            crate::native_panel_style::Icon::Refresh,
                        )
                        .clicked()
                        {
                            self.menu_dialog = Some(MenuDialog::RestoreDefaults);
                            ui.close();
                        }
                        ui.separator();
                        if titlebar::menu_action_icon(
                            ui,
                            tr("About EdgeTerm", "关于 EdgeTerm"),
                            None,
                            true,
                            crate::native_panel_style::Icon::Info,
                        )
                        .clicked()
                        {
                            self.menu_dialog = Some(MenuDialog::About);
                            ui.close();
                        }
                    })
                    .rect
                    .right()
                });
                let title = self
                    .active
                    .as_ref()
                    .and_then(|id| self.terminals.get(id))
                    .map_or_else(
                        || "EdgeTerm".to_owned(),
                        |session| format!("{} - EdgeTerm", session.info.name),
                    );
                if let Some(side) = titlebar::show(
                    ui,
                    header_rect,
                    menus.inner,
                    &title,
                    &colors,
                    self.active.is_some(),
                    use_zh,
                ) {
                    split_side = Some(side);
                }
                ui.painter().hline(
                    header_rect.x_range(),
                    header_rect.bottom(),
                    egui::Stroke::new(1.0, colors.border),
                );
            });
        if session_delta != 0 {
            self.cycle_session(session_delta);
        }
        if let Some(request) = xmodem_request {
            self.handle_xmodem_request(request);
        }
        if detach_tmux {
            if let Some(session) = self
                .active
                .as_ref()
                .and_then(|id| self.terminals.get_mut(id))
            {
                session.tmux.detach();
            }
        }
        if pane_delta != 0 {
            if let Some(pane_id) = self.layout.adjacent_pane(&self.active_pane, pane_delta) {
                self.activate_pane(&pane_id);
            }
        }
        match file_action {
            Some(0) => self.export_app_data(),
            Some(1) => self.choose_app_data_import(),
            Some(2) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Some(3) => self.choose_ssh_config_import(),
            Some(4) => {
                if self.active.is_none() {
                    self.notice = Some(NativeNotice {
                        level: NoticeLevel::Failure,
                        text: "Open a session before sending files with ZMODEM".into(),
                    });
                } else if let Some(paths) = rfd::FileDialog::new()
                    .set_title(if use_zh {
                        "选择要发送的文件"
                    } else {
                        "Choose Files to Send"
                    })
                    .set_directory(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
                    .pick_files()
                {
                    self.start_zmodem_send(paths);
                }
            }
            Some(5) => {
                if let Some(id) = self.active.clone() {
                    self.cancel_zmodem(&id);
                }
            }
            Some(6) => self.handle_update_action(UpdateAction::Check),
            _ => {}
        }
        if let Some(side) = split_side {
            self.split_active_pane(side);
        }
        if visuals_changed {
            apply_visuals(
                &ctx,
                self.preferences.theme,
                self.preferences.panel_font_size,
            );
            let config = self.terminal_config();
            for terminal in self.terminals.values_mut() {
                terminal.config = config.clone();
            }
        }
        if reveal_current_directory {
            self.reveal_active_cwd();
        }
        if start_new_session {
            self.start_new_session();
        }
        if toggle_active_connection {
            if let Some(id) = self.active.clone() {
                self.toggle_connection(&id);
            }
        }
        if close_active_session {
            if let Some(id) = self.active.clone() {
                self.request_close_sessions(vec![id]);
            }
        }
        if clear_terminal {
            self.clear_active_terminal();
        }
        if let Some(command) = edit_terminal {
            self.terminal_edit(&ctx, command);
        }
        if find_terminal || find_next_match {
            self.search_active_terminal(find_next_match);
        }
        if preferences_changed {
            if let Err(error) = self.preferences.save() {
                self.notice = Some(NativeNotice {
                    level: NoticeLevel::Failure,
                    text: format!("Could not save preferences: {error}"),
                });
            }
        }
        let ssh_groups: Vec<_> = self
            .state
            .store
            .list_groups()
            .into_iter()
            .filter(|group| group.kind == crate::model::SessionKind::Ssh)
            .collect();
        let mut ssh_decision = None;
        if let Some((preview, selected, include_new, include_existing, group_id)) =
            self.pending_ssh_import.as_mut()
        {
            let modal = egui::Modal::new(egui::Id::unique("native-ssh-import")).show(&ctx, |ui| {
                crate::native_panel_style::dialog_shell(ui);
                ui.set_width(import_modal_width(ctx.content_rect().width()));
                ui.set_max_height(ctx.content_rect().height() * 0.86);
                ui.heading(tr("Import OpenSSH config", "导入 OpenSSH 配置"));
                ui.separator();
                egui::ScrollArea::vertical().max_height((ui.available_height() - 120.0).max(40.0)).show(ui, |ui| {
                    ui.weak(tr("Source file", "来源文件"));
                    ui.add(egui::Label::new(&preview.path).wrap());
                    let new_count = preview.entries.iter().zip(selected.iter()).filter(|(entry, checked)| entry.existing_id.is_none() && **checked).count();
                    let update_count = preview.entries.iter().zip(selected.iter()).filter(|(entry, checked)| entry.existing_id.is_some() && **checked).count();
                    ui.horizontal(|ui| {
                        ui.checkbox(include_new, tr("Include new", "包含新会话"));
                        ui.checkbox(include_existing, tr("Update existing", "更新已有会话"));
                    });
                    for (entry, selected) in preview.entries.iter().zip(selected.iter_mut()) {
                        let existing = entry.existing_id.is_some();
                        let category_enabled = if existing { *include_existing } else { *include_new };
                        let status = if existing { tr("Update existing", "更新已有会话") } else { tr("New", "新增") };
                        ui.add_enabled_ui(category_enabled, |ui| {
                            ui.horizontal(|ui| {
                                ui.checkbox(selected, "");
                                ui.vertical(|ui| {
                                    ui.strong(&entry.alias);
                                    ui.weak(format!("{}@{}:{} · {status}", entry.username, entry.host, entry.port));
                                });
                            });
                        });
                    }
                    let group_name = group_id.as_ref().and_then(|id| ssh_groups.iter().find(|group| &group.id == id))
                        .map(|group| group.name.as_str()).unwrap_or(tr("No group", "无分组"));
                    egui::ComboBox::from_label(tr("Save under group", "保存到分组"))
                        .selected_text(group_name).show_ui(ui, |ui| {
                            ui.selectable_value(group_id, None, tr("No group", "无分组"));
                            for group in &ssh_groups { ui.selectable_value(group_id, Some(group.id.clone()), &group.name); }
                        });
                    let selected_new = if *include_new { new_count } else { 0 };
                    let selected_updates = if *include_existing { update_count } else { 0 };
                    let selected_total = selected_new + selected_updates;
                    ui.label(format!("{}: {selected_total}  ·  {}: {selected_new}  ·  {}: {selected_updates}",
                        tr("Selected", "已选"), tr("New", "新增"), tr("Updates", "更新")));
                });
                ui.separator();
                crate::native_panel_style::footer_row(ui, |ui| {
                    let new_count = preview.entries.iter().zip(selected.iter()).filter(|(entry, checked)| entry.existing_id.is_none() && **checked).count();
                    let update_count = preview.entries.iter().zip(selected.iter()).filter(|(entry, checked)| entry.existing_id.is_some() && **checked).count();
                    let selected_total = (if *include_new { new_count } else { 0 }) + (if *include_existing { update_count } else { 0 });
                    let import = crate::native_panel_style::primary(ui, tr("Import selected", "导入选中项"), selected_total > 0);
                    if import.clicked() { ssh_decision = Some(true); }
                    let cancel = ui.button(tr("Cancel", "取消"));
                    if std::mem::take(&mut self.ssh_import_cancel_focus) { cancel.request_focus(); }
                    if cancel.clicked() { ssh_decision = Some(false); }
                });
            });
            if modal.should_close() || (modal.is_top_modal && prompt_escape) {
                ssh_decision = Some(false);
            }
        }
        match ssh_decision {
            Some(true) => self.apply_ssh_config_import(),
            Some(false) => self.pending_ssh_import = None,
            None => {}
        }
        if let Some(data) = &self.pending_app_import {
            let preview = native_services::preview_app_data_import(&self.state, data);
            let modal = egui::Modal::new(egui::Id::unique("native-app-import")).show(&ctx, |ui| {
                crate::native_panel_style::dialog_shell(ui);
                ui.set_width(import_modal_width(ctx.content_rect().width()));
                ui.set_max_height(ctx.content_rect().height() * 0.86);
                ui.heading(tr("Import EdgeTerm data", "导入 EdgeTerm 数据"));
                ui.separator();
                egui::ScrollArea::vertical().max_height((ui.available_height() - 150.0).max(40.0)).show(ui, |ui| {
                    let category = |ui: &mut egui::Ui, title: &str, additions: &[String], replacements: &[String], skipped: &[String]| {
                        egui::CollapsingHeader::new(format!("{title} · {} {} · {} {} · {} {}", additions.len(), tr("additions", "新增"), replacements.len(), tr("replacements", "替换"), skipped.len(), tr("skipped", "跳过")))
                            .default_open(true).show(ui, |ui| {
                                if additions.is_empty() && replacements.is_empty() && skipped.is_empty() { ui.label(tr("No items", "没有条目")); }
                                for name in additions { ui.label(format!("{}  {name}", tr("Add", "新增"))); }
                                for name in replacements { ui.label(format!("{}  {name}", tr("Replace same ID", "替换相同 ID"))); }
                                for name in skipped { ui.label(format!("{}  {}", tr("Skipped by import rules", "根据导入规则跳过"), if name.is_empty() { tr("(unnamed)", "（无名称）") } else { name })); }
                            });
                    };
                    category(ui, tr("Profiles", "会话配置"), &preview.profiles.additions, &preview.profiles.replacements, &preview.profiles.skipped);
                    category(ui, tr("Groups", "分组"), &preview.groups.additions, &preview.groups.replacements, &preview.groups.skipped);
                    category(ui, tr("Sender commands", "发送器命令"), &preview.sender_commands.additions, &preview.sender_commands.replacements, &preview.sender_commands.skipped);
                    ui.label(tr("Items present only on this device remain unchanged.", "仅存在于此设备的条目会保留。"));
                    ui.label(tr("Credentials from the file are not imported; credentials already saved on this device remain local.", "不会导入文件中的凭据；此设备上已保存的凭据仍保留在本机。"));
                    if !preview.credential_target_changes.is_empty() {
                        ui.separator();
                        ui.label(egui::RichText::new(tr("Credential impact requires separate confirmation", "凭据影响需要单独确认")).strong());
                        ui.label(tr("For same-ID profiles whose connection type, host, port, username, private key file, or authentication method changes, saved credentials remain local and are still looked up by session ID. They may therefore be reused for the changed target or authentication method.",
                            "对于连接类型、主机、端口、用户名、私钥文件路径或身份验证方式发生变化的相同 ID 配置，已保存的凭据仍保留在本机，并继续按会话 ID 查找。因此这些凭据可能会用于更改后的目标或身份验证方式。"));
                        for name in &preview.credential_target_changes { ui.label(format!("• {name}")); }
                        ui.checkbox(&mut self.import_credential_ack, tr("I understand and want to continue", "我已了解并希望继续"));
                    }
                    if data.settings.is_some() {
                        ui.checkbox(&mut self.import_settings, tr("Import settings, including clipboard security preferences", "导入设置（包括剪贴板安全选项）"));
                    } else {
                        ui.label(tr("The file contains no application settings.", "文件中没有应用设置。"));
                    }
                });
                ui.separator();
                crate::native_panel_style::footer_row(ui, |ui| {
                    let can_import = preview.credential_target_changes.is_empty() || self.import_credential_ack;
                    let import = ui.add_enabled_ui(can_import, |ui| crate::native_panel_style::primary(ui, tr("Import", "导入"), true)).inner;
                    let cancel = ui.button(tr("Cancel", "取消"));
                    if std::mem::take(&mut self.app_import_cancel_focus) { cancel.request_focus(); }
                    (import.clicked(), cancel.clicked())
                })
            });
            let (confirm, cancel) = modal.inner.inner;
            if confirm {
                let import_settings = self.import_settings;
                self.apply_app_data_import(&ctx, import_settings);
                self.import_credential_ack = false;
            } else if cancel || modal.should_close() || (modal.is_top_modal && prompt_escape) {
                self.pending_app_import = None;
                self.import_settings = false;
                self.import_credential_ack = false;
            }
        }
        let notice_timer_id = ui.scope_id().with(egui::IdSalt::new("native-notice-timer"));
        let notice_overlay_id = ui.scope_id().with(egui::IdSalt::new("native-notice-overlay"));
        if let Some(notice) = &self.notice {
            let now = Instant::now();
            let started_at = ctx.data_mut(|data| {
                match data.get_temp::<(NoticeLevel, String, Instant)>(notice_timer_id) {
                    Some((level, text, started_at)) if level == notice.level && text == notice.text => started_at,
                    _ => {
                        data.insert_temp(notice_timer_id, (notice.level, notice.text.clone(), now));
                        now
                    }
                }
            });
            let duration = notice.level.display_duration();
            let remaining = duration.saturating_sub(now.saturating_duration_since(started_at));
            if remaining.is_zero() {
                self.notice = None;
                ctx.data_mut(|data| data.remove::<(NoticeLevel, String, Instant)>(notice_timer_id));
            } else {
                ctx.request_repaint_after(remaining);
                use crate::native_panel_style::{draw_icon, Icon};
                let (icon, title, accent) = match notice.level {
                    NoticeLevel::Connection => (Icon::Refresh, tr("Connection", "连接"), colors.accent),
                    NoticeLevel::Success => (
                        Icon::Check,
                        tr("Success", "成功"),
                        crate::native_panel_style::color(if ui.visuals().dark_mode { 0x3fb950 } else { 0x15803d }),
                    ),
                    NoticeLevel::Failure => (Icon::Alert, tr("Failed", "失败"), colors.danger),
                };
                let dismiss = egui::Area::new(notice_overlay_id)
                    .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-12.0, header.response.rect.height() + 10.0))
                    .order(egui::Order::Foreground)
                    .show(&ctx, |ui| {
                        let card = egui::Frame::popup(ui.style())
                            .fill(colors.panel.lerp_to_gamma(accent, 0.05))
                            .stroke(egui::Stroke::new(1.0, colors.strong_border.lerp_to_gamma(accent, 0.24)))
                            .corner_radius(10)
                            .inner_margin(egui::Margin { left: 16, right: 10, top: 12, bottom: 12 })
                            .show(ui, |ui| {
                                ui.set_width((ctx.content_rect().width() - 48.0).clamp(80.0, 320.0));
                                ui.spacing_mut().item_spacing.x = 11.0;
                                ui.horizontal_top(|ui| {
                                    let (_, badge) = ui.allocate_space(egui::Vec2::splat(30.0));

                                    let close_size = egui::Vec2::splat(24.0);
                                    let text_width = ui.available_width() - close_size.x - ui.spacing().item_spacing.x;
                                    ui.vertical(|ui| {
                                        ui.set_width(text_width);
                                        ui.spacing_mut().item_spacing.y = 4.0;
                                        ui.add_space(1.0);
                                        ui.label(egui::RichText::new(title).color(colors.text).size(12.0).strong());
                                        egui::ScrollArea::vertical().max_height(120.0).auto_shrink([false, true]).show(ui, |ui| {
                                            ui.add(egui::Label::new(egui::RichText::new(&notice.text).color(colors.text).size(12.0)).wrap());
                                        });
                                    });
                                    let dismiss = ui.add_sized(close_size, egui::Button::new("×").frame_when_inactive(false).corner_radius(6))
                                        .on_hover_text(tr("Dismiss", "关闭提示"))
                                        .clicked();
                                    (badge.center().x, dismiss)
                                }).inner
                            });
                        let rect = card.response.rect;
                        let (badge_x, dismiss) = card.inner;
                        let badge_center = egui::pos2(badge_x, rect.center().y);
                        ui.painter().circle_filled(badge_center, 14.0, accent);
                        draw_icon(ui, badge_center, icon, colors.panel);
                        let indicator = egui::Rect::from_min_max(
                            rect.left_top() + egui::vec2(5.0, 12.0),
                            rect.left_bottom() + egui::vec2(8.0, -12.0),
                        );
                        ui.painter().rect_filled(indicator, 2, accent);
                        dismiss
                    }).inner;
                if dismiss {
                    self.notice = None;
                    ctx.data_mut(|data| data.remove::<(NoticeLevel, String, Instant)>(notice_timer_id));
                }
            }
        } else {
            ctx.data_mut(|data| data.remove::<(NoticeLevel, String, Instant)>(notice_timer_id));
        }

        self.sync_filer_target();
        let filer_rect = self.show_docks(ui, frame, &colors, use_zh);
        self.sync_filer_target();
        self.poll_sender_runs(&ctx);
        let (drop_position, dropped_files) = ctx.input_mut(|input| {
            (
                input
                    .pointer
                    .hover_pos()
                    .or_else(|| input.pointer.interact_pos()),
                std::mem::take(&mut input.raw.dropped_files),
            )
        });
        if let (Some(rect), Some(position)) = (filer_rect, drop_position) {
            if self.filer_accepts_drop() && rect.contains(position) && !dropped_files.is_empty() {
                let files: Vec<_> = dropped_files
                    .into_iter()
                    .map(|file| file.path().to_path_buf())
                    .filter(|path| path.exists())
                    .collect();
                self.upload_filer_sources(files, self.filer_path.clone());
            }
        }
        if let Some((path, is_dir)) = self.ready_drag.take() {
            if !ctx.input(|input| input.pointer.primary_down())
                || !self.start_file_drag(frame, path.clone(), is_dir)
            {
                if let Err(error) = fs_local::remove_drag_staging(&path) {
                    eprintln!("EdgeTerm: could not remove failed drag staging: {error}");
                }
            }
        }

        self.show_workspace(ui, &palette(self.preferences.theme), use_zh);
        self.show_terminal_prompt(&ctx, use_zh);
        self.show_menu_dialog(&ctx, use_zh, prompt_escape);
        if let Some(mut profile) = self.save_session_profile.take() {
            let modal =
                egui::Modal::new(egui::Id::unique("native-save-session")).show(&ctx, |ui| {
                    crate::native_panel_style::dialog_shell(ui);
                    ui.set_width(app_modal_width(ctx.content_rect().width(), 460.0));
                    ui.spacing_mut().item_spacing.y = 10.0;
                    ui.heading(if use_zh {
                        "保存会话"
                    } else {
                        "Save Session"
                    });
                    ui.separator();
                    ui.label(if use_zh {
                        "会话名称"
                    } else {
                        "Session name"
                    });
                    let name = ui.add(
                        egui::TextEdit::singleline(&mut profile.name)
                            .desired_width(f32::INFINITY)
                            .return_key(None),
                    );
                    ui.add_space(8.0);
                    crate::native_panel_style::footer_row(ui, |ui| {
                        let save = ui
                            .add_enabled_ui(!profile.name.trim().is_empty(), |ui| {
                                crate::native_panel_style::primary(
                                    ui,
                                    if use_zh { "保存" } else { "Save" },
                                    true,
                                )
                            })
                            .inner;
                        let cancel = ui.button(if use_zh { "取消" } else { "Cancel" });
                        if !name.has_focus() && !save.has_focus() && !cancel.has_focus() {
                            cancel.request_focus();
                        }
                        (save.clicked(), cancel.clicked())
                    })
                    .inner
                });
            if modal.inner.0 {
                profile.id.clear();
                self.apply_action(NativeSessionAction::Create(profile));
            } else if !modal.inner.1
                && !modal.should_close()
                && !(modal.is_top_modal && prompt_escape)
            {
                self.save_session_profile = Some(profile);
            }
        }
        if let Some(mut draft) = self.settings_draft.take() {
            let modal =
                egui::Modal::new(egui::Id::unique("native-display-settings")).show(&ctx, |ui| {
                    crate::native_panel_style::dialog_shell(ui);
                    ui.set_width(app_modal_width(ctx.content_rect().width(), 500.0));
                    ui.set_max_height(ctx.content_rect().height() * 0.86);
                    ui.spacing_mut().item_spacing.y = 10.0;
                    ui.heading(if use_zh {
                        "显示设置"
                    } else {
                        "Display Settings"
                    });
                    ui.separator();
                    NativeSettingsPanel::show(ui, &mut draft)
                });
            if let Some(action) = modal.inner {
                self.apply_settings_action(action, &ctx);
            } else if !modal.should_close() && !(modal.is_top_modal && prompt_escape) {
                self.settings_draft = Some(draft);
            }
        }
        if let Some(dialog) = &mut self.shortcut_dialog {
            if let Some(result) = dialog.show(&ctx, use_zh) {
                self.shortcut_dialog = None;
                if let Some(bindings) = result {
                    let mut preferences = self.preferences.clone();
                    preferences.shortcuts = bindings;
                    self.apply_settings_action(SettingsAction::Save(preferences), &ctx);
                }
            }
        }
        if let Some((name, is_dir, size)) = &self.filer_size_result {
            let modal = egui::Modal::new(egui::Id::unique("native-filer-size")).show(&ctx, |ui| {
                crate::native_panel_style::dialog_shell(ui);
                ui.set_width(app_modal_width(ctx.content_rect().width(), 460.0));
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.heading(tr("Calculated size", "计算结果"));
                ui.separator();
                ui.add(egui::Label::new(name).wrap());
                let label = if *is_dir {
                    tr("Folder size", "文件夹大小")
                } else {
                    tr("File size", "文件大小")
                };
                egui::Frame::group(ui.style())
                    .fill(ui.visuals().faint_bg_color)
                    .inner_margin(egui::Margin::symmetric(16, 14))
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new(label).weak().size(14.0));
                        ui.label(
                            egui::RichText::new(crate::native_filer::format_bytes(*size))
                                .strong()
                                .size(30.0)
                                .color(ui.visuals().text_color()),
                        );
                    });
                ui.separator();
                crate::native_panel_style::footer_row(ui, |ui| {
                    crate::native_panel_style::primary(ui, tr("OK", "确定"), true).clicked()
                })
                .inner
            });
            if modal.inner
                || modal.should_close()
                || (modal.is_top_modal && (prompt_enter || prompt_escape))
            {
                self.filer_size_result = None;
            }
        }
        if let Some((path, is_dir)) = self.confirm_remove.clone() {
            let modal =
                egui::Modal::new(egui::Id::unique("native-delete-entry")).show(&ctx, |ui| {
                    crate::native_panel_style::dialog_shell(ui);
                    ui.set_width(app_modal_width(ctx.content_rect().width(), 460.0));
                    ui.set_max_height(ctx.content_rect().height() * 0.78);
                    ui.spacing_mut().item_spacing.y = 10.0;
                    ui.heading(if is_dir {
                        tr("Delete Folder", "删除文件夹")
                    } else {
                        tr("Delete File", "删除文件")
                    });
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .max_height((ui.available_height() - 80.0).max(40.0))
                        .show(ui, |ui| {
                            ui.strong(if use_zh {
                                format!("确定删除 {path}？")
                            } else {
                                format!("Delete {path}?")
                            });
                            ui.label(if is_dir {
                                tr("Only an empty folder can be deleted.", "只能删除空文件夹。")
                            } else {
                                tr("The file will be removed.", "文件将被删除。")
                            });
                            ui.weak(tr("This cannot be undone.", "此操作无法撤销。"));
                        });
                    ui.separator();
                    crate::native_panel_style::footer_row(ui, |ui| {
                        let confirm = crate::native_panel_style::danger_button(
                            ui,
                            tr("Delete", "删除"),
                            true,
                        );
                        let cancel = ui.button(tr("Cancel", "取消"));
                        if !confirm.has_focus() && !cancel.has_focus() {
                            cancel.request_focus();
                        }
                        (confirm.clicked(), cancel.clicked())
                    })
                    .inner
                });
            if modal.inner.1 || (modal.is_top_modal && prompt_escape) || modal.should_close() {
                self.confirm_remove = None;
            } else if modal.inner.0 || (modal.is_top_modal && prompt_enter) {
                self.confirm_remove = None;
                self.run_filer_operation(FilerOperation::Remove(path, is_dir));
            }
        }
        if let Some(confirmation) = self.confirm_download.take() {
            if self.filer_target.as_deref() == Some(&confirmation.session_id) {
                let modal =
                    egui::Modal::new(egui::Id::unique("native-filer-download")).show(&ctx, |ui| {
                        crate::native_panel_style::dialog_shell(ui);
                        ui.set_width(app_modal_width(ctx.content_rect().width(), 460.0));
                        ui.set_max_height(ctx.content_rect().height() * 0.78);
                        ui.spacing_mut().item_spacing.y = 10.0;
                        ui.heading(tr("Download", "下载"));
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .max_height((ui.available_height() - 90.0).max(40.0))
                            .show(ui, |ui| {
                                ui.strong(if confirmation.merge {
                                    tr("Existing folders will be merged.", "现有文件夹将合并。")
                                } else {
                                    tr(
                                        "Same-name files will be replaced; folders will be merged.",
                                        "同名文件将被替换；文件夹将合并。",
                                    )
                                });
                                ui.add(egui::Label::new(&confirmation.message).wrap());
                            });
                        ui.separator();
                        crate::native_panel_style::footer_row(ui, |ui| {
                            let label = if confirmation.merge {
                                tr("Merge", "合并")
                            } else {
                                tr("Replace", "替换")
                            };
                            let confirm = if confirmation.merge {
                                crate::native_panel_style::primary(ui, label, true)
                            } else {
                                crate::native_panel_style::danger_button(ui, label, true)
                            };
                            let cancel = ui.button(tr("Cancel", "取消"));
                            if !confirm.has_focus() && !cancel.has_focus() {
                                cancel.request_focus();
                            }
                            (confirm.clicked(), cancel.clicked())
                        })
                        .inner
                    });
                if modal.inner.0 || (modal.is_top_modal && prompt_enter) {
                    self.start_remote_transfer(
                        confirmation.session_id,
                        TransferDirection::Download,
                        confirmation.files,
                    );
                } else if !modal.inner.1
                    && !(modal.is_top_modal && prompt_escape)
                    && !modal.should_close()
                {
                    self.confirm_download = Some(confirmation);
                }
            }
        }
        if let Some(directory) = self.upload_dialog.clone() {
            let modal = egui::Modal::new(egui::Id::unique("native-upload")).show(&ctx, |ui| {
                crate::native_panel_style::dialog_shell(ui);
                ui.set_width(app_modal_width(ctx.content_rect().width(), 460.0));
                ui.set_max_height(ctx.content_rect().height() * 0.78);
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.heading(tr("Upload Files", "上传文件"));
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height((ui.available_height() - 80.0).max(40.0))
                    .show(ui, |ui| {
                        ui.strong(tr("Upload destination", "上传目标"));
                        ui.add(
                            egui::Label::new(if use_zh {
                                format!("上传到 {directory}")
                            } else {
                                format!("Upload into {directory}")
                            })
                            .wrap(),
                        );
                    });
                ui.separator();
                crate::native_panel_style::footer_row(ui, |ui| {
                    let cancel = ui.button(tr("Cancel", "取消"));
                    let folder = ui.button(tr("Choose folders", "选择文件夹"));
                    let files = crate::native_panel_style::primary(
                        ui,
                        tr("Choose files", "选择文件"),
                        true,
                    );
                    if !files.has_focus() && !folder.has_focus() && !cancel.has_focus() {
                        cancel.request_focus();
                    }
                    (files.clicked(), folder.clicked(), cancel.clicked())
                })
                .inner
            });
            let (files_selected, folder_selected, cancel) = modal.inner;
            let cancelled = cancel || (modal.is_top_modal && prompt_escape) || modal.should_close();
            if files_selected || folder_selected {
                self.upload_dialog = None;
                let dialog = rfd::FileDialog::new()
                    .set_title(if use_zh {
                        if folder_selected {
                            "选择要上传的文件夹"
                        } else {
                            "选择要上传的文件"
                        }
                    } else if folder_selected {
                        "Choose Folders to Upload"
                    } else {
                        "Choose Files to Upload"
                    })
                    .set_directory(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
                let sources = if folder_selected {
                    dialog.pick_folders()
                } else {
                    dialog.pick_files()
                };
                if let Some(sources) = sources {
                    self.upload_filer_sources(sources, directory);
                }
            } else if cancelled {
                self.upload_dialog = None;
            }
        }
        if let Some((id, change)) = self.host_key_changes.front().cloned() {
            let modal = egui::Modal::new(egui::Id::unique("native-host-key-change")).show(&ctx, |ui| {
                crate::native_panel_style::dialog_shell(ui);
                ui.set_width(app_modal_width(ctx.content_rect().width(), 520.0));
                ui.set_max_height(ctx.content_rect().height() * 0.86);
                ui.spacing_mut().item_spacing.y = 10.0;
                let tab_name = self.terminals.get(&id).map(|session| session.info.name.as_str()).unwrap_or(&id);
                ui.heading(tr("SSH Host Key Changed", "SSH 主机密钥已更改"));
                ui.weak(tab_name);
                ui.separator();
                let mut copy_focused = false;
                egui::ScrollArea::vertical().max_height((ui.available_height() - 80.0).max(40.0)).show(ui, |ui| {
                    ui.add(egui::Label::new(if use_zh { format!("会话 {tab_name} 连接到 {}:{} 时，主机密钥与已记录的密钥不同。", change.host, change.port) }
                        else { format!("Session {tab_name} received a host key that differs from the recorded key for {}:{}.", change.host, change.port) }).wrap());
                    ui.label(format!("{} · {}", tr("New fingerprint", "新指纹"), change.key_type));
                    egui::Frame::group(ui.style()).fill(ui.visuals().faint_bg_color).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            egui::ScrollArea::horizontal().id_salt("host-key-fingerprint").show(ui, |ui| {
                                ui.monospace(egui::RichText::new(&change.fingerprint).strong().color(ui.visuals().warn_fg_color));
                            });
                            let copy = ui.button(tr("Copy", "复制"));
                            copy_focused = copy.has_focus();
                            if copy.clicked() { ctx.copy_text(change.fingerprint.clone()); }
                        });
                    });
                    ui.add(egui::Label::new(format!("{} · {}:{}", tr("Known-hosts entry", "known_hosts 记录"), change.known_hosts, change.line)).wrap());
                    let key_family = ["ed25519", "ecdsa", "rsa"].into_iter().find(|family| change.key_type.contains(family)).unwrap_or("<type>");
                    ui.separator();
                    ui.strong(tr("Verify before accepting", "接受前请先核验"));
                    ui.label(tr("Use a trusted channel to ask the server administrator for the host-key fingerprint, then compare it with the fingerprint above.",
                        "请通过可信渠道向服务器管理员确认主机密钥指纹，并与上方指纹逐字核对。"));
                    egui::Frame::group(ui.style()).fill(ui.visuals().faint_bg_color).inner_margin(egui::Margin::symmetric(10, 8)).show(ui, |ui| {
                        egui::ScrollArea::horizontal().id_salt("host-key-command").show(ui, |ui| {
                            ui.monospace(format!("ssh-keygen -lf /etc/ssh/ssh_host_{key_family}_key.pub"));
                        });
                    });
                    ui.strong(tr("What acceptance does", "接受后的影响"));
                    ui.label(tr("Accepting replaces the host key recorded for this host. Continue only if the fingerprint has been independently verified.",
                        "接受后将替换此主机已记录的密钥。只有在通过独立渠道核验指纹后才应继续。"));
                });
                ui.separator();
                crate::native_panel_style::footer_row(ui, |ui| {
                    let accept = crate::native_panel_style::danger_button(ui, tr("Accept New Key", "接受新密钥"), true);
                    let cancel = ui.button(tr("Cancel", "取消"));
                    if !accept.has_focus() && !cancel.has_focus() && !copy_focused { cancel.request_focus(); }
                    (accept.clicked(), cancel.clicked())
                }).inner
            });
            if modal.inner.1 || (modal.is_top_modal && prompt_escape) || modal.should_close() {
                self.host_key_changes.pop_front();
                self.end_connection(&id, tr("Connection cancelled", "已取消连接").into());
            } else if modal.inner.0 {
                match native_services::accept_host_key(change.host, change.port, change.public_key)
                {
                    Ok(()) => {
                        self.host_key_changes.pop_front();
                        self.connect_session(&id);
                    }
                    Err(error) => {
                        self.notice = Some(NativeNotice {
                            level: NoticeLevel::Failure,
                            text: format!(
                                "{}: {error}",
                                tr("Could not accept host key", "无法接受主机密钥")
                            ),
                        })
                    }
                }
            }
        }
        let mut zmodem_decision = None;
        let mut zmodem_cancel = None;
        if let Some(offer) = self.zmodem_offer.front() {
            egui::Window::new(tr("Incoming ZMODEM File", "收到 ZMODEM 文件"))
                .collapsible(false)
                .resizable(false)
                .default_width(420.0)
                .show(&ctx, |ui| {
                    crate::native_panel_style::dialog_shell(ui);
                    ui.set_width(app_modal_width(ctx.content_rect().width(), 420.0));
                    ui.set_max_height(ctx.content_rect().height() * 0.72);
                    let session_name = self
                        .terminals
                        .get(&offer.id)
                        .map(|terminal| terminal.info.name.as_str())
                        .unwrap_or(&offer.id);
                    egui::ScrollArea::vertical()
                        .max_height((ui.available_height() - 48.0).max(40.0))
                        .show(ui, |ui| {
                            ui.strong(tr("File", "文件"));
                            ui.add(egui::Label::new(&offer.name).wrap());
                            ui.weak(if use_zh {
                                format!("来源会话：{session_name}")
                            } else {
                                format!("Source session: {session_name}")
                            });
                            ui.label(if use_zh {
                                format!("大小：{} 字节", offer.size)
                            } else {
                                format!("Size: {} bytes", offer.size)
                            });
                        });
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        if crate::native_panel_style::primary(
                            ui,
                            tr("Accept and Save…", "接受并保存…"),
                            true,
                        )
                        .clicked()
                        {
                            zmodem_decision = Some(true);
                        }
                        if crate::native_panel_style::secondary_button(
                            ui,
                            tr("Skip File", "跳过此文件"),
                            true,
                        )
                        .clicked()
                        {
                            zmodem_decision = Some(false);
                        }
                        ui.separator();
                        crate::native_panel_style::footer_row(ui, |ui| {
                            if crate::native_panel_style::secondary_button(
                                ui,
                                tr("Cancel Transfer", "取消传输"),
                                true,
                            )
                            .clicked()
                            {
                                zmodem_cancel = Some(offer.id.clone());
                            }
                        });
                    });
                });
        }
        if let Some(accept) = zmodem_decision {
            self.resolve_zmodem_offer(accept);
        }
        if let Some(id) = zmodem_cancel {
            self.cancel_zmodem(&id);
        }
        self.show_transfer_progress(&ctx, use_zh);
        if let Some(prompt) = self.auth_prompts.front().map(|(prompt, _)| prompt.clone()) {
            if let Some((_, answers)) = self.auth_prompts.front_mut() {
                let modal_id = egui::Id::unique(("native-auth-prompt", &prompt.id));
                let modal = egui::Modal::new(modal_id).show(&ctx, |ui| {
                    ui.set_width(app_modal_width(ctx.content_rect().width(), 460.0));
                    ui.set_max_height(ctx.content_rect().height() * 0.86);
                    let session_name = self
                        .terminals
                        .get(&prompt.session_id)
                        .map(|session| session.info.name.as_str())
                        .unwrap_or(&prompt.session_id);
                    ui.heading(if prompt.name.trim().is_empty() {
                        tr("Verification Required", "需要验证")
                    } else {
                        prompt.name.trim()
                    });
                    ui.label(if use_zh {
                        format!(
                            "会话 {session_name} 正在登录 {}（{}）。",
                            prompt.username, prompt.address
                        )
                    } else {
                        format!(
                            "Session {session_name} is signing in to {} as {}.",
                            prompt.address, prompt.username
                        )
                    });
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .max_height((ui.available_height() - 90.0).max(40.0))
                        .show(ui, |ui| {
                            if !prompt.instructions.trim().is_empty() {
                                ui.label(prompt.instructions.trim());
                            }
                            for (index, (field, answer)) in
                                prompt.prompts.iter().zip(answers.iter_mut()).enumerate()
                            {
                                ui.label(if field.prompt.trim().is_empty() {
                                    tr("Response", "响应")
                                } else {
                                    field.prompt.trim()
                                });
                                let response = ui.add(
                                    egui::TextEdit::singleline(answer)
                                        .password(!field.echo)
                                        .return_key(None)
                                        .desired_width(f32::INFINITY),
                                );
                                if index == 0
                                    && !ctx
                                        .data(|data| data.get_temp::<bool>(modal_id))
                                        .unwrap_or(false)
                                {
                                    ctx.data_mut(|data| data.insert_temp(modal_id, true));
                                    response.request_focus();
                                }
                            }
                        });
                    ui.weak(tr(
                        "EdgeTerm sends these answers for this login only and never stores them.",
                        "回答仅用于此次登录，EdgeTerm 不会保存。",
                    ));
                    ui.separator();
                    crate::native_panel_style::footer_row(ui, |ui| {
                        let cancel = crate::native_panel_style::secondary_button(
                            ui,
                            tr("Cancel", "取消"),
                            true,
                        );
                        let send =
                            crate::native_panel_style::primary(ui, tr("Continue", "继续"), true);
                        if !cancel.has_focus() && !send.has_focus() {
                            cancel.request_focus();
                        }
                        (send.clicked(), cancel.clicked())
                    })
                    .inner
                });
                let response = if modal.inner.1 || (modal.is_top_modal && prompt_escape) {
                    Some(None)
                } else if modal.inner.0 || (modal.is_top_modal && prompt_enter) {
                    Some(Some(std::mem::take(answers)))
                } else {
                    None
                };
                if let Some(responses) = response {
                    ctx.data_mut(|data| data.remove::<bool>(modal_id));
                    if let Err(error) = self.state.auth_prompts.answer(&prompt.id, responses) {
                        self.notice = Some(NativeNotice {
                            level: NoticeLevel::Failure,
                            text: format!(
                                "{}: {error}",
                                tr(
                                    "Could not answer authentication prompt",
                                    "无法响应身份验证提示"
                                )
                            ),
                        });
                    }
                    self.auth_prompts.pop_front();
                }
            }
        }
        let mut update_action = None;
        if self.show_updates {
            egui::Window::new(tr("Updates", "更新"))
                .open(&mut self.show_updates)
                .collapsible(false)
                .resizable(true)
                .default_width(420.0)
                .show(&ctx, |ui| {
                    update_action = self.update_panel.show(
                        ui,
                        native_update::update_capability(),
                        self.update_check.as_ref(),
                        self.update_operation,
                        self.update_error.as_deref(),
                    );
                });
        }
        if let Some(action) = update_action {
            self.handle_update_action(action);
        }
        if self.close_after_update {
            self.close_after_update = false;
            self.quit_confirmed = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.show_close_prompt(&ctx, use_zh, close_enter, close_escape);
        self.save_window_geometry(&ctx);
        titlebar::resize_edges(&ctx);
        let now = Instant::now();
        let next_deadline = self
            .remote_drag_sources
            .values()
            .filter_map(|source| source.expires_at)
            .chain(self.zmodem_timeout.iter().filter_map(|(id, deadline)| {
                (!self.zmodem_offer.iter().any(|offer| offer.id == *id)).then_some(*deadline)
            }))
            .chain(
                self.terminals
                    .values()
                    .filter_map(|terminal| terminal.activity.next_deadline()),
            )
            .chain(
                self.window_geometry_changed_at
                    .map(|changed| changed + Duration::from_millis(500)),
            )
            .min();
        let repaint_after = next_deadline
            .map(|deadline| {
                deadline
                    .saturating_duration_since(now)
                    .max(Duration::from_millis(1))
            })
            .unwrap_or(IDLE_POLL_INTERVAL)
            .min(IDLE_POLL_INTERVAL);
        ctx.request_repaint_after(repaint_after);
    }
}

impl NativeApp {
    fn save_window_geometry(&mut self, ctx: &egui::Context) {
        let viewport = ctx.input(|input| input.viewport().clone());
        let maximized = viewport.maximized.unwrap_or(false);
        let dimensions = if maximized {
            self.pending_window_geometry
                .or(self.saved_window_geometry)
                .map(|geometry| (geometry.width, geometry.height))
        } else {
            viewport
                .inner_rect
                .map(|rect| (rect.width().round() as u32, rect.height().round() as u32))
        };
        let Some((width, height)) = dimensions.filter(|(width, height)| *width > 0 && *height > 0)
        else {
            return;
        };
        let geometry = WindowGeometry {
            width,
            height,
            maximized,
        };
        if self.saved_window_geometry == Some(geometry) {
            self.pending_window_geometry = None;
            self.window_geometry_changed_at = None;
            self.window_geometry_pending_since = None;
            return;
        }
        let now = Instant::now();
        if self.pending_window_geometry != Some(geometry) {
            self.pending_window_geometry = Some(geometry);
            self.window_geometry_changed_at = Some(now);
            self.window_geometry_pending_since.get_or_insert(now);
        }
        let settled = self
            .window_geometry_changed_at
            .is_some_and(|changed| now.duration_since(changed) >= Duration::from_millis(500));
        let bounded = self
            .window_geometry_pending_since
            .is_some_and(|since| now.duration_since(since) >= Duration::from_secs(2));
        if settled || bounded {
            if let Some(geometry) = self.pending_window_geometry.take() {
                match crate::store::save_window_geometry(geometry) {
                    Ok(()) => {
                        self.saved_window_geometry = Some(geometry);
                        self.window_geometry_pending_since = None;
                    }
                    Err(error) => {
                        self.notice = Some(NativeNotice {
                            level: NoticeLevel::Failure,
                            text: format!("Could not save window size: {error}"),
                        })
                    }
                }
            }
            self.window_geometry_changed_at = None;
        }
    }
}

impl NativeApp {
    fn open_profile_by_data(&mut self, profile: SessionProfile, pane_id: String) {
        let id = uuid::Uuid::new_v4().to_string();
        let (input, channels) = terminal_channel_pair();
        let config = self.terminal_config();
        let info = crate::session::make_info(&id, &profile);
        let is_file_session = matches!(
            info.kind,
            crate::model::SessionKind::Ftp | crate::model::SessionKind::Sftp
        );
        let key = info.profile_id.as_deref().unwrap_or(&info.name);
        let used_numbers: HashSet<_> = self
            .terminals
            .values()
            .map(|session| session.tab_number)
            .collect();
        let used_ordinals: HashSet<_> = self
            .terminals
            .values()
            .filter(|session| {
                session
                    .info
                    .profile_id
                    .as_deref()
                    .unwrap_or(&session.info.name)
                    == key
            })
            .map(|session| session.tab_ordinal)
            .collect();
        let tab_number = (1..).find(|number| !used_numbers.contains(number)).unwrap();
        let tab_ordinal = (0..)
            .find(|ordinal| !used_ordinals.contains(ordinal))
            .unwrap();
        self.terminals.insert(
            id.clone(),
            NativeTerminal {
                runtime: TerminalRuntime::with_config(input, config.clone()),
                channels,
                info,
                profile,
                tab_number,
                tab_ordinal,
                activity: command::CommandActivity::default(),
                tmux: TmuxWorkspace::default(),
                interaction: terminal::TerminalInteraction::default(),
                decoder: None,
                connection: Connection::Connecting,
                events: None,
                output_budget: std::sync::Arc::default(),
                files: is_file_session.then(Box::default),
                status: String::new(),
                grid_size: (0, 0),
                config,
            },
        );
        self.pane_tabs.entry(pane_id).or_default().push(id.clone());
        self.terminal_order.push(id.clone());
        self.activate_session(&id);
        self.connect_session(&id);
    }

    fn connect_session(&mut self, id: &str) {
        let Some(terminal) = self.terminals.get_mut(id) else {
            return;
        };
        let profile = terminal.profile.clone();
        let encoding = crate::session::encoding::terminal_encoding(&profile);
        terminal.connection = Connection::Connecting;
        terminal.status = "Connecting…".into();
        terminal.grid_size = (0, 0);
        terminal.decoder =
            (encoding != encoding_rs::UTF_8).then(|| encoding.new_decoder_without_bom_handling());
        terminal.activity = command::CommandActivity::default();
        terminal.tmux.reset();
        let (events, receiver, output_budget) =
            crate::session::SessionEventSender::channel(self.ui_ctx.clone());
        terminal.events = Some(receiver);
        terminal.output_budget = output_budget;
        if let Some(files) = &mut terminal.files {
            **files = ftp_workspace::FtpWorkspace::default();
        }
        let id = id.to_owned();
        let state = self.state.clone();
        let sender = self.open_tx.clone();
        self.runtime.spawn(async move {
            let result =
                native_services::open_session_native(events, &state, profile, id.clone()).await;
            let _ = sender.send(OpenResult { id, result });
        });
    }
}

impl Drop for NativeApp {
    fn drop(&mut self) {
        if let Some(geometry) = self.pending_window_geometry.take() {
            if let Err(error) = crate::store::save_window_geometry(geometry) {
                eprintln!("EdgeTerm: could not save window size: {error}");
            }
        }
        self.state.remote_edits.stop_all(&self.remote_edit_tx);
        for drag_id in self.remote_drag_sources.keys().cloned().collect::<Vec<_>>() {
            crate::native_drag::cancel_remote_file_drag(&drag_id);
        }
        self.remote_drag_sources.clear();
        for id in self.terminals.keys() {
            let _ = native_services::close_session_native(&self.state, id);
        }
    }
}

pub fn run() -> eframe::Result<()> {
    crate::remote_edit::clean_leftovers();
    fs_local::clean_drag_staging();
    let startup = crate::store::startup_window();
    let viewport = egui::ViewportBuilder::default()
        .with_inner_size(startup.map_or([1200.0, 800.0], |geometry| {
            [geometry.width as f32, geometry.height as f32]
        }))
        .with_min_inner_size([570.0, 330.0])
        .with_decorations(!titlebar::CUSTOM_CAPTION)
        .with_maximized(startup.is_some_and(|geometry| geometry.maximized));
    let viewport = if let Ok(icon) =
        eframe::icon_data::from_png_bytes(include_bytes!("../icons/128x128@2x.png"))
    {
        viewport.with_icon(icon)
    } else {
        viewport
    };
    let options = eframe::NativeOptions {
        viewport,
        clipboard_shortcuts: false,
        ..Default::default()
    };
    eframe::run_native(
        "EdgeTerm",
        options,
        Box::new(|cc| Ok(Box::new(NativeApp::new(cc)))),
    )
}

fn join_path(directory: &str, name: &str) -> String {
    format!(
        "{}/{}",
        directory.trim_end_matches('/'),
        name.trim_start_matches('/')
    )
}

fn panel_dock(preferences: &NativePreferences, panel: &str, default: &'static str) -> &'static str {
    if preferences
        .panel_docks
        .left
        .iter()
        .any(|dock| dock == panel)
    {
        "left"
    } else if preferences
        .panel_docks
        .right
        .iter()
        .any(|dock| dock == panel)
    {
        "right"
    } else if preferences
        .panel_docks
        .bottom
        .iter()
        .any(|dock| dock == panel)
    {
        "bottom"
    } else {
        default
    }
}

#[cfg(test)]
mod notice_tests {
    use super::NoticeLevel;

    #[test]
    fn notice_levels_use_short_expiry_durations() {
        assert_eq!(NoticeLevel::Connection.display_duration(), std::time::Duration::from_secs(3));
        assert_eq!(NoticeLevel::Success.display_duration(), std::time::Duration::from_secs(3));
        assert_eq!(NoticeLevel::Failure.display_duration(), std::time::Duration::from_secs(5));
    }
}
