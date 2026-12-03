use std::sync::Arc;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use eframe::egui;
use egui_xterm::Terminal;

use super::{Connection, NativeApp, NativeTerminal};
use crate::model::LineEnding;
use crate::native_zmodem::ZmodemBridge;

#[path = "native_command_activity.rs"]
mod activity;
pub(crate) use activity::{ActivityKind, CommandActivity};

const LINE_GAP: Duration = Duration::from_millis(100);
const PROMPT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy)]
pub(super) enum SenderTarget {
    Shell,
    Tmux(u32),
}

pub(super) struct SenderRun {
    units: Arc<[String]>,
    next: usize,
    remaining: usize,
    ending: &'static str,
    target: SenderTarget,
    wait: Option<(Instant, Option<u64>)>,
}

#[derive(Clone)]
struct Prompt {
    marker: u64,
    text: String,
}

impl Prompt {
    fn current(terminal: &Terminal) -> Option<Self> {
        let (row, text) = cursor_line(terminal)?;
        if prompt_end(&text) != Some(text.len()) { return None; }
        Some(Self { marker: row, text })
    }

    fn returned(&self, terminal: &Terminal) -> bool {
        let Some((marker, text)) = cursor_line(terminal) else { return false; };
        marker > self.marker && (text == self.text || prompt_end(&text) == Some(text.len()))
    }
}

pub(super) fn cursor_line(terminal: &Terminal) -> Option<(u64, String)> {
    if terminal.active_modes().alt_screen { return None; }
    let (col, row) = terminal.cursor_pos();
    let cursor_end = usize::from(col) + usize::from(terminal.cursor().pending_wrap);
    let grid = terminal.grid();
    let last = grid.history_len() + usize::from(row);
    let mut first = last;
    while first > 0 && grid.row_by_buf(first - 1).is_some_and(|row| row.soft_wrapped()) {
        first -= 1;
    }
    let marker = grid.oldest_abs_line().0 + first as u64;
    let mut text = String::new();
    for index in first..=last {
        let line = grid.row_by_buf(index)?;
        let len = if index == last { line.len().min(cursor_end) } else { line.len() };
        for cell in &line.cells()[..len] {
            if cell.is_wide_spacer() || cell.is_wrap_spacer() || cell.is_sized_spacer() { continue; }
            if let Some(extra) = grid.cell_extra(cell.extra_id) {
                extra.write_grapheme(cell.codepoint, &mut text);
            } else {
                text.push(cell.codepoint);
            }
        }
    }
    Some((marker, text))
}

pub(super) fn prompt_end(line: &str) -> Option<usize> {
    static PROMPT: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(concat!(
        r"^(?:",
        r"(?:PS(?:\s?(?:[A-Za-z]:\\|[/~])[^<>|]*)?|[A-Za-z]:\\[^<>|]*)> ?|",
        r"\[?[\w.-]+@[\w.-]+(?::|\s+)[^\]$#>%❯]*?\]?\s*[$#>%❯](?: |$)|",
        r"<[^<>\s]+>(?: |$)|\[[~*]?[^\[\]\s]+\](?: |$)|",
        r"[\w.@-]+(?:\([^()]+\))?[#>](?: |$)|",
        r"\s*(?:\d+>?|(?:\.\s?){3,}>?|->|['\x22`]>|/\*>|>)\s|",
        r"[\w.-]+[=\-*'\x22$(^!][*!?]?[#>]\s|",
        r"(?:[A-Za-z~/][\w.~/-]*\s?)?(?:>>>|[$%❯➜])(?: |$)|",
        r"[A-Za-z~/][\w.~/-]*\s?#(?: |$)|#(?: |$)",
        r")",
    )).expect("valid prompt matcher"));
    PROMPT.find(line).map(|found| found.end())
}

impl NativeApp {
    pub(super) fn start_sender_run(&mut self, session_ids: Vec<String>, text: String, ending: LineEnding, repeat: u8) {
        let units: Arc<[String]> = text.lines().map(str::to_owned).collect();
        if units.is_empty() || repeat == 0 { return; }
        let ending = match ending { LineEnding::None => "", LineEnding::Lf => "\n", LineEnding::Crlf => "\r\n" };
        let mut skipped = 0;
        for id in session_ids {
            let target = self.terminals.get(&id).filter(|session| {
                session.connection == Connection::Connected && session.files.is_none()
            }).and_then(|session| {
                if session.tmux.is_active() { session.tmux.sender_pane().map(SenderTarget::Tmux) }
                else { Some(SenderTarget::Shell) }
            });
            let Some(target) = target.filter(|_| !self.sender_runs.contains_key(&id)
                && !self.xmodem.contains_key(&id)
                && !self.zmodem.get(&id).is_some_and(ZmodemBridge::is_active))
            else { skipped += 1; continue; };
            self.sender_runs.insert(id, SenderRun { next: 0, remaining: units.len() * usize::from(repeat),
                units: Arc::clone(&units), ending, target, wait: None });
        }
        if skipped > 0 { self.notice = Some(crate::native_app::NativeNotice::failure(format!("Sender skipped {skipped} unavailable or busy sessions"))); }
    }

    pub(super) fn poll_sender_runs(&mut self, ctx: &egui::Context) {
        if self.sender_runs.is_empty() { return; }
        let now = Instant::now();
        let mut jobs = std::mem::take(&mut self.sender_runs);
        jobs.retain(|id, job| {
            let Some(session) = self.terminals.get(id) else { return false; };
            let activity = match job.target {
                SenderTarget::Tmux(pane) => session.tmux.pane_activity(pane),
                SenderTarget::Shell if !session.tmux.is_active() => Some(&session.activity),
                SenderTarget::Shell => None,
            };
            let Some(activity) = activity else {
                self.notice = Some(crate::native_app::NativeNotice::connection("Sender stopped because the target terminal changed or closed"));
                return false;
            };
            if let Some((deadline, completion)) = job.wait {
                if now < deadline && completion.is_none_or(|value| value == activity.completion()) {
                    ctx.request_repaint_after(deadline.duration_since(now));
                    return true;
                }
            }
            let command = &job.units[job.next];
            let host = format!("{}:{}", session.info.protocol, session.info.address);
            let mut payload = String::with_capacity(command.len() + job.ending.len());
            payload.push_str(command);
            payload.push_str(job.ending);
            if let Err(error) = self.send_terminal_input(id, job.target, &payload) {
                self.notice = Some(crate::native_app::NativeNotice::failure(format!("Sender action failed: {error}")));
                return false;
            }
            let session = self.terminals.get_mut(id).unwrap();
            let completion = if job.ending.is_empty() {
                match job.target {
                    SenderTarget::Shell => session.activity.note_input(session.runtime.terminal(), command),
                    SenderTarget::Tmux(pane) => session.tmux.note_sender_input(pane, command),
                }
                None
            } else {
                match job.target {
                    SenderTarget::Shell => session.activity.start_sender(session.runtime.terminal(), command),
                    SenderTarget::Tmux(pane) => session.tmux.start_sender_activity(pane, command),
                }
            };
            if let Err(error) = self.state.store.record_command(command, &host) {
                self.notice = Some(crate::native_app::NativeNotice::failure(format!("Could not record command history: {error}")));
            }
            job.remaining -= 1;
            if job.remaining == 0 { return false; }
            job.next = (job.next + 1) % job.units.len();
            let delay = if completion.is_some() { PROMPT_TIMEOUT } else { LINE_GAP };
            job.wait = Some((now + delay, completion));
            ctx.request_repaint_after(LINE_GAP);
            true
        });
        self.sender_runs = jobs;
    }

    pub(super) fn update_command_activity(&mut self) {
        let now = Instant::now();
        for (id, session) in &mut self.terminals {
            let active = self.active.as_deref() == Some(id.as_str());
            session.activity.update(now, active);
            session.tmux.update_activity(now, active);
        }
    }
}

impl NativeTerminal {
    pub(super) fn activity_status(&self) -> Option<(ActivityKind, bool)> {
        if self.connection != Connection::Connected { return None; }
        if self.tmux.is_active() { self.tmux.activity_status() } else { self.activity.status() }
    }
}
