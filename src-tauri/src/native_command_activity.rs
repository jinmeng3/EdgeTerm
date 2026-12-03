use std::sync::LazyLock;
use std::time::{Duration, Instant};

use egui_xterm::Terminal;

use super::{cursor_line, prompt_end, Prompt};

const AI_QUIET: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ActivityKind {
    Command,
    Ai,
}

struct RunningCommand {
    prompt: Option<Prompt>,
    kind: ActivityKind,
    quiet_at: Option<Instant>,
}

#[derive(Default)]
pub(crate) struct CommandActivity {
    running: Option<RunningCommand>,
    badge: Option<(ActivityKind, bool)>,
    completion: u64,
    prompt: Option<Prompt>,
    osc: ShellMarker,
}

impl CommandActivity {
    pub(crate) fn status(&self) -> Option<(ActivityKind, bool)> {
        self.badge
    }

    pub(crate) fn completion(&self) -> u64 {
        self.completion
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.running.as_ref().and_then(|run| run.quiet_at)
    }
    pub(crate) fn update(&mut self, now: Instant, active: bool) {
        if let Some(run) = &mut self.running {
            if run.quiet_at.is_some_and(|deadline| now >= deadline) {
                run.quiet_at = None;
                self.badge = Some((ActivityKind::Ai, false));
            }
        }
        if active && self.badge.is_some_and(|(_, running)| !running) {
            self.badge = None;
        }
    }

    fn begin(&mut self, prompt: Option<Prompt>, command: &str) {
        let kind = if is_ai_command(command) { ActivityKind::Ai } else { ActivityKind::Command };
        self.running = Some(RunningCommand { prompt, kind, quiet_at: None });
        self.badge = (kind == ActivityKind::Command).then_some((kind, true));
    }

    fn finish(&mut self) {
        if let Some(run) = self.running.take() {
            self.completion = self.completion.wrapping_add(1);
            self.badge = Some((run.kind, false));
        }
    }

    pub(crate) fn note_input(&mut self, terminal: &Terminal, input: &str) {
        if input.is_empty() || TERMINAL_REPORT.is_match(input) { return; }
        if let Some(run) = &mut self.running {
            if run.kind == ActivityKind::Ai {
                run.quiet_at = Some(Instant::now() + AI_QUIET);
                self.badge = Some((ActivityKind::Ai, true));
            }
            return;
        }
        if !input.contains(['\r', '\n']) { return; }
        let Some((marker, mut line)) = cursor_line(terminal) else { return; };
        let end = self.prompt.as_ref().filter(|prompt| prompt.marker == marker && line.starts_with(&prompt.text))
            .map(|prompt| prompt.text.len()).or_else(|| prompt_end(&line));
        let Some(end) = end else { return; };
        let echoed = line.split_off(end);
        let pending = input.trim_matches(['\r', '\n']).trim();
        let command = if pending.is_empty() { echoed.trim() } else { pending };
        if !command.is_empty() {
            self.begin(Some(Prompt { marker, text: line }), command);
        }
    }

    pub(crate) fn advance(&mut self, terminal: &mut Terminal, bytes: &[u8]) {
        if bytes.is_empty() { return; }
        if let Some(run) = &mut self.running {
            if run.quiet_at.is_some() { run.quiet_at = Some(Instant::now() + AI_QUIET); }
        }
        let mut from = 0;
        for (i, &byte) in bytes.iter().enumerate() {
            match self.osc.push(byte) {
                Some(b'A') => {
                    self.finish();
                    self.prompt = None;
                }
                Some(b'B') => {
                    terminal.advance(&bytes[from..i]);
                    from = i;
                    self.prompt = cursor_line(terminal).map(|(marker, text)| Prompt { marker, text });
                }
                Some(b'C') => {
                    let prompt = self.prompt.take();
                    if self.running.is_some() { continue; }
                    terminal.advance(&bytes[from..i]);
                    from = i;
                    if !terminal.active_modes().alt_screen {
                        let line = cursor_line(terminal).map(|(_, text)| text).unwrap_or_default();
                        let command = prompt.as_ref().and_then(|prompt| line.strip_prefix(&prompt.text))
                            .or_else(|| prompt_end(&line).map(|end| &line[end..])).unwrap_or("");
                        self.begin(prompt, command.trim());
                    }
                }
                Some(b'D') => self.finish(),
                _ => {}
            }
        }
        terminal.advance(&bytes[from..]);
        if self.running.as_ref().and_then(|run| run.prompt.as_ref())
            .is_some_and(|prompt| prompt.returned(terminal))
        {
            self.finish();
        }
    }

    pub(crate) fn start_sender(&mut self, terminal: &Terminal, command: &str) -> Option<u64> {
        if self.running.is_some() {
            self.note_input(terminal, command);
            return None;
        }
        if command.trim().is_empty() { return None; }
        let prompt = self.prompt.as_ref().filter(|prompt| {
            cursor_line(terminal).is_some_and(|(marker, text)| marker == prompt.marker && text == prompt.text)
        }).cloned().or_else(|| Prompt::current(terminal))?;
        self.begin(Some(prompt), command);
        Some(self.completion)
    }
}

static TERMINAL_REPORT: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?s)^(?:\x1b\[[?>]?[0-9;]*(?:[cnRtIO]|\$y)|\x1b\[<[0-9;]*[Mm]|\x1b\[M.{3}|\x1b\][0-9]+;.*?(?:\x07|\x1b\\)|\x1bP.*?\x1b\\)+$").unwrap()
});

// Observe OSC 133 boundaries without consuming bytes from the terminal engine.
// Only the fixed prefix and marker are retained across transport reads.
#[derive(Default)]
enum ShellMarker {
    #[default]
    Ground,
    Escape,
    Osc { prefix: usize, marker: u8 },
    String { osc: bool, escaped: bool, marker: u8 },
}

impl ShellMarker {
    fn push(&mut self, byte: u8) -> Option<u8> {
        let mut event = None;
        *self = match *self {
            Self::Ground if byte == 0x1b => Self::Escape,
            Self::Ground => Self::Ground,
            Self::Escape => match byte {
                b']' => Self::Osc { prefix: 0, marker: 0 },
                b'P' | b'X' | b'^' | b'_' => Self::String { osc: false, escaped: false, marker: 0 },
                0x1b => Self::Escape,
                _ => Self::Ground,
            },
            Self::Osc { prefix, marker } => match byte {
                0x07 => { event = (marker != 0).then_some(marker); Self::Ground }
                0x1b => Self::String { osc: true, escaped: true, marker },
                0x18 | 0x1a => Self::Ground,
                _ if b"133;".get(prefix) == Some(&byte) => Self::Osc { prefix: prefix + 1, marker: 0 },
                b'A'..=b'D' if prefix == 4 => Self::Osc { prefix: 5, marker: byte },
                b';' if prefix == 5 => Self::String { osc: true, escaped: false, marker },
                _ => Self::String { osc: true, escaped: false, marker: 0 },
            },
            Self::String { osc, escaped, marker } => match byte {
                b'\\' if escaped => { event = (marker != 0).then_some(marker); Self::Ground }
                0x07 if osc && !escaped => { event = (marker != 0).then_some(marker); Self::Ground }
                0x18 | 0x1a => Self::Ground,
                _ if escaped && osc => {
                    *self = Self::Escape;
                    return self.push(byte);
                }
                _ => Self::String { osc, escaped: byte == 0x1b, marker },
            },
        };
        event
    }
}

fn is_ai_command(command: &str) -> bool {
    static SEPARATORS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"&&|\|\||;").unwrap());
    fn binary(token: &str) -> String {
        let mut name = token.rsplit(['/', '\\']).next().unwrap_or(token).to_ascii_lowercase();
        if let Some((stem, "exe" | "cmd" | "bat" | "ps1")) = name.rsplit_once('.') {
            name.truncate(stem.len());
        }
        name
    }
    SEPARATORS.split(command).filter(|part| !part.contains('|')).any(|part| {
        let mut words = part.split_whitespace().peekable();
        let mut prefixed = false;
        while let Some(word) = words.next() {
            let assignment = word.split_once('=').is_some_and(|(name, _)| {
                !name.is_empty() && !name.as_bytes()[0].is_ascii_digit()
                    && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            });
            if assignment || (prefixed && word.starts_with('-')) { continue; }
            let name = binary(word);
            if matches!(name.as_str(), "sudo" | "doas" | "env" | "command" | "exec" | "time" | "nohup" | "npx" | "pnpx" | "bunx" | "uvx") {
                prefixed = true;
                continue;
            }
            if matches!((name.as_str(), words.peek().copied()),
                ("npm", Some("exec")) | ("pnpm", Some("dlx" | "exec")) | ("yarn", Some("dlx"))
                | ("bun", Some("x")) | ("uv" | "deno", Some("run")))
            {
                words.next();
                prefixed = true;
                continue;
            }
            if !matches!(name.as_str(), "claude" | "codex" | "gemini" | "aider" | "cursor-agent" | "copilot"
                | "amp" | "opencode" | "crush" | "goose" | "qwen" | "droid" | "openhands" | "grok" | "claude-code" | "gemini-cli")
            { return false; }
            let first = words.clone().find(|arg| !arg.starts_with('-'));
            return !matches!(first, Some("exec" | "run" | "mcp" | "update" | "upgrade" | "install" | "uninstall"
                | "doctor" | "config" | "login" | "logout" | "auth" | "help" | "version" | "completion" | "setup-token" | "migrate-installer"))
                && !words.any(|arg| matches!(arg, "-p" | "--print" | "--prompt" | "-m" | "--message" | "-h" | "--help" | "-v" | "-V" | "--version"));
        }
        false
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_command_activity_tracks_split_osc_and_plain_prompts() {
        let mut terminal = Terminal::new(80, 10, Default::default());
        let mut activity = CommandActivity::default();
        activity.advance(&mut terminal, b"\x1b]133;");
        activity.advance(&mut terminal, b"C\x1b");
        activity.advance(&mut terminal, b"\\running");
        assert_eq!(activity.status(), Some((ActivityKind::Command, true)));
        activity.advance(&mut terminal, b"\x1b]133;D;0\x07\r\nuser$ ");
        assert_eq!(activity.status(), Some((ActivityKind::Command, false)));
        activity.update(Instant::now(), true);
        assert_eq!(activity.status(), None);
        let started = activity.start_sender(&terminal, "echo hi").unwrap();
        activity.advance(&mut terminal, b"echo hi\r\nhi\r\nuser$ ");
        assert_ne!(activity.completion(), started);
        let continuation = activity.start_sender(&terminal, "select").unwrap();
        activity.advance(&mut terminal, b"select\r\n    -> ");
        assert_ne!(activity.completion(), continuation);
    }

    #[test]
    fn native_command_activity_reads_wrapped_prompt_and_exact_width_input() {
        let mut terminal = Terminal::new(8, 5, Default::default());
        let mut activity = CommandActivity::default();
        activity.advance(&mut terminal, b"host$ codex.exe ");
        assert_eq!(cursor_line(&terminal).unwrap().1, "host$ codex.exe ");
        activity.note_input(&terminal, "\r");
        assert_eq!(activity.status(), None);
        activity.note_input(&terminal, "test\r");
        assert_eq!(activity.status(), Some((ActivityKind::Ai, true)));
    }

    #[test]
    fn native_command_activity_tracks_sender_with_a_custom_osc_prompt() {
        let mut terminal = Terminal::new(80, 10, Default::default());
        let mut activity = CommandActivity::default();
        activity.advance(&mut terminal, b"\x1b]133;A\x07ready! \x1b]133;B\x07");
        let submitted = activity.start_sender(&terminal, "first").unwrap();
        activity.advance(&mut terminal, b"first\r\nworking\r\n");
        assert_eq!(activity.completion(), submitted);
        activity.advance(&mut terminal, b"\x1b]133;D\x07\x1b]133;A\x07ready! \x1b]133;B\x07");
        assert_ne!(activity.completion(), submitted);
        assert!(activity.start_sender(&terminal, "second").is_some());
    }

    #[test]
    fn native_ai_activity_tracks_turns_without_counting_terminal_reports() {
        let mut terminal = Terminal::new(80, 10, Default::default());
        let mut activity = CommandActivity::default();
        activity.advance(&mut terminal, b"user$ ");
        assert!(activity.start_sender(&terminal, "cd repo && npx -y @anthropic-ai/claude-code").is_some());
        assert_eq!(activity.status(), None);
        activity.note_input(&terminal, "\x1b[2;3R\x1b[I");
        assert_eq!(activity.status(), None);
        activity.note_input(&terminal, "hello");
        assert_eq!(activity.status(), Some((ActivityKind::Ai, true)));
        activity.update(Instant::now() + AI_QUIET, false);
        assert_eq!(activity.status(), Some((ActivityKind::Ai, false)));
        activity.note_input(&terminal, "more");
        assert_eq!(activity.status(), Some((ActivityKind::Ai, true)));
        assert!(!is_ai_command("codex exec hello"));
        assert!(!is_ai_command("echo hello | claude"));
    }
}
