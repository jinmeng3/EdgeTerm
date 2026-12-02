use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use egui_xterm::Terminal;

use super::NativeApp;
use crate::model::LineEnding;
use crate::native_zmodem::ZmodemBridge;

const LINE_GAP: Duration = Duration::from_millis(100);
const PROMPT_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct SenderRun {
    units: Arc<[String]>,
    next: usize,
    remaining: usize,
    ending: &'static str,
    wait: Option<(Instant, Option<Prompt>)>,
}

struct Prompt {
    marker: u64,
    text: String,
}

impl Prompt {
    fn current(terminal: &Terminal) -> Option<Self> {
        let (row, text) = cursor_line(terminal)?;
        let end = prompt_end(&text)?;
        if end != text.len() { return None; }
        Some(Self { marker: row, text })
    }

    fn returned(&self, terminal: &Terminal) -> bool {
        let Some(next) = Self::current(terminal) else { return false; };
        next.marker > self.marker && (next.text == self.text || next.text.trim_end().ends_with(['$', '#', '>', '%']))
    }
}

pub(super) fn cursor_line(terminal: &Terminal) -> Option<(u64, String)> {
    if terminal.active_modes().alt_screen || terminal.display_offset() != 0 { return None; }
    let (row, _) = terminal.cursor_pos();
    let marker = terminal.grid().live_viewport_to_abs(usize::from(row)).0;
    Some((marker, terminal.visible_line_text(row)?))
}

pub(super) fn prompt_end(line: &str) -> Option<usize> {
    if line.trim_start().starts_with('>') { return None; }
    line.char_indices().find_map(|(index, marker)| {
        let before = &line[..index];
        let after = &line[index + marker.len_utf8()..];
        let shell = matches!(marker, '$' | '#' | '%') && (index == 0 || !before.ends_with(char::is_whitespace));
        let path = marker == '>' && (before.starts_with("PS ") || before.as_bytes().get(1) == Some(&b':'));
        if (shell || path) && (after.is_empty() || after.starts_with(' ')) {
            Some(index + marker.len_utf8() + usize::from(after.starts_with(' ')))
        } else {
            None
        }
    })
}

impl NativeApp {
    pub(super) fn start_sender_run(&mut self, session_ids: Vec<String>, text: String, ending: LineEnding, repeat: u8) {
        let units: Arc<[String]> = text.lines().map(str::to_owned).collect();
        if units.is_empty() || repeat == 0 { return; }
        let ending = match ending { LineEnding::None => "", LineEnding::Lf => "\n", LineEnding::Crlf => "\r\n" };
        let mut skipped = 0;
        for id in session_ids {
            if self.sender_runs.contains_key(&id) || !self.terminals.get(&id).is_some_and(|session| {
                session.connection == super::Connection::Connected
                    && !matches!(session.info.kind, crate::model::SessionKind::Ftp | crate::model::SessionKind::Sftp)
            }) || self.xmodem.contains_key(&id)
                || self.zmodem.get(&id).is_some_and(ZmodemBridge::is_active)
            {
                skipped += 1;
                continue;
            }
            self.sender_runs.insert(id, SenderRun { next: 0, remaining: units.len() * usize::from(repeat),
                units: Arc::clone(&units), ending, wait: None });
        }
        if skipped > 0 { self.notice = Some(format!("Sender skipped {skipped} unavailable or busy sessions")); }
    }

    pub(super) fn poll_sender_runs(&mut self, ctx: &egui::Context) {
        if self.sender_runs.is_empty() { return; }
        let now = Instant::now();
        let mut jobs = std::mem::take(&mut self.sender_runs);
        jobs.retain(|id, job| {
            let Some(session) = self.terminals.get(id) else { return false; };
            let tracked_terminal = (!session.tmux.is_active()).then(|| session.runtime.terminal());
            if let Some((deadline, prompt)) = &job.wait {
                if now < *deadline && !prompt.as_ref().zip(tracked_terminal).is_some_and(|(prompt, terminal)| prompt.returned(terminal)) {
                    let delay = deadline.duration_since(now);
                    ctx.request_repaint_after(if prompt.is_some() { delay.min(LINE_GAP) } else { delay });
                    return true;
                }
            }
            let prompt = if job.ending.is_empty() { None } else { tracked_terminal.and_then(Prompt::current) };
            let command = &job.units[job.next];
            let host = format!("{}:{}", session.info.protocol, session.info.address);
            let mut payload = String::with_capacity(command.len() + job.ending.len());
            payload.push_str(command);
            payload.push_str(job.ending);
            if let Err(error) = self.send_terminal_input(id, &payload) {
                self.notice = Some(format!("Sender action failed: {error}"));
                return false;
            }
            if let Err(error) = self.state.store.record_command(command, &host) {
                self.notice = Some(format!("Could not record command history: {error}"));
            }
            job.remaining -= 1;
            if job.remaining == 0 { return false; }
            job.next = (job.next + 1) % job.units.len();
            let delay = if prompt.is_some() { PROMPT_TIMEOUT } else { LINE_GAP };
            job.wait = Some((now + delay, prompt));
            ctx.request_repaint_after(LINE_GAP);
            true
        });
        self.sender_runs = jobs;
    }
}
