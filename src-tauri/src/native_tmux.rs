use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::io::Write as _;
use std::time::{Duration, Instant};

use eframe::egui;
use egui_xterm::{ChannelInput, ScaleMode, TerminalConfig, TerminalRuntime};

use crate::native_app::{terminal_channel_pair, TerminalChannels};
use crate::error::AppError;
use crate::native_app::command::{ActivityKind, CommandActivity};
use crate::native_app::terminal::{apply_backspace, terminal_mouse};
use crate::native_preferences::NativePreferences;
use crate::native_search::TerminalSearch;
use crate::native_semantic::SemanticColors;

#[path = "tmux_protocol.rs"]
mod protocol;

use protocol::{Geometry, Guard, Layout, LayoutKind, PaneStream, Stream, StreamEvent};

const WINDOW_FORMAT: &str = "#{window_id}\t#{window_active}\t#{window_visible_layout}\t#{window_layout}\t#{pane_id}\t#{q:window_name}";
const MODE_FORMAT: &str = concat!(
    "#{cursor_x},#{cursor_y},#{alternate_on},#{cursor_flag},#{insert_flag},",
    "#{keypad_cursor_flag},#{keypad_flag},#{mouse_standard_flag},#{mouse_button_flag},",
    "#{mouse_all_flag},#{mouse_utf8_flag},#{mouse_sgr_flag},#{bracket_paste_flag},",
    "#{scroll_region_upper},#{scroll_region_lower},#{wrap_flag},#{alternate_saved_x},",
    "#{alternate_saved_y},#{pane_width},#{pane_height}"
);
const MAX_INPUT_BYTES: usize = 1024 * 1024;
const MAX_REPLY_BYTES: usize = 32 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const RESIZE_DELAY: Duration = Duration::from_millis(100);

struct Window {
    id: u32,
    name: String,
    active_pane: u32,
    visible: Layout,
    full: Layout,
}

impl Window {
    fn parse(line: &[u8]) -> Option<(Self, bool)> {
        let mut fields = line.splitn(6, |byte| *byte == b'\t');
        let id = protocol::id(fields.next()?, b'@')?;
        let active = fields.next()? == b"1";
        let visible = Layout::parse(fields.next()?)?;
        let full = Layout::parse(fields.next()?)?;
        let active_pane = protocol::id(fields.next()?, b'%')?;
        let name = String::from_utf8_lossy(fields.next()?);
        let mut unquoted = String::with_capacity(name.len());
        let mut chars = name.chars();
        while let Some(ch) = chars.next() {
            unquoted.push(if ch == '\\' { chars.next().unwrap_or(ch) } else { ch });
        }
        Some((Self { id, name: unquoted, active_pane, visible, full }, active))
    }
}

fn visit_pane_grids(full: &Layout, visible: &Layout, visit: &mut impl FnMut(u32, Geometry)) {
    // A zoomed tmux window keeps its unzoomed layout and reports one visible pane.
    if let LayoutKind::Pane(visible_id) = &visible.kind {
        full.visit_panes(&mut |id, grid| visit(id, if id == *visible_id { visible.grid } else { grid }));
    } else {
        visible.visit_panes(visit);
    }
}

struct Pane {
    runtime: TerminalRuntime<ChannelInput>,
    channels: TerminalChannels,
    stream: PaneStream,
    ready: bool,
    focus: Option<egui::Id>,
    semantic: SemanticColors,
    search: TerminalSearch,
    activity: CommandActivity,
}

impl Pane {
    fn new(config: &TerminalConfig, grid: Geometry) -> Self {
        let (input, channels) = terminal_channel_pair();
        let Geometry { cols, rows, .. } = grid;
        let config = TerminalConfig { scale_mode: ScaleMode::AutoScaleToFit { cols, rows }, ..config.clone() };
        let mut runtime = TerminalRuntime::with_config(input, config);
        runtime.terminal_mut().resize(cols, rows);
        Self { runtime, channels, stream: PaneStream::default(), ready: false, focus: None,
            semantic: SemanticColors::default(), search: TerminalSearch::default(), activity: CommandActivity::default() }
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        let scale = ScaleMode::AutoScaleToFit { cols, rows };
        if self.runtime.config().scale_mode != scale {
            self.runtime.terminal_mut().resize(cols, rows);
            self.runtime.config_mut().scale_mode = scale;
        }
    }

    fn set_config(&mut self, config: &TerminalConfig) {
        let scale_mode = self.runtime.config().scale_mode;
        *self.runtime.config_mut() = TerminalConfig { scale_mode, ..config.clone() };
    }

    fn write(&mut self, bytes: &[u8], scratch: &mut Vec<u8>) {
        if self.stream.needs_translation(bytes) {
            scratch.clear();
            self.stream.feed(bytes, scratch);
            self.activity.advance(self.runtime.terminal_mut(), scratch);
        } else {
            self.activity.advance(self.runtime.terminal_mut(), bytes);
        }
    }

    fn restore(&mut self, results: Vec<Vec<Vec<u8>>>) {
        let [saved, screen, state, pending]: [Vec<Vec<u8>>; 4] =
            results.try_into().expect("tmux capture returns four replies");
        let mut modes = [0; 20];
        if let Some(line) = state.first() {
            let state = String::from_utf8_lossy(line);
            for (value, field) in modes.iter_mut().zip(state.split(',')) {
                *value = field.parse::<u16>().unwrap_or_default();
            }
        }
        let [x, y, alternate, cursor, insert, keypad_cursor, keypad, mouse_standard,
            mouse_button, mouse_all, mouse_utf8, mouse_sgr, bracket_paste, scroll_upper,
            scroll_lower, wrap, saved_x, saved_y, cols, rows] = modes;
        if Geometry::valid_size(cols, rows) {
            self.resize(cols, rows);
        }
        let mut restored = b"\x1bc".to_vec();
        if alternate != 0 {
            append_capture(&mut restored, &saved);
            append_cursor(&mut restored, saved_x, saved_y);
            restored.extend_from_slice(b"\x1b[?1049h\x1b[H");
        }
        append_capture(&mut restored, &screen);
        restored.extend_from_slice(b"\x1b[0m");
        if state.first().is_some() {
            write!(restored, "\x1b[{};{}r", u32::from(scroll_upper) + 1, u32::from(scroll_lower) + 1)
                .expect("writing to a Vec cannot fail");
            append_cursor(&mut restored, x, y);
            restored.extend_from_slice(if keypad != 0 { b"\x1b=" } else { b"\x1b>" });
            restored.extend_from_slice(if insert != 0 { b"\x1b[4h" } else { b"\x1b[4l" });
            for (code, enabled) in [(25, cursor), (1, keypad_cursor), (7, wrap), (2004, bracket_paste)] {
                let action = if enabled != 0 { 'h' } else { 'l' };
                write!(restored, "\x1b[?{code}{action}").expect("writing to a Vec cannot fail");
            }
            // These DEC modes share a protocol or encoding in the native grid.
            // RIS already cleared them, so only enable the captured setting.
            for (code, enabled) in [(1000, mouse_standard), (1002, mouse_button), (1003, mouse_all),
                (1005, mouse_utf8), (1006, mouse_sgr)] {
                if enabled != 0 {
                    write!(restored, "\x1b[?{code}h").expect("writing to a Vec cannot fail");
                }
            }
        }
        self.runtime.terminal_mut().advance(&restored);
        let mut scratch = Vec::new();
        let mut decoded = Vec::new();
        for line in pending {
            decoded.clear();
            protocol::unescape(&line, &mut decoded);
            self.write(&decoded, &mut scratch);
        }
        self.ready = true;
    }
}

fn append_capture(output: &mut Vec<u8>, lines: &[Vec<u8>]) {
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            output.extend_from_slice(b"\r\n");
        }
        protocol::unescape(line, output);
    }
}

fn append_cursor(output: &mut Vec<u8>, x: u16, y: u16) {
    write!(output, "\x1b[{};{}H", u32::from(y) + 1, u32::from(x) + 1)
        .expect("writing to a Vec cannot fail");
}

enum Action {
    Command(String),
    Input { pane: u32, bytes: Vec<u8>, offset: usize },
    Cwd(u32),
}

enum Request {
    Snapshot { revision: u64 },
    Capture(u32),
    Action,
    Cwd,
}

struct InFlight {
    request: Request,
    expected: usize,
    started: Instant,
    results: Vec<Vec<Vec<u8>>>,
    size: usize,
}

struct Reply {
    guard: Guard,
    lines: Vec<Vec<u8>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct WindowSize {
    id: u32,
    cols: u16,
    rows: u16,
}

#[derive(Default)]
pub(crate) struct TmuxWorkspace {
    stream: Stream,
    config: TerminalConfig,
    attached: bool,
    connected: bool,
    abort_write: bool,
    windows: Vec<Window>,
    active_window: Option<u32>,
    panes: HashMap<u32, Pane>,
    refresh: bool,
    revision: u64,
    actions: VecDeque<Action>,
    input_bytes: usize,
    in_flight: Option<InFlight>,
    reply: Option<Reply>,
    close_pane: Option<u32>,
    resize: Option<(WindowSize, Instant)>,
    last_size: Option<WindowSize>,
    focus_pane: bool,
    had_focus: bool,
    cwd: Option<Result<String, String>>,
    error: Option<String>,
    decoded: Vec<u8>,
    translated: Vec<u8>,
    drag_remainder: Option<((u32, bool), f32)>,
}

fn tmux_text<'a>(ctx: &egui::Context, english: &'a str, chinese: &'a str) -> &'a str {
    if crate::native_panel_style::is_chinese(ctx) { chinese } else { english }
}

impl TmuxWorkspace {
    pub(crate) fn ingest(&mut self, bytes: Vec<u8>) -> Vec<u8> {
        let mut stream = std::mem::take(&mut self.stream);
        let shell = stream.feed(bytes, |event| match event {
            StreamEvent::Start => {
                self.clear_workspace();
                self.attached = true;
                self.connected = true;
                self.refresh = true;
            }
            StreamEvent::Line(bytes) => self.on_line(bytes),
            StreamEvent::OversizedLine => self.fail("tmux sent an oversized protocol line."),
            StreamEvent::End => self.clear_workspace(),
        });
        self.stream = stream;
        shell
    }

    pub(crate) fn is_active(&self) -> bool {
        self.attached
    }

    pub(crate) fn reset(&mut self) {
        self.clear_workspace();
        self.stream = Stream::default();
    }

    fn clear_workspace(&mut self) {
        self.stop_commands();
        self.attached = false;
        self.windows.clear();
        self.panes.clear();
        self.active_window = None;
        self.last_size = None;
        self.focus_pane = false;
        self.had_focus = false;
        self.error = None;
        self.drag_remainder = None;
    }

    fn stop_commands(&mut self) {
        if matches!(self.in_flight.as_ref().map(|request| &request.request), Some(Request::Cwd))
            || self.actions.iter().any(|action| matches!(action, Action::Cwd(_)))
        {
            self.cwd = Some(Err("The tmux connection closed before reporting a pane directory.".to_owned()));
        }
        self.connected = false;
        self.abort_write = false;
        self.in_flight = None;
        self.reply = None;
        self.actions.clear();
        self.input_bytes = 0;
        self.refresh = false;
        self.resize = None;
        self.close_pane = None;
    }

    pub(crate) fn transport_closed(&mut self) -> Vec<u8> {
        self.stop_commands();
        self.stream.finish_shell()
    }

    pub(crate) fn set_config(&mut self, config: &TerminalConfig) {
        if self.config != *config {
            self.config = config.clone();
            for pane in self.panes.values_mut() {
                pane.set_config(config);
            }
        }
    }

    fn fail(&mut self, message: &str) {
        if self.connected {
            self.stop_commands();
            self.abort_write = true;
            self.error = Some(message.to_owned());
        }
    }

    fn on_line(&mut self, bytes: Vec<u8>) {
        if !self.connected {
            return;
        }
        let parsed = protocol::guard(&bytes);
        if let Some(reply) = &mut self.reply {
            if let Some((b"%end" | b"%error", guard)) = parsed {
                if guard == reply.guard {
                    let success = parsed.is_some_and(|(tag, _)| tag == b"%end");
                    let reply = self.reply.take().expect("reply is open");
                    if guard.client_command() {
                        self.finish_reply(reply.lines, success);
                    }
                    return;
                }
            }
            if reply.guard.client_command() {
                if let Some(request) = &mut self.in_flight {
                    // Charge each retained line too, so empty lines cannot make a reply unbounded.
                    request.size += bytes.len() + size_of::<Vec<u8>>();
                    if request.size > MAX_REPLY_BYTES {
                        self.fail("tmux reply exceeded 32 MiB.");
                    } else {
                        reply.lines.push(bytes);
                    }
                }
            }
            return;
        }
        if let Some((b"%begin", guard)) = parsed {
            self.reply = Some(Reply { guard, lines: Vec::new() });
        } else if let Some((id, data)) = protocol::pane_output(&bytes) {
            if let Some(pane) = self.panes.get_mut(&id).filter(|pane| pane.ready) {
                let data = if data.contains(&b'\\') {
                    self.decoded.clear();
                    protocol::unescape(data, &mut self.decoded);
                    &self.decoded
                } else {
                    data
                };
                pane.write(data, &mut self.translated);
            }
        } else {
            self.notification(&bytes);
        }
    }

    fn finish_reply(&mut self, lines: Vec<Vec<u8>>, success: bool) {
        let Some(request) = &mut self.in_flight else {
            return;
        };
        if !success {
            let mut error = lines.iter().map(|line| String::from_utf8_lossy(line)).collect::<Vec<_>>().join("\n");
            if error.is_empty() {
                error = "tmux command failed.".to_owned();
            }
            let request = self.in_flight.take().expect("request is active");
            match request.request {
                Request::Capture(id) => {
                    if let Some(pane) = self.panes.get_mut(&id) {
                        pane.ready = true;
                    }
                }
                Request::Cwd => self.cwd = Some(Err(error.clone())),
                _ => {}
            }
            self.error = Some(error);
            return;
        }
        request.results.push(lines);
        if request.results.len() == request.expected {
            let request = self.in_flight.take().expect("request is complete");
            match request.request {
                Request::Snapshot { revision } if revision == self.revision => {
                    self.apply_snapshot(&request.results[0]);
                }
                Request::Capture(id) => {
                    if let Some(pane) = self.panes.get_mut(&id) {
                        pane.restore(request.results);
                    }
                }
                Request::Cwd => {
                    let path = request.results[0].iter()
                        .map(|line| String::from_utf8_lossy(line)).collect::<Vec<_>>().join("\n");
                    self.cwd = Some(if path.is_empty() { Err("tmux did not report a pane directory.".to_owned()) } else { Ok(path) });
                }
                _ => {}
            }
        }
    }

    fn notification(&mut self, bytes: &[u8]) {
        let mut fields = bytes.split(|byte| *byte == b' ');
        let Some(tag) = fields.next() else { return };
        match tag {
            b"%exit" => {
                self.stop_commands();
                return;
            }
            b"%layout-change" => {
                if let Some((id, full, visible)) = (|| {
                    Some((protocol::id(fields.next()?, b'@')?, Layout::parse(fields.next()?)?, Layout::parse(fields.next()?)?))
                })() {
                    // Apply the new grid before any redraw records in this transport read.
                    visit_pane_grids(&full, &visible, &mut |pane, grid| self.resize_pane_grid(pane, grid));
                    if let Some(window) = self.windows.iter_mut().find(|window| window.id == id) {
                        window.full = full;
                        window.visible = visible;
                    }
                } else {
                    self.error = Some("Invalid tmux pane layout.".to_owned());
                }
            }
            b"%session-window-changed" => {
                if let Some(id) = fields.nth(1).and_then(|field| protocol::id(field, b'@')) {
                    self.update_active_window(id);
                }
            }
            b"%window-pane-changed" => {
                if let Some((window, pane)) = (|| {
                    Some((protocol::id(fields.next()?, b'@')?, protocol::id(fields.next()?, b'%')?))
                })() {
                    self.update_active_pane(window, pane);
                }
            }
            b"%config-error" => {
                let error = bytes.strip_prefix(b"%config-error ").unwrap_or(bytes);
                self.error = Some(String::from_utf8_lossy(error).into_owned());
                return;
            }
            _ => {}
        }
        if tag.starts_with(b"%window-") || tag.starts_with(b"%session-") || tag.starts_with(b"%unlinked-window-")
            || matches!(tag, b"%sessions-changed" | b"%layout-change" | b"%pane-mode-changed")
        {
            self.schedule_snapshot();
        }
    }

    fn schedule_snapshot(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.refresh = true;
    }

    fn resize_pane_grid(&mut self, id: u32, grid: Geometry) {
        if let Some(pane) = self.panes.get_mut(&id) {
            pane.resize(grid.cols, grid.rows);
        }
    }

    fn apply_snapshot(&mut self, lines: &[Vec<u8>]) {
        let mut windows = Vec::with_capacity(lines.len());
        let mut active_window = None;
        for line in lines {
            let Some((window, active)) = Window::parse(line) else {
                self.error = Some("Invalid tmux window snapshot.".to_owned());
                return;
            };
            if active {
                active_window = Some(window.id);
            }
            windows.push(window);
        }
        let old_pane = self.active_pane_id();
        self.active_window = active_window.or_else(|| windows.first().map(|window| window.id));
        let mut wanted = HashSet::new();
        for window in &windows {
            visit_pane_grids(&window.full, &window.visible, &mut |id, grid| {
                wanted.insert(id);
                self.panes.entry(id).or_insert_with(|| Pane::new(&self.config, grid)).resize(grid.cols, grid.rows);
            });
        }
        self.panes.retain(|id, _| wanted.contains(id));
        self.windows = windows;
        self.focus_pane |= self.active_pane_id() != old_pane;
    }

    fn active_pane_id(&self) -> Option<u32> {
        let id = self.active_window?;
        self.windows.iter().find(|window| window.id == id).map(|window| window.active_pane)
    }

    pub(crate) fn sender_pane(&self) -> Option<u32> {
        self.active_pane_id().filter(|&id| self.pane_activity(id).is_some())
    }

    pub(crate) fn pane_activity(&self, id: u32) -> Option<&CommandActivity> {
        self.panes.get(&id).filter(|pane| self.connected && pane.ready).map(|pane| &pane.activity)
    }

    pub(crate) fn start_sender_activity(&mut self, id: u32, command: &str) -> Option<u64> {
        let pane = self.panes.get_mut(&id)?;
        pane.activity.start_sender(pane.runtime.terminal(), command)
    }

    pub(crate) fn note_sender_input(&mut self, id: u32, command: &str) {
        if let Some(pane) = self.panes.get_mut(&id) {
            pane.activity.note_input(pane.runtime.terminal(), command);
        }
    }

    pub(crate) fn update_activity(&mut self, now: Instant, active: bool) {
        let current = self.active_pane_id();
        for (id, pane) in &mut self.panes {
            pane.activity.update(now, active && current == Some(*id));
        }
    }

    pub(crate) fn activity_status(&self) -> Option<(ActivityKind, bool)> {
        self.panes.values().filter_map(|pane| pane.activity.status())
            .max_by_key(|(kind, running)| (*running, *kind == ActivityKind::Ai))
    }

    pub(crate) fn active_runtime(&mut self) -> Option<&mut TerminalRuntime<ChannelInput>> {
        let id = self.active_pane_id()?;
        self.panes.get_mut(&id).map(|pane| &mut pane.runtime)
    }

    pub(crate) fn has_terminal_focus(&self, ctx: &egui::Context) -> bool {
        self.active_terminal_focus().is_some_and(|id| ctx.memory(|memory| memory.has_focus(id)))
    }

    pub(crate) fn active_terminal_focus(&self) -> Option<egui::Id> {
        self.active_pane_id().and_then(|id| self.panes.get(&id)).and_then(|pane| pane.focus)
    }

    fn update_active_window(&mut self, id: u32) {
        if self.active_window != Some(id) && self.windows.iter().any(|window| window.id == id) {
            self.active_window = Some(id);
            self.focus_pane = true;
        }
    }

    fn update_active_pane(&mut self, window: u32, id: u32) {
        if let Some(window) = self.windows.iter_mut().find(|item| item.id == window) {
            if window.active_pane != id {
                window.active_pane = id;
                self.focus_pane |= self.active_window == Some(window.id);
            }
        }
    }

    fn queue(&mut self, action: Action) -> bool {
        if !self.connected {
            return false;
        }
        if self.actions.len() >= 256 {
            self.error = Some("tmux input queue is full. Wait for the connection to catch up.".to_owned());
            return false;
        }
        self.actions.push_back(action);
        true
    }

    fn command(&mut self, command: String) -> bool {
        self.queue(Action::Command(command))
    }

    fn input(&mut self, pane: u32, bytes: Vec<u8>) -> bool {
        if !self.connected || self.panes.get(&pane).is_none_or(|pane| !pane.ready) || bytes.is_empty() {
            return false;
        }
        let len = bytes.len();
        if self.input_bytes + len > MAX_INPUT_BYTES {
            self.error = Some("tmux input queue is full. Wait for the connection to catch up.".to_owned());
            return false;
        }
        if !self.queue(Action::Input { pane, bytes, offset: 0 }) { return false; }
        self.input_bytes += len;
        true
    }

    pub(crate) fn send_target_input(&mut self, pane: u32, bytes: &[u8]) -> crate::error::Result<()> {
        if self.close_pane.is_some() || self.pane_activity(pane).is_none() {
            return Err(AppError::new("The target tmux pane is unavailable"));
        }
        if !self.input(pane, bytes.to_vec()) {
            return Err(AppError::new("The tmux input queue is full"));
        }
        Ok(())
    }

    pub(crate) fn clear(&mut self) -> bool {
        if let Some(runtime) = self.active_runtime() {
            runtime.terminal_mut().advance(b"\x1b[3J\x1b[2J\x1b[H");
        }
        self.attached
    }

    pub(crate) fn find(&mut self, next: bool) -> bool {
        if let Some(pane) = self.active_pane_id().and_then(|id| self.panes.get_mut(&id)) {
            pane.search.request(pane.runtime.terminal(), next);
        }
        self.attached
    }

    pub(crate) fn request_cwd(&mut self) -> bool {
        if let Some(pane) = self.active_pane_id() {
            if !self.queue(Action::Cwd(pane)) {
                self.cwd = Some(Err("Could not query the tmux pane directory.".to_owned()));
            }
        } else if self.attached {
            self.cwd = Some(Err("No active tmux pane.".to_owned()));
        }
        self.attached
    }

    pub(crate) fn take_cwd(&mut self) -> Option<Result<String, String>> {
        self.cwd.take()
    }

    pub(crate) fn split(&mut self, horizontal: bool) -> bool {
        if let Some(pane) = self.active_pane_id() {
            let flag = if horizontal { 'h' } else { 'v' };
            if self.command(format!("split-window -{flag} -t %{pane}")) {
                self.focus_pane = true;
            }
        }
        self.attached
    }

    pub(crate) fn detach(&mut self) -> bool {
        self.command("detach-client".to_owned());
        self.attached
    }

    pub(crate) fn close_pane(&mut self) -> bool {
        if self.connected {
            self.close_pane = self.active_pane_id();
        }
        self.attached
    }

    pub(crate) fn switch_window(&mut self, direction: i32) -> bool {
        if let Some(index) = self.windows.iter().position(|window| Some(window.id) == self.active_window) {
            let next = (index as i64 + i64::from(direction)).rem_euclid(self.windows.len() as i64) as usize;
            self.select_window(self.windows[next].id);
        }
        self.attached
    }

    fn select_window(&mut self, id: u32) {
        if self.active_window == Some(id) {
            self.focus_pane = true;
        } else if !self.connected || self.command(format!("select-window -t @{id}")) {
            self.update_active_window(id);
            if self.connected {
                self.schedule_snapshot();
            }
        }
    }

    fn select_pane(&mut self, window: u32, pane: u32) {
        if self.active_pane_id() != Some(pane) && (!self.connected || self.command(format!("select-pane -t %{pane}"))) {
            self.update_active_pane(window, pane);
            if self.connected {
                self.schedule_snapshot();
            }
        }
    }

    pub(crate) fn take_writes(&mut self) -> Vec<Vec<u8>> {
        let now = Instant::now();
        if self.in_flight.as_ref().is_some_and(|request| now.duration_since(request.started) >= REQUEST_TIMEOUT) {
            self.fail("tmux did not answer within 15 seconds.");
        }
        if std::mem::take(&mut self.abort_write) {
            // An empty control-mode command detaches after protocol failure.
            return vec![vec![b'\n']];
        }
        if !self.connected || self.in_flight.is_some() || self.reply.is_some() {
            return Vec::new();
        }
        let Some((request, expected, mut command)) = self.next_command(now) else {
            return Vec::new();
        };
        command.push('\n');
        self.in_flight = Some(InFlight { request, expected, started: now, results: Vec::new(), size: 0 });
        vec![command.into_bytes()]
    }

    fn next_command(&mut self, now: Instant) -> Option<(Request, usize, String)> {
        if let Some(action) = self.actions.pop_front() {
            let (request, command) = match action {
                Action::Command(command) => (Request::Action, command),
                Action::Cwd(pane) => (
                    Request::Cwd,
                    format!("display-message -p -t %{pane} '#{{pane_current_path}}'"),
                ),
                Action::Input { pane, bytes, offset } => {
                    let end = (offset + 512).min(bytes.len());
                    let mut command = format!("send-keys -H -t %{pane}");
                    command.reserve((end - offset) * 3);
                    for byte in &bytes[offset..end] {
                        write!(command, " {byte:02x}").expect("writing to a String cannot fail");
                    }
                    self.input_bytes -= end - offset;
                    if end < bytes.len() {
                        self.actions.push_front(Action::Input { pane, bytes, offset: end });
                    }
                    (Request::Action, command)
                }
            };
            return Some((request, 1, command));
        }
        if std::mem::take(&mut self.refresh) {
            return Some((Request::Snapshot { revision: self.revision }, 1, format!("list-windows -F '{WINDOW_FORMAT}'")));
        }
        if let Some((size, _)) = self.resize.filter(|(_, deadline)| *deadline <= now) {
            self.resize = None;
            if self.active_window == Some(size.id) {
                self.last_size = Some(size);
                let WindowSize { id, cols, rows } = size;
                return Some((Request::Action, 1, format!("refresh-client -C @{id}:{cols}x{rows}")));
            }
        }
        let active = self.active_pane_id().filter(|pane| self.panes.get(pane).is_some_and(|pane| !pane.ready));
        let pane = active.or_else(|| self.panes.iter().find_map(|(&id, pane)| (!pane.ready).then_some(id)))?;
        let history = self
            .config
            .scrollback_limit
            .min(crate::native_preferences::MAX_TERMINAL_SCROLLBACK);
        Some((Request::Capture(pane), 4, format!(
            "capture-pane -p -e -C -J -a -q -t %{pane} ; capture-pane -p -e -C -J -S -{history} -t %{pane} ; display-message -p -t %{pane} '{MODE_FORMAT}' ; capture-pane -p -P -C -t %{pane}"
        )))
    }

    pub(crate) fn show_in(&mut self, ui: &mut egui::Ui, config: &TerminalConfig, preferences: &NativePreferences,
        focused: bool, accepting_input: bool, erase: char, mut clipboard_output: impl FnMut(&[egui_xterm::TerminalEvent])) {
        self.set_config(config);
        if focused && !self.had_focus {
            self.focus_pane = true;
        }
        self.had_focus = focused;
        self.show_toolbar(ui);
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if !self.connected {
            ui.weak("Connection closed. Reconnect, then run tmux -CC attach to restore this workspace.");
        }
        if let Some(window_index) = self.windows.iter().position(|window| Some(window.id) == self.active_window) {
            self.show_window(ui, window_index, preferences, focused, accepting_input, erase, &mut clipboard_output);
        } else if self.connected {
            ui.weak("Loading tmux windows…");
        }
        self.show_close_confirmation(ui);
    }

    fn show_toolbar(&mut self, ui: &mut egui::Ui) {
        let ready = self.connected && self.active_window.is_some();
        let mut switch = None;
        ui.horizontal(|ui| {
            ui.weak("tmux");
            crate::native_panel_style::footer_row(ui, |ui| {
                let detach_hint = tmux_text(ui.ctx(), "Detach (programs keep running)", "分离（程序将继续运行）");
                let close_hint = tmux_text(ui.ctx(), "Close Pane (terminates its program)", "关闭窗格（终止其中运行的程序）");
                if ui.add_enabled(self.connected, egui::Button::new("Detach")).on_hover_text(detach_hint).clicked() {
                    self.detach();
                }
                if ui.add_enabled(ready, egui::Button::new("×")).on_hover_text(close_hint).clicked() {
                    self.close_pane();
                }
                if ui.add_enabled(ready, egui::Button::new("⊟")).on_hover_text("Split Down").clicked() {
                    self.split(false);
                }
                if ui.add_enabled(ready, egui::Button::new("◫")).on_hover_text("Split Right").clicked() {
                    self.split(true);
                }
                if ui.add_enabled(ready, egui::Button::new("+")).on_hover_text("New tmux Window").clicked() {
                    self.command("new-window".to_owned());
                    self.focus_pane = true;
                }
                let size = egui::vec2(ui.available_width().max(0.0), ui.spacing().interact_size.y);
                ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    egui::ScrollArea::horizontal().id_salt("tmux-windows").auto_shrink([false, true]).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            for window in &self.windows {
                                let label = if window.name.is_empty() {
                                    format!("@{}", window.id)
                                } else {
                                    window.name.clone()
                                };
                                if ui.add(egui::Button::selectable(Some(window.id) == self.active_window, label)).clicked() {
                                    switch = Some(window.id);
                                }
                            }
                        });
                    });
                });
            });
        });
        if let Some(id) = switch {
            self.select_window(id);
        }
        ui.separator();
    }

    fn show_window(&mut self, ui: &mut egui::Ui, index: usize, preferences: &NativePreferences, focused: bool,
        accepting_input: bool, erase: char, clipboard_output: &mut impl FnMut(&[egui_xterm::TerminalEvent])) {
        let window = &self.windows[index];
        let grid = window.visible.grid;
        let rect = ui.available_rect_before_wrap();
        let workspace_rect = rect;
        if rect.width() < 1.0 || rect.height() < 1.0 {
            return;
        }
        ui.allocate_rect(rect, egui::Sense::hover());
        let [r, g, b] = self.config.theme.scheme.background;
        ui.painter().rect_filled(rect, 0.0, egui::Color32::from_rgb(r, g, b));
        let scale = egui::vec2(rect.width() / f32::from(grid.cols), rect.height() / f32::from(grid.rows));
        let pane_rect = |cell: Geometry| {
            let min = rect.min + egui::vec2(f32::from(cell.x - grid.x) * scale.x, f32::from(cell.y - grid.y) * scale.y);
            egui::Rect::from_min_size(min, egui::vec2(f32::from(cell.cols) * scale.x, f32::from(cell.rows) * scale.y))
        };
        let mut selection = None;
        let mut reveal_cwd = None;
        let mut writes = Vec::new();
        let pressed = ui.input(|input| input.pointer.any_pressed());
        window.visible.visit_panes(&mut |id, grid| {
            let rect = pane_rect(grid);
            let Some(pane) = self.panes.get_mut(&id) else { return };
            let mut child = ui.new_child(
                egui::UiBuilder::new().id_salt(("tmux-pane", id)).max_rect(rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            child.set_clip_rect(ui.clip_rect().intersect(rect));
            if focused && pane.focus.is_some_and(|id| child.memory(|memory| memory.has_focus(id))) {
                apply_backspace(child.ctx(), erase);
            }
            let mut config = pane.runtime.config().clone();
            pane.search.prepare(&mut pane.runtime);
            let rendered = pane.semantic.show(&mut child, &mut pane.runtime, &mut config, preferences.theme);
            if focused && id == window.active_pane {
                pane.search.show(&child, pane.runtime.terminal_mut(), &rendered, workspace_rect);
            }
            clipboard_output(&rendered.events);
            let response = rendered.response;
            pane.focus = Some(response.id);
            if terminal_mouse(&response, pane.runtime.terminal_mut(), preferences, accepting_input && pane.ready) {
                reveal_cwd = Some(id);
            }
            if pane.ready {
                if id == window.active_pane {
                    if focused && self.focus_pane && self.close_pane.is_none() {
                        response.request_focus();
                        self.focus_pane = false;
                    }
                    child.painter().rect_stroke(rect, 0.0, (1.0, ui.visuals().selection.bg_fill), egui::StrokeKind::Inside);
                } else if focused && (response.gained_focus() || (pressed && response.contains_pointer())) {
                    selection = Some(id);
                }
            }
            while let Ok(bytes) = pane.channels.try_recv_input() {
                if self.connected && self.close_pane.is_none() {
                    writes.push((id, bytes));
                }
            }
        });
        let id = window.id;
        let mut divider_commands = Vec::new();
        if self.connected {
            show_dividers(ui, &window.visible, &pane_rect, scale, &mut self.drag_remainder, &mut divider_commands);
            let size = ideal_window_size(ui, &self.config, id, rect);
            let current = WindowSize { id, cols: grid.cols, rows: grid.rows };
            if size == current {
                self.resize = None;
                self.last_size = Some(size);
            } else if self.last_size == Some(size) {
                self.resize = None;
            } else if self.resize.is_none_or(|(pending, _)| pending != size) {
                self.resize = Some((size, Instant::now() + RESIZE_DELAY));
                ui.ctx().request_repaint_after(RESIZE_DELAY);
            }
        }
        if let Some(pane) = selection {
            self.select_pane(id, pane);
        }
        if let Some(pane) = reveal_cwd {
            if !self.queue(Action::Cwd(pane)) {
                self.cwd = Some(Err("Could not query the tmux pane directory.".to_owned()));
            }
        }
        for (pane, bytes) in writes {
            if focused {
                self.note_sender_input(pane, &String::from_utf8_lossy(&bytes));
            }
            self.input(pane, bytes);
        }
        for (pane, direction, cells) in divider_commands {
            self.command(format!("resize-pane -t %{pane} -{direction} {cells}"));
        }
    }

    fn show_close_confirmation(&mut self, ui: &egui::Ui) {
        let Some(pane) = self.close_pane else { return };
        let id = ui.make_persistent_id("tmux-close-pane");
        let modal = egui::Modal::new(id).show(ui.ctx(), |ui| {
            crate::native_panel_style::dialog_shell(ui);
            ui.set_width((ui.ctx().content_rect().width() - ui.spacing().window_margin.sum().x).clamp(1.0, 340.0));
            let heading = tmux_text(ui.ctx(), "Close Pane", "关闭窗格");
            let consequence = tmux_text(ui.ctx(), "Closing this pane terminates its program. Detach keeps all programs running.", "关闭此窗格会终止其中运行的程序。分离会让所有程序继续运行。");
            ui.heading(heading);
            ui.label(format!("{} %{pane}", tmux_text(ui.ctx(), "Close pane", "关闭窗格")));
            ui.weak(consequence);
            ui.add_space(8.0);
            crate::native_panel_style::footer_row(ui, |ui| {
                let close_label = tmux_text(ui.ctx(), "Close Pane", "关闭窗格");
                let cancel_label = tmux_text(ui.ctx(), "Cancel", "取消");
                let close = crate::native_panel_style::danger_button(ui, close_label, true);
                let cancel = ui.button(cancel_label);
                if !close.has_focus() && !cancel.has_focus() {
                    cancel.request_focus();
                }
                let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
                if close.clicked() || (close.has_focus() && enter) {
                    Some(true)
                } else if cancel.clicked() || (cancel.has_focus() && enter) {
                    Some(false)
                } else {
                    None
                }
            }).inner
        });
        if let Some(confirm) = modal.inner.or_else(|| modal.should_close().then_some(false)) {
            if confirm && self.panes.contains_key(&pane) {
                self.command(format!("kill-pane -t %{pane}"));
            }
            self.close_pane = None;
            self.focus_pane = true;
        }
    }
}

fn ideal_window_size(ui: &egui::Ui, config: &TerminalConfig, id: u32, rect: egui::Rect) -> WindowSize {
    let font = egui::FontId::monospace(config.font_size * config.zoom_factor);
    let (width, height) = ui.fonts_mut(|fonts| (fonts.glyph_width(&font, 'M'), fonts.row_height(&font)));
    let ppp = ui.ctx().pixels_per_point();
    let snapped = |points: f32| (points * ppp).round().max(1.0) / ppp;
    let cols = (rect.width() / snapped(width)).floor().clamp(2.0, 1000.0) as u16;
    let rows = (rect.height() / snapped(height)).floor().clamp(2.0, 1000.0) as u16;
    WindowSize { id, cols, rows }
}

fn show_dividers(
    ui: &mut egui::Ui,
    node: &Layout,
    pane_rect: &impl Fn(Geometry) -> egui::Rect,
    scale: egui::Vec2,
    remainder: &mut Option<((u32, bool), f32)>,
    commands: &mut Vec<(u32, char, u32)>,
) {
    let LayoutKind::Split { horizontal, children } = &node.kind else { return };
    for (index, child) in children.iter().enumerate() {
        show_dividers(ui, child, pane_rect, scale, remainder, commands);
        if index + 1 == children.len() {
            break;
        }
        let horizontal = *horizontal;
        let pane = child.first_pane();
        let bounds = pane_rect(node.grid);
        let end = pane_rect(child.grid).max;
        let hit = if horizontal {
            egui::Rect::from_min_max(egui::pos2(end.x, bounds.top()), egui::pos2(end.x + scale.x, bounds.bottom()))
        } else {
            egui::Rect::from_min_max(egui::pos2(bounds.left(), end.y), egui::pos2(bounds.right(), end.y + scale.y))
        };
        let cursor = if horizontal { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::ResizeVertical };
        let id = ui.make_persistent_id(("tmux-divider", pane, horizontal));
        let response = ui.interact(hit, id, egui::Sense::drag()).on_hover_and_drag_cursor(cursor);
        let line = if horizontal { [hit.center_top(), hit.center_bottom()] } else { [hit.left_center(), hit.right_center()] };
        let color = if response.hovered() || response.dragged() { ui.visuals().selection.bg_fill } else { ui.visuals().widgets.noninteractive.bg_stroke.color };
        ui.painter().line_segment(line, (1.0, color));
        let key = (pane, horizontal);
        if response.dragged() {
            let points = response.drag_delta();
            let cells = if horizontal { points.x / scale.x } else { points.y / scale.y };
            let cells = cells + remainder.filter(|(previous, _)| *previous == key).map_or(0.0, |(_, fraction)| fraction);
            let whole = cells.trunc() as i32;
            *remainder = Some((key, cells.fract()));
            if whole != 0 {
                let direction = match (horizontal, whole > 0) { (true, true) => 'R', (true, false) => 'L', (false, true) => 'D', (false, false) => 'U' };
                commands.push((pane, direction, whole.unsigned_abs()));
            }
        } else if response.drag_stopped() && remainder.is_some_and(|(previous, _)| previous == key) {
            *remainder = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_tmux_sender_keeps_the_original_pane_after_selection_changes() {
        let mut workspace = TmuxWorkspace { connected: true, ..Default::default() };
        let grid = Geometry { cols: 80, rows: 24, x: 0, y: 0 };
        let mut pane = Pane::new(&workspace.config, grid);
        pane.ready = true;
        pane.write(b"host$ ", &mut Vec::new());
        workspace.panes.insert(7, pane);
        let ticket = workspace.start_sender_activity(7, "echo first").unwrap();
        workspace.active_window = Some(2);
        assert!(workspace.sender_pane().is_none());
        workspace.send_target_input(7, b"echo first\n").unwrap();
        let pane = workspace.panes.get_mut(&7).unwrap();
        pane.write(b"echo first\r\nfirst\r\nhost$ ", &mut Vec::new());
        assert_eq!(pane.activity.status(), Some((ActivityKind::Command, false)));
        assert_ne!(pane.activity.completion(), ticket);
        workspace.send_target_input(7, b"echo second\n").unwrap();
        assert!(matches!(workspace.actions.pop_front(), Some(Action::Input { pane: 7, bytes, .. }) if bytes == b"echo first\n"));
        assert!(matches!(workspace.actions.pop_front(), Some(Action::Input { pane: 7, bytes, .. }) if bytes == b"echo second\n"));
        workspace.panes.remove(&7);
        assert!(workspace.send_target_input(7, b"echo third\n").is_err());
    }
}
