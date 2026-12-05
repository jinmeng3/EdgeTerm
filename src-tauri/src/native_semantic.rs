use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, LazyLock, Weak};

use eframe::egui::{
    self,
    epaint::{Mesh, WHITE_UV},
    Color32, Rect, Shape, TextureId,
};
use egui_xterm::{
    CellFlags, Terminal, TerminalConfig, TerminalInput, TerminalResponse, TerminalRuntime,
};
use regex::{Captures, Match, Regex};

use crate::model::Theme;

const MAX_LINE: usize = 4_000;
const MAX_PUNCTUATION_LINE: usize = 1_000;
const MAX_RANGES: usize = 240;
const BLINK_FLAGS: CellFlags = CellFlags::BLINK_SLOW.union(CellFlags::BLINK_RAPID);

macro_rules! rx {
    ($source:literal) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($source).expect($source));
        &*RE
    }};
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Ink(u32, u32);

impl Ink {
    fn color(self, light: bool) -> Color32 {
        rgb(if light { self.1 } else { self.0 })
    }
}

fn rgb(color: u32) -> Color32 {
    Color32::from_rgb((color >> 16) as u8, (color >> 8) as u8, color as u8)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Style {
    foreground: Ink,
    background: Option<Ink>,
    underline: bool,
}

impl Style {
    const fn plain(foreground: Ink) -> Self {
        Self { foreground, background: None, underline: false }
    }
}

struct Span {
    bytes: Range<usize>,
    style: Style,
}

struct Line {
    spans: Vec<Span>,
    band: Option<Color32>,
}

const ROSE: Ink = Ink(0xff6188, 0xd6336c);
const RED: Ink = Ink(0xff5c57, 0xd32f2f);
const CORAL: Ink = Ink(0xff7f50, 0xc93d0a);
const ORANGE: Ink = Ink(0xfd971f, 0xb85208);
const AMBER: Ink = Ink(0xffb454, 0x9a6600);
const YELLOW: Ink = Ink(0xe6db74, 0x8a7000);
const GOLD: Ink = Ink(0xffd866, 0x9a6b00);
const LIME: Ink = Ink(0xa6e22e, 0x4f7d00);
const GREEN: Ink = Ink(0x3fd463, 0x22804e);
const MINT: Ink = Ink(0x5fd7c0, 0x0b7f70);
const CYAN: Ink = Ink(0x66d9ef, 0x0a7ea4);
const SKY: Ink = Ink(0x7fb4ff, 0x1a6fd0);
const BLUE: Ink = Ink(0x6796e6, 0x1e5bb8);
const VIOLET: Ink = Ink(0xab9df2, 0x6f42c1);
const PURPLE: Ink = Ink(0xae81ff, 0x7e3fbf);
const ORCHID: Ink = Ink(0xda70d6, 0xb23fb2);
const PINK: Ink = Ink(0xf78fb3, 0xc2185b);
const SLATE: Ink = Ink(0x8a9bb0, 0x5b6b7b);
const GRAY: Ink = Ink(0x8c8c8c, 0x767676);

struct Standard<'a> {
    text: &'a str,
    claimed: Vec<bool>,
    line: Line,
}

impl<'a> Standard<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, claimed: vec![false; text.len()], line: Line { spans: Vec::new(), band: None } }
    }

    fn add(&mut self, bytes: Range<usize>, style: Style) {
        if bytes.is_empty() || self.line.spans.len() >= MAX_RANGES || self.claimed[bytes.clone()].contains(&true) {
            return;
        }
        self.claimed[bytes.clone()].fill(true);
        self.line.spans.push(Span { bytes, style });
    }

    fn token(&mut self, bytes: Range<usize>, ink: Ink) {
        self.add(bytes, Style::plain(ink));
    }

    fn group(&mut self, group: Option<Match<'_>>, ink: Ink) {
        if let Some(group) = group {
            self.token(group.range(), ink);
        }
    }

    fn matches(&mut self, pattern: &Regex, ink: Ink) {
        for found in pattern.find_iter(self.text) {
            self.token(found.range(), ink);
        }
    }

    fn links(&mut self, pattern: &Regex, ink: Ink) {
        for found in pattern.find_iter(self.text) {
            self.add(found.range(), Style { underline: true, ..Style::plain(ink) });
        }
    }

    fn captures(&mut self, pattern: &Regex, ink: Ink) {
        self.filtered(self.text, 0, pattern, ink, |_, _| true);
    }

    // The suffix check is zero-width, so consecutive tokens can share the delimiter.
    fn filtered(&mut self, text: &str, offset: usize, pattern: &Regex, ink: Ink,
        accept: impl Fn(&str, &str) -> bool) {
        let mut start = 0;
        while let Some(found) = pattern.captures_at(text, start) {
            let Some(group) = found.get(1) else { break; };
            if accept(group.as_str(), &text[group.end()..]) {
                self.token(offset + group.start()..offset + group.end(), ink);
                start = found.get(0).unwrap().end();
            } else {
                start = group.start() + group.as_str().chars().next().unwrap().len_utf8();
            }
        }
    }

    fn parts(&mut self, pattern: &Regex, inks: &[Ink]) {
        for found in pattern.captures_iter(self.text) {
            for (index, &ink) in inks.iter().enumerate() {
                self.group(found.get(index + 1), ink);
            }
        }
    }

    fn finish(mut self) -> Line {
        self.line.spans.sort_unstable_by_key(|span| span.bytes.start);
        let mut kept = 0;
        for index in 0..self.line.spans.len() {
            let spans = &mut self.line.spans;
            if kept > 0 && spans[kept - 1].bytes.end == spans[index].bytes.start
                && spans[kept - 1].style == spans[index].style
            {
                spans[kept - 1].bytes.end = spans[index].bytes.end;
            } else {
                spans.swap(kept, index);
                kept += 1;
            }
        }
        self.line.spans.truncate(kept);
        self.line
    }
}

fn band(base: Color32, ink: Ink, light: bool, strength: f32) -> Color32 {
    let [br, bg, bb, _] = base.to_array();
    let [r, g, b, _] = ink.color(light).to_array();
    let mix = |base: u8, over: u8| (f32::from(base) + (f32::from(over) - f32::from(base))
        * strength * if light { 0.7 } else { 1.0 }).round() as u8;
    Color32::from_rgb(mix(br, r), mix(bg, g), mix(bb, b))
}

fn space_or_end(suffix: &str) -> bool {
    suffix.chars().next().is_none_or(char::is_whitespace)
}

fn word(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn prompt(text: &str, sliced: bool) -> Option<(Prompt, Captures<'_>)> {
    if let Some(found) = rx!(r"^(?:(PS)\s?([A-Za-z]:\\[^<>|]*?|[/~][^<>|]*?)?|([A-Za-z]:\\[^<>|]*?))>").captures(text) {
        return Some((Prompt::Windows, found));
    }
    if let Some(found) = rx!(r"^\[?([A-Za-z0-9._-]+)@([A-Za-z0-9._-]+)(?::|\s+)([^\]$#>%❯]*?)\]?\s*([$#>%❯])").captures(text) {
        if space_or_end(&text[found.get(0).unwrap().end()..]) {
            return Some((Prompt::UserHost, found));
        }
    }
    let found = rx!(r"^([A-Za-z~/][\w.~/-]*\s?)?(>>>|[$#%>❯➜])").captures(text)?;
    let suffix = &text[found.get(0)?.end()..];
    (space_or_end(suffix) && (sliced || !suffix.is_empty())
        && (found.get(1).is_some() || &found[2] != "#")).then_some((Prompt::Bare, found))
}

enum Prompt { Windows, UserHost, Bare }

fn is_table_header(text: &str) -> bool {
    let text = text.trim();
    if text.contains([':', '=', ',', '"', '\'', '`'])
        || (!rx!(r"\s{2,}").is_match(text) && text.bytes().any(|b| b.is_ascii_lowercase()))
    {
        return false;
    }
    let mut count = 0;
    let mut capitals = 0;
    for token in text.split_whitespace() {
        count += 1;
        if rx!(r"^[%A-Z][A-Za-z0-9%/()._+\-]*$").is_match(token) {
            capitals += 1;
        } else if !rx!(r"^[a-z]{1,4}$").is_match(token) {
            return false;
        }
    }
    count >= 3 && capitals * 3 >= count * 2
}

fn standard_line(text: &str, light: bool, base: Color32, sliced: bool) -> Line {
    let mut out = Standard::new(text);
    let unix_mode = rx!(r"^[bcdlps-][rwxStTs-]{9}[+@.]?(?:\s|$)").is_match(text);
    let powershell_mode = !text.starts_with("------")
        && rx!(r"^[dl-][a-][r-][h-][s-][l-]\s").is_match(text);
    let mut whole = |ink| out.token(0..text.len(), ink);
    let mut ground = None;
    let whole_line = if rx!(r"^@@(?:\s|$)").is_match(text) {
        whole(CYAN); true
    } else if text.starts_with('+') && !text.starts_with("+++") {
        whole(LIME); ground = Some((LIME, 0.11)); true
    } else if text.starts_with('-') && !text.starts_with("---") && !unix_mode && !powershell_mode
        && !rx!(r"^- \S").is_match(text)
    {
        whole(RED); ground = Some((RED, 0.11)); true
    } else if rx!(r"^(?:\+\+\+|---)\s").is_match(text) {
        whole(SLATE); true
    } else if rx!(r"^\s*(?:#!|#+(?:\s|$)|//(?:\s|$))").is_match(text) {
        whole(GRAY); true
    } else if rx!(r"^\s*\[[^\]\s][^\]]*\]\s*$").is_match(text) {
        whole(VIOLET); true
    } else if is_table_header(text) {
        whole(SKY); ground = Some((SKY, 0.09)); true
    } else {
        false
    };
    if ground.is_none() {
        if rx!(r"(?:^|[\s\[(|])(?:ERROR|FATAL|PANIC|CRIT(?:ICAL)?|EMERG(?:ENCY)?|SEVERE|Traceback)\b|^\s*error(?:\[E\d+\])?:").is_match(text) {
            ground = Some((RED, 0.13));
        } else if rx!(r"(?:^|[\s\[(|])WARN(?:ING)?\b|^\s*warning:").is_match(text) {
            ground = Some((AMBER, 0.11));
        }
    }
    out.line.band = ground.map(|(ink, strength)| band(base, ink, light, strength));
    if whole_line {
        return out.finish();
    }

    for found in rx!(r"(?:^|\s)([bcdlps-][rwxStTs-]{9}[+@.]?)").captures_iter(text) {
        let token = found.get(1).unwrap();
        if space_or_end(&text[token.end()..]) {
            mode_runs(&mut out, token, |i, ch| match (i, ch) {
                (0, '-') | (10, _) | (_, '-') => GRAY,
                (0, _) => PURPLE,
                (_, 'r') => SKY,
                (_, 'w') => AMBER,
                _ => RED,
            });
        }
    }
    for found in rx!(r"(?:^|\s)([dl-][a-][r-][h-][s-][l-])").captures_iter(text) {
        let token = found.get(1).unwrap();
        if token.as_str() != "------" && text[token.end()..].starts_with(char::is_whitespace) {
            mode_runs(&mut out, token, |_, ch| match ch {
                'd' => PURPLE, 'a' => SKY, 'r' => AMBER, 'h' => SLATE, 's' => RED, 'l' => MINT,
                _ => GRAY,
            });
        }
    }
    if unix_mode {
        out.parts(rx!(r"^\S+\s+\d+\s+([\w.$-]+)\s+([\w.$-]+)\s"), &[LIME, MINT]);
    }
    if let Some((kind, found)) = prompt(text, sliced) {
        let end = found.get(0).unwrap().end();
        let powershell = matches!(kind, Prompt::Windows) && found.get(1).is_some();
        match kind {
            Prompt::Windows => {
                out.group(found.get(1), MINT);
                out.group(found.get(2).or_else(|| found.get(3)), YELLOW);
                out.token(end - 1..end, ROSE);
            }
            Prompt::UserHost => {
                out.group(found.get(1), if &found[1] == "root" { RED } else { LIME });
                out.group(found.get(2), MINT);
                let path = found.get(3).unwrap();
                let start = path.end() - path.as_str().trim_start().len();
                out.token(start..start + path.as_str().trim().len(), YELLOW);
                out.group(found.get(4), ROSE);
            }
            Prompt::Bare => {
                if let Some(path) = found.get(1) {
                    out.token(0..path.as_str().trim_end().len(), YELLOW);
                }
                out.group(found.get(2), ROSE);
            }
        }
        out.line.band = None;
        command_line(&mut out, end, powershell);
        return out.finish();
    }

    if rx!(r"(?i)^\s*(?:usage:|options:|commands:|positional arguments:|optional arguments:)").is_match(text) {
        out.token(text.len() - text.trim_start().len()..text.find(':').unwrap(), VIOLET);
    }
    if rx!(r"(?i)^\s*(?:Welcome to|\* Documentation:|\* Management:|\* Support:|Last login:|The following built-in and plugins|A tool for managing and deploying)").is_match(text) {
        out.token(0..text.len(), BLUE);
    }
    out.matches(rx!(r"(?i)\b(?:update(?:s| can| is)|security updates?|extended security maintenance|ESM|apt list|apt update|sudo apt)\b"), AMBER);
    out.captures(rx!(r"^\s*(Compiling|Checking|Building|Bundling|Downloading|Downloaded|Fetching|Cloning|Resolving|Updating|Installing|Installed|Documenting|Packaging|Uploading|Verifying|Linking|Testing|Running|Generating|Collecting|Preparing|Extracting|Pulling|Pushing|Creating|Removing|Starting|Stopping)\b"), SKY);
    out.captures(rx!(r"^\s*(Finished|Done|Success|Succeeded|Passed)\b"), GREEN);
    out.parts(rx!(r"\b(Mon|Tue|Wed|Thu|Fri|Sat|Sun)\s+(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)\s+(\d{1,2})\s+(\d{2}:\d{2}:\d{2}(?:\.\d+)?)\s+([A-Z]{2,5}|[+-]\d{4})\s+(\d{4})\b"), &[ORCHID, ORCHID, PURPLE, GREEN, SLATE, PURPLE]);
    out.links(rx!(r#"(?i)\b(?:https?|ftp|ssh|ws|wss)://[^\s<>"']+"#), SKY);
    out.links(rx!(r"(?i)\b[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}\b"), CYAN);
    out.matches(rx!(r"(?i)\b(?:[0-9a-f]{2}[:-]){5}[0-9a-f]{2}\b"), MINT);
    out.filtered(text, 0, ipv6(), MINT, |_, suffix| !suffix.starts_with(|ch| word(ch) || ch == ':'));
    out.matches(rx!(r"\b(?:\d{1,3}\.){3}\d{1,3}(?:/(?:[12]?\d|3[0-2]))?\b"), MINT);
    out.matches(rx!(r"(?i)\b[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}\b"), ORCHID);
    out.matches(rx!(r"(?i)\b(?:sha(?:1|224|256|384|512):)?[0-9a-f]{7,64}\b"), PINK);
    out.matches(rx!(r"(?i)\b0x[0-9a-f]+\b"), PURPLE);
    out.captures(rx!(r#"(["'][A-Za-z_][^"']*["'])\s*:"#), SKY);
    out.matches(rx!(r#""(?:\\.|[^"\\])*""#), GOLD);
    out.filtered(text, 0, rx!(r"(?:^|[^\w\p{L}])('(?:\\.|[^'\\])*')"), GOLD,
        |_, suffix| !suffix.starts_with(|ch: char| word(ch) || ch.is_alphabetic()));
    out.matches(rx!(r"\$\{?[A-Za-z_][A-Za-z0-9_]*\}?"), CORAL);
    out.filtered(text, 0, rx!(r"(?:^|[\s\[|])(--?[A-Za-z][\w-]*)"), ORANGE,
        |_, suffix| space_or_end(suffix) || suffix.starts_with(['=', ',', ']']));
    out.captures(rx!(r"(?:^|[\s,{])([A-Za-z_][\w.-]*)\s*="), SKY);
    out.captures(rx!(r#"(?:^|[\s=(\[{'"])((?:~|\.{1,2})?/(?:[\w\p{L}.@%+,-]+/)*[\w\p{L}.@%+,-]+/?)"#), YELLOW);
    out.filtered(text, 0, rx!(r#"(?:^|[\s=(\[{'"])((?:[\w\p{L}.@%+,-]+/)+[\w\p{L}.@%+,-]*)"#), YELLOW,
        |path, _| path.chars().any(char::is_alphabetic) && !rx!(r"^(?:HTTP/\d|(?:req|ops)/s\b)").is_match(path));
    out.filtered(text, 0, rx!(r"(?:^|\s)(~)"), YELLOW, |_, suffix| space_or_end(suffix));
    out.matches(rx!(r"\b[A-Za-z]:\\(?:[^\\\s]+\\)*[^\\\s]*\b"), YELLOW);
    out.captures(rx!(r"(?i)(?:^|[^\w\p{L}])([\w\p{L}@+-][\w\p{L}.@+-]*\.(?:bash|c|cc|conf|cpp|css|csv|go|h|hpp|html|ini|java|js|json|jsx|lock|log|md|mjs|py|rs|sh|sql|toml|ts|tsx|txt|xml|ya?ml|zsh))\b"), YELLOW);
    for found in rx!(r"(?i)\b(?:(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+(?:com|net|org|io|dev|app|ai|cn|co|me|info|cloud|local|internal|lan|localdomain)|localhost)\b").find_iter(text) {
        if !text[found.end()..].strip_prefix(['.', '-']).is_some_and(|suffix| suffix.starts_with(word)) {
            out.token(found.range(), MINT);
        }
    }
    out.matches(rx!(r"\b(?:CONNECT|DELETE|GET|HEAD|OPTIONS|PATCH|POST|PUT|TRACE)\b"), CYAN);
    out.matches(rx!(r"\bHTTP/\d(?:\.\d)?\b"), SLATE);
    for found in rx!(r"\bHTTP/\d(?:\.\d)?\s+([1-5]\d{2})\b").captures_iter(text) {
        out.group(found.get(1), [GRAY, GREEN, CYAN, ORANGE, RED][usize::from(found[1].as_bytes()[0] - b'1')]);
    }
    if let Some(found) = rx!(r"^([ MADRCU?!]{1,2})\s+\S").captures(text) {
        let status = &found[1];
        if !status.trim().is_empty() {
            let ink = if status.contains('D') { RED } else if status.contains('?') { CYAN }
                else if status.contains('A') { GREEN } else if status.contains(['R', 'C']) { VIOLET }
                else if status.contains('U') { ROSE } else { AMBER };
            out.group(found.get(1), ink);
        }
    }
    for (pattern, ink) in [
        (rx!(r"[✓✔✅]"), GREEN), (rx!(r"[✗✘❌⛔🚫]"), RED), (rx!(r"⚠"), AMBER), (rx!(r"[→➜➔⇒▶►]"), LIME),
        (rx!(r"\b(?:TODO|FIXME|XXX|HACK|BUG)\b"), AMBER), (rx!(r"\bNOTE\b"), BLUE), (rx!(r"\bSIG[A-Z]{2,8}\b"), ROSE),
        (rx!(r"(?i)\b(?:alert|crit(?:ical)?|emerg(?:ency)?|fatal|panic|segfault|traceback|aborted|corrupt(?:ed|ion)?|CrashLoopBackOff|ImagePullBackOff|ErrImagePull|OOMKilled|Evicted)\b"), ROSE),
        (rx!(r"(?i)\b(?:bad|cannot|can't|couldn't|denied|error|errors|exception|fail(?:ed|ure|ures|ing)?|false|forbidden|important|incorrect|invalid|missing|no|not|refused|rejected|timeout|timed out|unable|unhealthy|unreachable|unknown|unsupported|wrong|NotReady|BackOff|Degraded)\b"), RED),
        (rx!(r"(?i)\b(?:caution|closed|deprecated|disconnected|exited|killed|sudo|terminated|terminating|unstable|warn(?:ing)?|paused|ContainerCreating|PodInitializing|Init:\d+/\d+)\b"), AMBER),
        (rx!(r"(?i)\b(?:pending|queued|retrying|starting|waiting|restarting|updating|creating|scheduled|in progress)\b"), CORAL),
        (rx!(r"(?i)\b(?:active|available|can|completed?|connected|correct|correctly|done|enabled|healthy|known|loaded|ok|okay|online|pass(?:ed)?|ready|running|succe(?:ss|eded|ssful|ssfully)|supported|true|valid|yes)\b"), GREEN),
        (rx!(r"\bUp\b"), GREEN), (rx!(r"(?i)\bdebug\b"), VIOLET), (rx!(r"(?i)\b(?:trace|verbose)\b"), SLATE),
        (rx!(r"(?i)\b(?:info|notice|access|any|authentication|connection|disconnection|login|logout|operation|password|permissions?)\b"), BLUE),
        (rx!(r"(?i)\b(?:cancelled|canceled|disabled|inactive|dead|offline|skipped|stopped)\b"), GRAY),
    ] {
        out.matches(pattern, ink);
    }
    out.parts(rx!(r"\b(\d{4}-\d{2}-\d{2})T(\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?(?:Z|[+-]\d{2}:?\d{2})?)\b"), &[ORCHID, GREEN]);
    out.matches(rx!(r"\b\d{4}[-/]\d{1,2}[-/]\d{1,2}\b|\b\d{1,2}/\d{1,2}/\d{4}\b|\b\d{1,2}[/-]\d{1,2}[/-]\d{2}\b|(?i:\b\d{8}T\d{6}Z?\b)"), ORCHID);
    out.parts(rx!(r"\.\w{1,5}:(\d+)(?::(\d+))?\b"), &[PURPLE, PURPLE]);
    out.matches(rx!(r"\b(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec|Mon|Tue|Wed|Thu|Fri|Sat|Sun)\b"), ORCHID);
    out.matches(rx!(r"\b\d{1,2}:\d{2}(?::\d{2}(?:\.\d+)?)?(?:\s?(?:Z|GMT|[+-]\d{2}:?\d{2}|[AP]M))?\b"), GREEN);
    out.matches(rx!(r"\bv?\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?\b"), VIOLET);
    out.matches(rx!(r"(?i)\b\d+(?:\.\d+)?e[+-]?\d+\b"), PURPLE);
    out.matches(rx!(r"(?i)\b\d+(?:\.\d+)?\s?(?:B|GB|GiB|KB|KiB|MB|MiB|TB|TiB|[KMGTP]|bps|d|fps|h|kHz|MHz|GHz|min|ms|ns|ops|req/s|s|µs)\b"), AMBER);
    out.filtered(text, 0, rx!(r"(?:^|[^\w.])([-+]?\d+(?:\.\d+)?(?:%|°[CF]?))"), AMBER,
        |_, suffix| !suffix.starts_with(word));
    out.matches(rx!(r"\b(?:\d+[dhms])+(?:\d+ms)?\b"), AMBER);
    out.matches(rx!(r"(?i)\b(?:null|nil|none|undefined)\b"), PURPLE);
    out.matches(rx!(r"\b\d{1,3}(?:,\d{3})+(?:\.\d+)?\b"), PURPLE);
    out.captures(rx!(r"(?:^|[\s=(\[,])(-\d+(?:\.\d+)?)\b"), PURPLE);
    out.matches(rx!(r"\b\d+(?:\.\d+)?\b"), PURPLE);
    out.captures(rx!(r"\s--?[\w-]+=(\S+)"), SKY);
    out.captures(rx!(r"^\s*(?:-\s+)?([A-Za-z_][\w.-]*)\s*:(?:\s|$)"), SKY);
    if text.encode_utf16().count() <= MAX_PUNCTUATION_LINE {
        out.matches(rx!(r"-->|<--|&&|\|\||>>|<<|=>|->|::|==|!=|<=|>=|\+=|-=|\*\*|[|;&<>=:?*!^~]"), LIME);
        out.filtered(text, 0, rx!(r"(?:^|\s)([-+])"), LIME, |_, suffix| space_or_end(suffix));
        let mut depth: usize = 0;
        for (index, ch) in text.bytes().enumerate() {
            if matches!(ch, b'(' | b'[' | b'{') {
                out.token(index..index + 1, [LIME, ORCHID, BLUE][depth % 3]);
                depth += 1;
            } else if matches!(ch, b')' | b']' | b'}') {
                depth = depth.saturating_sub(1);
                out.token(index..index + 1, [LIME, ORCHID, BLUE][depth % 3]);
            }
        }
    }
    out.finish()
}

fn mode_runs(out: &mut Standard<'_>, token: Match<'_>, color: impl Fn(usize, char) -> Ink) {
    let mut start = token.start();
    let mut ink = color(0, token.as_str().as_bytes()[0] as char);
    for (offset, ch) in token.as_str().char_indices().skip(1) {
        let next = color(offset, ch);
        if next != ink {
            out.token(start..token.start() + offset, ink);
            start = token.start() + offset;
            ink = next;
        }
    }
    out.token(start..token.end(), ink);
}

fn ipv6() -> &'static Regex {
    rx!(r"(?i)(?:^|[^\w:])((?:(?:[0-9a-f]{1,4}:){7}[0-9a-f]{1,4}|(?:[0-9a-f]{1,4}:)*[0-9a-f]{0,4}::(?:[0-9a-f]{0,4}:)*[0-9a-f]{0,4})(?:%[A-Za-z0-9._-]+)?)")
}

fn command_line(out: &mut Standard<'_>, offset: usize, powershell: bool) {
    let input = &out.text[offset..];
    let mut chars = input.char_indices().peekable();
    let mut quote = None;
    while let Some((index, ch)) = chars.next() {
        match quote {
            None if ch == '\'' || ch == '"' => quote = Some((index, ch)),
            Some((_, mark)) if (powershell && (ch == '`' || (mark == '\'' && ch == '\''
                && chars.peek().is_some_and(|&(_, next)| next == '\''))))
                || (!powershell && mark == '"' && ch == '\\') => { chars.next(); }
            Some((start, mark)) if mark == ch => {
                out.token(offset + start..offset + index + 1, YELLOW);
                quote = None;
            }
            _ => {}
        }
    }
    if let Some((start, _)) = quote {
        out.token(offset + start..out.text.len(), YELLOW);
    }
    let capture = |out: &mut Standard<'_>, regex, color| out.filtered(input, offset, regex, color, |_, _| true);
    let matches = |out: &mut Standard<'_>, regex: &Regex, color| {
        for found in regex.find_iter(input) {
            out.token(offset + found.start()..offset + found.end(), color);
        }
    };
    out.filtered(input, offset, rx!(r"(?:^|\|)[\t ]{0,99}([\w.-]+)"), CYAN,
        |token, suffix| space_or_end(suffix) && !rx!(r"^\d+\.").is_match(token));
    matches(out, rx!(r"\$(?:\{[^}\s]+\}|[A-Za-z_]\w*(?::[A-Za-z_]\w*)*|\d+|[@#?$!*_-])"), CORAL);
    out.filtered(input, offset, rx!(r"(?:^|[^\w:])((?:(?:[01]?\d\d?|2[0-4]\d|25[0-5])\.){3}(?:[01]?\d\d?|2[0-4]\d|25[0-5]))"), MINT,
        |_, suffix| !suffix.starts_with(|ch| word(ch) || ch == ':'));
    out.filtered(input, offset, ipv6(), MINT, |_, suffix| !suffix.starts_with(word));
    out.filtered(input, offset, rx!(r"(?i)(?:^|[^\w])((?:[0-9a-f]{2}[:-]){5}[0-9a-f]{2})"), MINT,
        |_, suffix| !suffix.starts_with(word));
    if powershell {
        capture(out, rx!(r#"(?:^|[\s=(\[{'`])((?:\.\.?[\\/]|[A-Za-z]:[\\/]|\\\\)[^\s<>|"'`,;]+)"#), YELLOW);
    } else {
        capture(out, rx!(r"(?:^|[\s=(\[{'`])((?:~|\.{1,2})?/(?:[\w\p{L}.@%+,-]+/)*[\w\p{L}.@%+,-]+/?)"), YELLOW);
        capture(out, rx!(r"(?:^|[\s=(\[{'`])((?:[\w\p{L}.@%+,-]+/)+[\w\p{L}.@%+,-]+)"), YELLOW);
    }
    capture(out, rx!(r"(?i)(?:^|\s)(0x[0-9a-f]+|(?:[0-9a-f]{4}){1,2})\b"), PURPLE);
    out.filtered(input, offset, rx!(r"(?i)(?:^|[^\w.])(\d+(?:\.\d+)*(?:e[+-]?\d+)?%?)"), PURPLE,
        |_, suffix| !suffix.starts_with(|ch| word(ch) || ch == '.'));
    if powershell {
        matches(out, rx!(r"(?i)-(?:and|or|not|eq|ne|gt|ge|lt|le|match|notmatch|like|notlike|contains|notcontains|in|notin|is|isnot|as|replace|split|join)\b"), LIME);
        matches(out, rx!(r"(?:--?|/)[A-Za-z][\w-]*"), ORANGE);
    } else {
        matches(out, rx!(r"--?[A-Za-z][\w-]*"), ORANGE);
    }
    matches(out, rx!(r"-->|<--|&&|\|\||>>|<<|=>|->|::|==|!=|<=|>=|\+=|-=|\*\*|[-=;|?*$<>&+:#.%,~!/()\[\]{}]"), LIME);
}

mod serialx {
    use super::{Ink, Line, Span, Style, MAX_RANGES};
    use regex::Regex;
    use std::sync::LazyLock;

    const fn underlined(brush: Ink) -> Style {
        Style { underline: true, ..Style::plain(brush) }
    }

    const fn pill(brush: Ink, ground: Ink) -> Style {
        Style { background: Some(ground), ..Style::plain(brush) }
    }
    const RED: Ink = Ink(0xff6b6b, 0xc62828);
    const CORAL: Ink = Ink(0xff8a80, 0xd84a3a);
    const ORANGE: Ink = Ink(0xff9f5a, 0xc65a10);
    const PEACH: Ink = Ink(0xffb08a, 0xc66a2b);
    const AMBER: Ink = Ink(0xffb454, 0xb45f06);
    const SAFFRON: Ink = Ink(0xffd166, 0xa37b00);
    const GOLD: Ink = Ink(0xf0c674, 0xa8730f);
    const SAND: Ink = Ink(0xe0b070, 0x9c6f1d);
    const LIME: Ink = Ink(0xb8e05a, 0x6a8f0e);
    const CHARTREUSE: Ink = Ink(0xc3e88d, 0x5c8a12);
    const GREEN: Ink = Ink(0x5be49b, 0x1f8a4c);
    const MINT: Ink = Ink(0x8ee6b0, 0x2e9e6a);
    const TEAL: Ink = Ink(0x4fd1c5, 0x0f8a8a);
    const AQUA: Ink = Ink(0x6fdccf, 0x0f8f83);
    const CYAN: Ink = Ink(0x5fd1d8, 0x1a8a96);
    const SKY: Ink = Ink(0x7dc4ff, 0x1a6fc0);
    const BLUE: Ink = Ink(0x7aa2f7, 0x2f6fd6);
    const STEEL: Ink = Ink(0x82aaff, 0x3b6fd1);
    const PERIWINKLE: Ink = Ink(0x9aa5ff, 0x4b5ccf);
    const INDIGO: Ink = Ink(0x8b87ff, 0x5b57d8);
    const VIOLET: Ink = Ink(0xb48cff, 0x6f42c1);
    const LILAC: Ink = Ink(0xc8a2ff, 0x7e57c2);
    const ORCHID: Ink = Ink(0xd18aff, 0x8e24aa);
    const MAGENTA: Ink = Ink(0xe08ae8, 0xa03cb8);
    const PINK: Ink = Ink(0xff8ad0, 0xc2409c);
    const ROSE: Ink = Ink(0xff8fa3, 0xc2185b);
    const GREY: Ink = Ink(0x6b7385, 0x8a8f9c);
    const DIM: Ink = Ink(0x5d6475, 0xa0a4ad);
    const SILVER: Ink = Ink(0x9aa3b5, 0x6b7280);
    const WHITE: Ink = Ink(0xc8cdd8, 0x3b3b42);
    const PAGE: Ink = Ink(0x0b0d11, 0xffffff);


    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Role {
        Error,
        Warning,
        Info,
        Debug,
        Trace,
        Success,
        True,
        Null,
        Date,
        Time,
        Zone,
        TimeSeparator,
        Uptime,
        Number,
        Percent,
        Duration,
        DurationUnit,
        Size,
        SizeUnit,
        Measure,
        MeasureUnit,
        Version,
        HexPrefix,
        HexDigit,
        HexLetter,
        HexByte,
        IpDigit,
        IpLetter,
        IpSeparator,
        MacDigit,
        MacLetter,
        MacSeparator,
        UuidDigit,
        UuidLetter,
        UuidSeparator,
        UrlScheme,
        UrlHost,
        UrlPath,
        QueryKey,
        QueryValue,
        UrlSymbol,
        EmailName,
        EmailSymbol,
        EmailDomain,
        PathSegment,
        PathSeparator,
        SourceFile,
        LineNumber,
        ProcessName,
        ProcessId,
        ProcessBracket,
        Tag,
        TagBracket,
        Key,
        KeySeparator,
        JsonKey,
        Punctuation,
        Quote,
        Command,
        Peripheral,
        Checksum,
        Constant,
        HttpGet,
        HttpPost,
        HttpPut,
        HttpDelete,
        HttpOther,
        Directory,
        Symlink,
        Executable,
        FileName,
        Special,
        PermRead,
        PermWrite,
        PermExec,
        User,
        Group,
        Host,
        Prompt,
        Flag,
    }

    use Role::*;

    impl Role {
        fn style(self) -> Style {
            match self {
                Error => Style::plain(RED),
                Warning => Style::plain(AMBER),
                Info => Style::plain(SKY),
                Debug => Style::plain(VIOLET),
                Trace => Style::plain(GREY),
                Success => Style::plain(GREEN),
                True => Style::plain(MINT),
                Null => Style::plain(ROSE),
                Date => Style::plain(ORCHID),
                Time => Style::plain(BLUE),
                Zone => Style::plain(CORAL),
                TimeSeparator => Style::plain(DIM),
                Uptime => Style::plain(PERIWINKLE),
                Number => Style::plain(CYAN),
                Percent => Style::plain(SAFFRON),
                Duration => Style::plain(BLUE),
                DurationUnit => Style::plain(MAGENTA),
                Size => Style::plain(AQUA),
                SizeUnit => Style::plain(PEACH),
                Measure => Style::plain(CHARTREUSE),
                MeasureUnit => Style::plain(SAND),
                Version => Style::plain(LIME),
                HexPrefix => Style::plain(CORAL),
                HexDigit => Style::plain(STEEL),
                HexLetter => Style::plain(LILAC),
                HexByte => Style::plain(TEAL),
                IpDigit => Style::plain(STEEL),
                IpLetter => Style::plain(ORCHID),
                IpSeparator => Style::plain(CORAL),
                MacDigit => Style::plain(AQUA),
                MacLetter => Style::plain(LILAC),
                MacSeparator => Style::plain(DIM),
                UuidDigit => Style::plain(PERIWINKLE),
                UuidLetter => Style::plain(MAGENTA),
                UuidSeparator => Style::plain(DIM),
                UrlScheme => Style::plain(TEAL),
                UrlHost => underlined(STEEL),
                UrlPath => Style::plain(PERIWINKLE),
                QueryKey => Style::plain(ORCHID),
                QueryValue => Style::plain(CYAN),
                UrlSymbol => Style::plain(SILVER),
                EmailName => underlined(GREEN),
                EmailSymbol => Style::plain(CORAL),
                EmailDomain => underlined(GREEN),
                PathSegment => Style::plain(GREEN),
                PathSeparator => Style::plain(GOLD),
                SourceFile => Style::plain(GOLD),
                LineNumber => Style::plain(CYAN),
                ProcessName => Style::plain(PEACH),
                ProcessId => Style::plain(CYAN),
                ProcessBracket => Style::plain(CORAL),
                Tag => Style::plain(TEAL),
                TagBracket => Style::plain(DIM),
                Key => Style::plain(SILVER),
                KeySeparator => Style::plain(WHITE),
                JsonKey => Style::plain(STEEL),
                Punctuation => Style::plain(DIM),
                Quote => Style::plain(SAND),
                Command => Style::plain(ORANGE),
                Peripheral => Style::plain(PINK),
                Checksum => Style::plain(INDIGO),
                Constant => Style::plain(GOLD),
                HttpGet => pill(PAGE, GREEN),
                HttpPost => pill(PAGE, AMBER),
                HttpPut => pill(PAGE, VIOLET),
                HttpDelete => pill(PAGE, RED),
                HttpOther => pill(PAGE, BLUE),
                Directory => Style::plain(BLUE),
                Symlink => Style::plain(TEAL),
                Executable => Style::plain(GREEN),
                FileName => Style::plain(WHITE),
                Special => Style::plain(MAGENTA),
                PermRead => Style::plain(SAFFRON),
                PermWrite => Style::plain(CORAL),
                PermExec => Style::plain(GREEN),
                User => Style::plain(GOLD),
                Group => Style::plain(SAND),
                Host => Style::plain(STEEL),
                Prompt => Style::plain(ORANGE),
                Flag => Style::plain(PINK),
            }
        }
    }

    #[derive(Clone, Copy)]
    enum Fill {
        Solid(Role),
        Split(Role, Role, Role),
        Delimited(Role, Role, &'static str),
        Query,
        Level,
        Permissions,
    }

    use Fill::{Delimited, Level, Permissions, Query, Solid, Split};

    const TIME_FILL: Fill = Delimited(Time, TimeSeparator, ":.,");
    const IP_FILL: Fill = Split(IpDigit, IpLetter, IpSeparator);

    const fn date_fill(delimiters: &'static str) -> Fill {
        Delimited(Date, TimeSeparator, delimiters)
    }

    const fn path_fill(delimiters: &'static str) -> Fill {
        Delimited(PathSegment, PathSeparator, delimiters)
    }

    struct Rule {
        regex: Regex,
        fills: Vec<(&'static str, Fill)>,
    }

    fn parts(source: &str, fills: &[(&'static str, Fill)], flags: &str) -> Rule {
        let compiled = if flags == "i" { format!("(?i){source}") } else { source.to_owned() };
        Rule { regex: Regex::new(&compiled).expect(source), fills: fills.to_vec() }
    }

    fn whole(source: &str, fill: Fill, flags: &str) -> Rule {
        parts(source, &[("", fill)], flags)
    }
    const LS_COLUMNS: &str = concat!(
        r#"\s+(?<links>\d+)\s+(?<user>[\w.$-]+)\s+(?<group>[\w.$-]+)\s+"#,
        r#"(?<size>\d+,\s+\d+|\d[\d,.]*[KMGTPE]?i?B?)\s+"#,
        r#"(?<date>[^\s\d]{1,9}\.? {1,2}\d{1,2}|\d{1,2}月 {1,2}\d{1,2}日?|\d{4}-\d{2}-\d{2})\s+"#,
        r#"(?:(?<time>\d{1,2}:\d{2}(?::\d{2})?(?:\.\d+)?)|(?<year>\d{4}))(?: (?<zone>[+-]\d{4}))?\s+"#,
    );
    const LS_FILLS: &[(&str, Fill)] = &[
        ("perm", Permissions),
        ("links", Solid(Number)),
        ("user", Solid(User)),
        ("group", Solid(Group)),
        ("size", Solid(Size)),
        ("date", Solid(Date)),
        ("time", TIME_FILL),
        ("year", Solid(Date)),
        ("zone", Solid(Zone)),
    ];
    const PROMPT_FILLS: &[(&str, Fill)] = &[
        ("user", Solid(User)),
        ("at", Solid(EmailSymbol)),
        ("host", Solid(Host)),
        ("colon", Solid(Punctuation)),
        ("path", path_fill("/")),
        ("sigil", Solid(Prompt)),
    ];

    fn listing(mode: &str, name: &str, fills: &[(&'static str, Fill)]) -> Rule {
        let source = format!("^(?<perm>{mode}[.+@]?){LS_COLUMNS}{name}$");
        let mut rule = parts(&source, LS_FILLS, "");
        rule.fills.extend_from_slice(fills);
        rule
    }

    // Rules are evaluated in priority order. Fills claim individual characters.
    static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| vec![
        listing("l[-rwxsStT]{9}", "(?<name>.+?) (?<arrow>->) (?<target>.+)", &[
            ("name", Solid(Symlink)),
            ("arrow", Solid(Punctuation)),
            ("target", path_fill("/")),
        ]),
        listing("d[-rwxsStT]{9}", "(?<name>.+)", &[
            ("name", Solid(Directory)),
        ]),
        listing("-[-rw]{2}[xs][-rwxsStT]{6}", "(?<name>.+)", &[
            ("name", Solid(Executable)),
        ]),
        listing("[-dlbcps][-rwxsStT]{9}", "(?<name>.+)", &[
            ("name", Solid(FileName)),
        ]),
        parts(r#"(?:^|\s)(?<perm>[-dlbcps][-rwxsStT]{9}[.+@]?)(?:\s|$)"#, &[
            ("perm", Permissions),
        ], ""),
        parts(r#"^(?<user>[\w.-]+)(?<at>@)(?<host>[\w.-]+)(?<colon>:)(?<path>[~/][^\s$#]*)?\s?(?<sigil>[$#])(?:\s|$)"#, PROMPT_FILLS, ""),
        parts(r#"^\[(?<user>[\w.-]+)(?<at>@)(?<host>[\w.-]+) (?<path>[^\]]+)\](?<sigil>[$#])(?:\s|$)"#, PROMPT_FILLS, ""),
        parts(r#"\b(?<scheme>[a-zA-Z][a-zA-Z0-9+.-]*)(?<colon>://)(?<host>[^\s/?#"'<>()\[\]]+)(?<path>/[^\s?#"'<>()\[\]]*)?(?:(?<question>\?)(?<query>[^\s#"'<>()\[\]]*))?"#, &[
            ("scheme", Solid(UrlScheme)),
            ("colon", Solid(UrlSymbol)),
            ("host", Delimited(UrlHost, UrlSymbol, ":")),
            ("path", Delimited(UrlPath, UrlSymbol, "/")),
            ("question", Solid(UrlSymbol)),
            ("query", Query),
        ], ""),
        parts(r#"\b(?<name>[\w.+-]+)(?<at>@)(?<domain>[\w-]+(?:\.[\w-]+)+)\b"#, &[
            ("name", Solid(EmailName)),
            ("at", Solid(EmailSymbol)),
            ("domain", Delimited(EmailDomain, EmailSymbol, ".")),
        ], ""),
        parts(r#"\b(?<file>[\w-]+\.(?:c|h|cc|cpp|cxx|hpp|hh|rs|py|js|ts|go|java|kt|swift|m|mm|lua|sh|ino|s|S|asm|ld|v|sv))(?<colon>:)(?<line>\d+)\b"#, &[
            ("file", Solid(SourceFile)),
            ("colon", Solid(Punctuation)),
            ("line", Solid(LineNumber)),
        ], ""),
        whole(r#"\b[A-Za-z]:\\(?:[^\\\s"'<>|*?]+\\)*[^\\\s"'<>|*?]*"#, path_fill(r#":\"#), ""),
        parts(r#"(?:^|[\s"'`(\[<=,;:])(?<path>(?:~|\.{1,2})?(?:/[\w.@+~%-]+)+/?)"#, &[
            ("path", path_fill("/")),
        ], ""),
        whole(r#"\bAT(?:[+#$&%][A-Za-z0-9_]*|[A-Z][A-Z0-9]{0,4})?\b"#, Solid(Command), ""),
        whole(r#"^\+[A-Z][A-Z0-9_]*:?"#, Solid(Command), ""),
        whole(r#"\b(?:GPIO|IO|PIN|EXTI|P[A-K]|D|A)\d{1,2}\b|\b(?:UART|USART|LPUART|SPI|QSPI|I2C|I2S|TIM|TIMER|ADC|DAC|DMA|CAN|FDCAN|USB|OTG|PWM|RTC|WDT|IWDG|WWDG|SDIO|SDMMC|FMC|ETH|MAC|PHY|CORE|CPU|IRQ|NVIC|FLASH|SRAM|PSRAM|EEPROM|NVS|SPIFFS|LittleFS|FATFS)\d{0,2}\b"#, Solid(Peripheral), ""),
        whole(r#"\b(?:CRC|CRC8|CRC16|CRC32|crc|crc8|crc16|crc32|[Cc]hecksum|CHECKSUM|chksum|cksum|LRC|FCS|MD5|md5|SHA1|SHA256|SHA-256|sha256|[Hh]ash|HASH|XOR)\b"#, Solid(Checksum), ""),
        whole(r#"\bGET\b"#, Solid(HttpGet), ""),
        whole(r#"\bPOST\b"#, Solid(HttpPost), ""),
        whole(r#"\b(?:PUT|PATCH)\b"#, Solid(HttpPut), ""),
        whole(r#"\bDELETE\b"#, Solid(HttpDelete), ""),
        whole(r#"\b(?:HEAD|OPTIONS|CONNECT)\b"#, Solid(HttpOther), ""),
        parts(r#"(?:^|\s)(?<flag>--?[A-Za-z][\w-]*)"#, &[
            ("flag", Solid(Flag)),
        ], ""),
        parts(r#"\b(?<key>[A-Za-z_][\w.-]*)(?<eq>=)"#, &[
            ("key", Solid(Key)),
            ("eq", Solid(KeySeparator)),
        ], ""),
        parts(r#"(?<open>")(?<key>[^"]+)(?<close>")\\s*(?<colon>:)"#, &[
            ("open", Solid(Punctuation)),
            ("key", Solid(JsonKey)),
            ("close", Solid(Punctuation)),
            ("colon", Solid(Punctuation)),
        ], ""),
        whole(r#"\b[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+\b"#, Solid(Constant), ""),
        parts(r#"^(?<level>[EWIDV]) \((?<uptime>\d+)\)(?: (?<tag>[\w.:/-]+):)?"#, &[
            ("level", Level),
            ("uptime", Solid(Uptime)),
            ("tag", Solid(Tag)),
        ], ""),
        parts(r#"^(?:(?<open>\[)(?<uptime>\d{2}:\d{2}:\d{2}\.\d{3}(?:,\d{3})?)(?<close>\]) )?(?<lt><)(?<level>err|wrn|inf|dbg)(?<gt>>)(?: (?<tag>[\w.:/-]+):)?"#, &[
            ("open", Solid(TagBracket)),
            ("close", Solid(TagBracket)),
            ("lt", Solid(TagBracket)),
            ("gt", Solid(TagBracket)),
            ("uptime", Delimited(Uptime, TimeSeparator, ":.,")),
            ("level", Level),
            ("tag", Solid(Tag)),
        ], ""),
        parts(r#"\b(?<level>error|err|fatal|critical|crit|panic|fail|failed|failure|assert|exception|traceback|emerg|alert|warning|warn|info|notice|debug|dbg|verbose|trace)\b"#, &[
            ("level", Level),
        ], "i"),
        whole(r#"\b(?:Guru Meditation Error|Backtrace|Segmentation fault|[Ss]tack overflow|Assertion failed|assert failed|[Cc]ore dump|Hard[Ff]ault|BusFault|UsageFault|MemManage|Rebooting|No such file or directory|Permission denied|command not found|Connection refused|Operation not permitted|Input/output error|Device or resource busy|not found)\b|abort\(\)"#, Solid(Error), ""),
        whole(r#"\b(?:[Ww]atchdog|WDT|[Bb]rownout|[Rr]etry(?:ing)?|[Tt]imeout|[Tt]imed out|[Dd]isconnected|[Ll]ost|[Dd]eprecated)\b"#, Solid(Warning), ""),
        whole(r#"\b(?:OK|SUCCESS|SUCCEEDED|PASS|PASSED|DONE|READY|CONNECTED|ONLINE|Success|Succeeded|Passed|Done|Ready|Connected|Online|success|succeeded|connected|ready|done)\b"#, Solid(Success), ""),
        whole(r#"\b(?:true|TRUE|True|yes|YES|Yes|enabled|ENABLED|Enabled)\b"#, Solid(True), ""),
        whole(r#"\b(?:false|FALSE|False|null|NULL|Null|nil|NIL|None|none|NONE|NaN|undefined|nullptr|disabled|DISABLED|Disabled)\b"#, Solid(Null), ""),
        whole(r#"\b(?:[0-9A-Fa-f]{2}[:-]){5}[0-9A-Fa-f]{2}\b"#, Split(MacDigit, MacLetter, MacSeparator), ""),
        whole(r#"\b(?:[0-9a-f]{1,4}:){7}[0-9a-f]{1,4}\b|\b(?:[0-9a-f]{1,4}:){1,6}:[0-9a-f]{1,4}(?::[0-9a-f]{1,4}){0,5}\b|::[0-9a-f]{1,4}(?::[0-9a-f]{1,4}){0,6}\b"#, IP_FILL, "i"),
        whole(r#"\b(?:\d{1,3}\.){3}\d{1,3}(?::\d{1,5})?\b"#, IP_FILL, ""),
        whole(r#"\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b"#, Split(UuidDigit, UuidLetter, UuidSeparator), "i"),
        parts(r#"\b0[xX](?<digits>[0-9a-fA-F]+)\b"#, &[
            ("digits", Split(HexDigit, HexLetter, HexLetter)),
            ("", Solid(HexPrefix)),
        ], ""),
        parts(r#"\b(?<date>\d{4}[-/]\d{2}[-/]\d{2})(?:(?<t>[T ])(?<time>\d{2}:\d{2}(?::\d{2})?(?:[.,]\d{1,9})?)(?<zone>Z|[+-]\d{2}:?\d{2})?)?\b"#, &[
            ("date", date_fill("-/")),
            ("t", Solid(TimeSeparator)),
            ("time", TIME_FILL),
            ("zone", Solid(Zone)),
        ], ""),
        parts(r#"\b(?<date>\d{1,2}[/.-]\d{1,2}[/.-]\d{4})\b"#, &[
            ("date", date_fill("/.-")),
        ], ""),
        whole(r#"\b(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z]* {1,2}\d{1,2}(?:,? \d{4})?\b"#, Solid(Date), ""),
        parts(r#"^(?<open>\[)(?<uptime>\s*\d+\.\d{3,6})(?<close>\])"#, &[
            ("open", Solid(TagBracket)),
            ("uptime", Solid(Uptime)),
            ("close", Solid(TagBracket)),
        ], ""),
        parts(r#"\b(?<time>\d{1,2}:\d{2}(?::\d{2})?(?:[.,]\d{1,9})?)(?<zone>Z|[+-]\d{2}:?\d{2}| ?(?:UTC|GMT))?\b"#, &[
            ("time", TIME_FILL),
            ("zone", Solid(Zone)),
        ], ""),
        whole(r#"\b(?:[0-9A-Fa-f]{2} ){2,}[0-9A-Fa-f]{2}\b|\b(?:[0-9A-Fa-f]{2}[:-]){2,}[0-9A-Fa-f]{2}\b"#, Split(HexByte, HexLetter, Punctuation), ""),
        parts(r#"\b(?<name>[A-Za-z_][\w.-]*)(?<open>\[)(?<pid>\d+)(?<close>\])"#, &[
            ("name", Solid(ProcessName)),
            ("open", Solid(ProcessBracket)),
            ("pid", Solid(ProcessId)),
            ("close", Solid(ProcessBracket)),
        ], ""),
        parts(r#"(?<open>\[)(?<tag>[A-Za-z_][\w:./ -]{0,31}?)(?<close>\])"#, &[
            ("open", Solid(TagBracket)),
            ("tag", Solid(Tag)),
            ("close", Solid(TagBracket)),
        ], ""),
        parts(r#"^(?<tag>[A-Za-z_][\w./-]{0,31}):(?:\s|$)"#, &[
            ("tag", Solid(Tag)),
        ], ""),
        parts(r#"\b(?<value>\d+(?:\.\d+)?)(?<unit>ns|us|µs|μs|ms|s|sec|secs|m|min|mins|h|hr|hrs|d|days?)\b"#, &[
            ("value", Solid(Duration)),
            ("unit", Solid(DurationUnit)),
        ], ""),
        parts(r#"\b(?<value>\d+(?:\.\d+)?) ?(?<unit>B|KB|kB|KiB|MB|MiB|GB|GiB|TB|TiB|[Bb]ytes?|kb|mb|gb|Kb|Mb)\b"#, &[
            ("value", Solid(Size)),
            ("unit", Solid(SizeUnit)),
        ], ""),
        parts(r#"(?<value>-?\b\d+(?:\.\d+)?) ?(?<unit>Hz|kHz|KHz|MHz|GHz|mV|uV|V|uA|mA|A|mW|W|kW|dBm|dB|°C|℃|°F|C|F|K|bps|kbps|Mbps|Gbps|baud|Ω|ohm|kΩ|mAh|Wh|mWh|lux|hPa|kPa|Pa|bar|rpm|RPM|%RH|RH|ppm|ppb|deg|rad|mm|cm|km|kg|mg)\b"#, &[
            ("value", Solid(Measure)),
            ("unit", Solid(MeasureUnit)),
        ], ""),
        whole(r#"-?\b\d+(?:\.\d+)?%"#, Solid(Percent), ""),
        whole(r#"\b[vV]?\d+\.\d+\.\d+(?:\.\d+)?(?:[-+][\w.]+)?\b"#, Solid(Version), ""),
        whole(r#"-?\b\d+(?:\.\d+)?\b"#, Solid(Number), ""),
        whole(r#"[{}\[\]]"#, Solid(Punctuation), ""),
        whole(r#""[^"]*""#, Solid(Quote), ""),
        whole("`[^`]+`", Solid(Quote), ""),
    ]);

    fn level(word: &str) -> Role {
        match word.to_ascii_lowercase().as_str() {
            "e" | "err" | "error" | "fatal" | "critical" | "crit" | "panic" | "fail"
            | "failed" | "failure" | "assert" | "exception" | "traceback" | "emerg" | "alert" => Error,
            "w" | "wrn" | "warn" | "warning" => Warning,
            "i" | "inf" | "info" | "notice" => Info,
            "d" | "dbg" | "debug" => Debug,
            "v" | "trace" | "verbose" => Trace,
            _ => Success,
        }
    }

    fn apply(fill: Fill, segment: &str, owner: &mut [Option<Role>]) {
        if let Solid(role) = fill {
            for slot in owner.iter_mut().filter(|slot| slot.is_none()) {
                *slot = Some(role);
            }
            return;
        }
        if let Level = fill {
            apply(Solid(level(segment)), segment, owner);
            return;
        }
        let mut in_value = false;
        for (index, ch) in segment.char_indices() {
            let role = match fill {
                Split(digit, letter, other) => {
                    if ch.is_ascii_digit() { digit } else if ch.is_ascii_alphabetic() { letter } else { other }
                }
                Delimited(text, punctuation, delimiters) => {
                    if delimiters.contains(ch) { punctuation } else { text }
                }
                Query => match ch {
                    '&' => { in_value = false; UrlSymbol }
                    '=' if !in_value => { in_value = true; UrlSymbol }
                    _ if in_value => QueryValue,
                    _ => QueryKey,
                },
                Permissions => match (index, ch) {
                    (0, 'd') => Directory,
                    (0, 'l') => Symlink,
                    (0, '-') | (10, _) => Punctuation,
                    (0, _) => Special,
                    (_, 'r') => PermRead,
                    (_, 'w') => PermWrite,
                    (_, 'x' | 's' | 'S' | 't' | 'T') => PermExec,
                    _ => Punctuation,
                },
                Solid(_) | Level => unreachable!(),
            };
            let bytes = &mut owner[index..index + ch.len_utf8()];
            if bytes[0].is_none() {
                bytes.fill(Some(role));
            }
        }
    }

    pub(super) fn line(text: &str) -> Line {
        let mut owner = vec![None; text.len()];
        for rule in RULES.iter() {
            if let [("", fill)] = rule.fills.as_slice() {
                for found in rule.regex.find_iter(text) {
                    apply(*fill, found.as_str(), &mut owner[found.range()]);
                }
                continue;
            }
            for found in rule.regex.captures_iter(text) {
                for &(name, fill) in &rule.fills {
                    let matched = if name.is_empty() { found.get(0) } else { found.name(name) };
                    if let Some(matched) = matched {
                        apply(fill, matched.as_str(), &mut owner[matched.range()]);
                    }
                }
            }
        }
        let mut start = 0;
        let mut spans = Vec::new();
        for run in owner.chunk_by(|a, b| a == b) {
            let end = start + run.len();
            if let Some(role) = run[0] {
                spans.push(Span { bytes: start..end, style: role.style() });
                if spans.len() == MAX_RANGES { break; }
            }
            start = end;
        }
        Line { spans, band: None }
    }
}

/// Terminal syntax is a paint-only pass over the meshes submitted by egui_xterm.
/// The widget still owns input, glyph shaping, the grid, and the order of its layers.
#[derive(Default)]
pub(crate) struct SemanticColors {
    text: String,
    view: Option<ViewKey>,
    rows: Vec<RowPaint>,
    matches: HashMap<u64, CachedLine>,
    backgrounds: MeshCache,
    glyphs: MeshCache,
    glyph_state: Option<GlyphState>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ViewKey {
    theme: Theme,
    damage: u64,
    top: u64,
    cursor: u64,
    rows: u16,
    columns: u16,
    alternate: bool,
    default_background: Color32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct GlyphState {
    block_cursor: Option<(usize, usize)>,
    blink_hidden: bool,
    foreground: Color32,
    palette_epoch: u64,
    selection: Option<(egui_xterm::SelectionMode, (u64, usize), (u64, usize))>,
}

struct CachedLine {
    generation: u64,
    rows: usize,
    active: bool,
    output: Line,
    columns: Vec<MappedCell>,
}

#[derive(Default)]
struct RowPaint {
    band: Option<Color32>,
    tokens: Vec<PaintToken>,
}

#[derive(Clone, Copy)]
struct MappedCell {
    byte: usize,
    row: usize,
    col: usize,
    width: usize,
}

struct PaintToken {
    cols: Range<usize>,
    ink: Color32,
    background: Option<Color32>,
    underline: bool,
}

#[derive(Default)]
struct MeshCache {
    original: Weak<Mesh>,
    styled: Option<Arc<Mesh>>,
}

impl MeshCache {
    fn apply(&mut self, mesh: &mut Arc<Mesh>, paint: impl FnOnce(&Mesh) -> Option<Mesh>) {
        if self.original.as_ptr() != Arc::as_ptr(mesh) {
            self.original = Arc::downgrade(mesh);
            self.styled = paint(mesh).map(Arc::new);
        }
        if let Some(styled) = &self.styled {
            *mesh = Arc::clone(styled);
        }
    }
}

#[derive(Clone, Copy)]
struct ClipGrid {
    rect: Rect,
    cell: egui::Vec2,
    pixels_per_point: f32,
}

impl ClipGrid {
    fn columns(self, row: usize, cols: Range<usize>) -> Rect {
        let snap = |x: f32| (x * self.pixels_per_point).round() / self.pixels_per_point;
        Rect::from_min_max(
            egui::pos2(snap(self.rect.left() + cols.start as f32 * self.cell.x),
                snap(self.rect.top() + row as f32 * self.cell.y)),
            egui::pos2(snap(self.rect.left() + cols.end as f32 * self.cell.x),
                snap(self.rect.top() + (row + 1) as f32 * self.cell.y)),
        )
    }

    fn at(self, position: egui::Pos2) -> Option<(usize, usize)> {
        let local = position - self.rect.min;
        (local.x >= 0.0 && local.y >= 0.0).then(|| (
            (local.y / self.cell.y) as usize, (local.x / self.cell.x) as usize,
        ))
    }
}

impl SemanticColors {
    pub(crate) fn show<I: TerminalInput>(
        &mut self,
        ui: &mut egui::Ui,
        runtime: &mut TerminalRuntime<I>,
        config: &mut TerminalConfig,
        theme: Theme,
    ) -> TerminalResponse {
        let layer = ui.painter().layer_id();
        let start = ui.ctx().graphics(|layers| layers.get(layer).map_or(0, |list| list.next_idx().0));
        let response = runtime.show_with_config(ui, config);
        let terminal = runtime.terminal();
        let snapshot = terminal.active_snapshot();
        if snapshot.modes.reverse_video {
            return response;
        }
        let scheme = &config.theme.scheme;
        let [r, g, b] = if snapshot.palette_overrides.background {
            snapshot.palette.background
        } else {
            scheme.background
        };
        let background = Color32::from_rgb(r, g, b);
        let [r, g, b] = if snapshot.palette_overrides.foreground {
            snapshot.palette.foreground
        } else {
            scheme.foreground
        };
        let foreground = Color32::from_rgb(r, g, b);
        let key = ViewKey {
            theme,
            damage: snapshot.damage_epoch,
            top: snapshot.top_abs_line.0,
            cursor: snapshot.top_abs_line.0 + snapshot.display_offset as u64
                + u64::from(snapshot.cursor.row),
            rows: snapshot.rows,
            columns: snapshot.cols,
            alternate: snapshot.is_alt_screen,
            default_background: background,
        };
        if self.view != Some(key) {
            if snapshot.is_synchronized_output {
                // The renderer displays its latched snapshot while the live grid keeps changing.
                return response;
            }
            self.update(terminal, key);
            self.view = Some(key);
            self.backgrounds = MeshCache::default();
            self.glyphs = MeshCache::default();
        }
        if self.rows.iter().all(|row| row.band.is_none() && row.tokens.is_empty()) {
            return response;
        }

        let geometry = ClipGrid {
            rect: response.response.rect,
            cell: response.cell_size,
            pixels_per_point: ui.ctx().pixels_per_point(),
        };
        let selected_foreground = scheme.selection_fg.is_some();
        let selection = snapshot.selection.filter(|_| selected_foreground).map(|selection| {
            let (start, end) = selection.ordered_endpoints();
            (selection.mode, (start.line.0, start.col), (end.line.0, end.col))
        });
        let blink_hidden = config.enable_blink && ui.input(|input| {
            input.time.is_finite() && ((input.time * 2.0).floor() as i64).rem_euclid(2) != 0
        });
        let [r, g, b] = if snapshot.palette_overrides.cursor { snapshot.palette.cursor } else { scheme.cursor };
        let cursor_background = Color32::from_rgb(r, g, b);
        let cursor = snapshot.cursor.visible.then_some((usize::from(snapshot.cursor.row), usize::from(snapshot.cursor.col)));
        ui.ctx().graphics_mut(|layers| {
            let Some(list) = layers.get_mut(layer) else { return; };
            let mut entries = list.all_entries().enumerate().skip(start);
            // Only use the widget's background and atlas-backed glyph mesh. The renderer
            // inserts its block cursor and inline images between those two layers.
            let Some((back, background)) = entries.find(|(_, entry)| matches!(
                &entry.shape, Shape::Mesh(mesh) if base_quad(mesh, geometry)
            )) else { return; };
            let clip = background.clip_rect;
            let mut block_cursor = None;
            let mut glyphs = None;
            for (index, entry) in entries.take_while(|(_, entry)| entry.clip_rect == clip) {
                match &entry.shape {
                    Shape::Rect(rect) if rect.fill == cursor_background => {
                        if let Some((row, col)) = cursor {
                            if rect.rect == geometry.columns(row, col..col + 1) {
                                block_cursor = cursor;
                            }
                        }
                    }
                    Shape::Mesh(mesh) if (mesh.texture_id == TextureId::default()
                        || mesh.texture_id == TextureId::LCD_FONT_ATLAS)
                        && mesh.vertices.first().is_some_and(|v| v.uv != WHITE_UV) => {
                        glyphs = Some(index);
                        break;
                    }
                    Shape::Rect(_) | Shape::Mesh(_) => {}
                    _ => break,
                }
            }
            // The native renderer can reuse its glyph mesh when an overlay color
            // equals the default foreground. Our mask still needs to change.
            let glyph_state = GlyphState { block_cursor, blink_hidden, foreground,
                palette_epoch: snapshot.palette_epoch, selection };
            if self.glyph_state != Some(glyph_state) {
                self.glyph_state = Some(glyph_state);
                self.glyphs = MeshCache::default();
            }
            let rows = &self.rows;
            list.mutate_shape(egui::layers::ShapeIdx(back), |entry| {
                if let Shape::Mesh(mesh) = &mut entry.shape {
                    self.backgrounds.apply(mesh, |mesh| paint_backgrounds(mesh, rows, geometry, usize::from(key.columns)));
                }
            });
            if let Some(index) = glyphs {
                list.mutate_shape(egui::layers::ShapeIdx(index), |entry| {
                    if let Shape::Mesh(mesh) = &mut entry.shape {
                        self.glyphs.apply(mesh, |mesh| paint_glyphs(mesh, rows, geometry, block_cursor, |row, col| {
                            let row_ref = snapshot.visible_rows.get(row)?;
                            let cell = row_ref.cells().get(col)?;
                            if selected_foreground && snapshot.is_cell_selected(row, col) {
                                return None;
                            }
                            let flags = cell.flags;
                            if flags.intersects(BLINK_FLAGS) && (blink_hidden || snapshot.special_colors[2].is_some())
                                || flags.contains(CellFlags::BOLD) && snapshot.special_colors[0].is_some()
                                || flags.contains(CellFlags::ITALIC) && snapshot.special_colors[4].is_some()
                            {
                                return None;
                            }
                            let dimmed = flags.contains(CellFlags::DIM);
                            Some((if dimmed { dim(foreground) } else { foreground }, dimmed))
                        }));
                    }
                });
            }
        });
        response
    }

    fn update(&mut self, terminal: &Terminal, key: ViewKey) {
        let grid = terminal.grid();
        let rows = usize::from(key.rows);
        if self.view.is_some_and(|previous| {
            previous.theme != key.theme || previous.alternate != key.alternate
                || previous.columns != key.columns || previous.default_background != key.default_background
        }) {
            self.matches.clear();
        }
        self.rows.resize_with(rows, RowPaint::default);
        for row in &mut self.rows {
            row.band = None;
            row.tokens.clear();
        }
        let Some(top) = grid.buf_idx_of_abs(grid.screen_to_abs(0)) else { return; };
        let end = top + rows;
        let cursor = grid.buf_idx_of_abs(grid.live_viewport_to_abs(terminal.cursor().row));
        let mut first = top;
        // Include the start of the logical line when the viewport begins halfway down it.
        while first > 0 && grid.row_by_buf(first - 1).is_some_and(|row| row.soft_wrapped()) {
            first -= 1;
            if top - first > MAX_LINE {
                break;
            }
        }
        let retained = grid.oldest_abs_line().0;
        let visible_lines = retained + first as u64..retained + end as u64;
        self.matches.retain(|line, _| visible_lines.contains(line));
        let light = matches!(key.theme, Theme::Light | Theme::SerialxLight);
        let serial = matches!(key.theme, Theme::SerialxDark | Theme::SerialxLight);
        while first < end {
            let mut last = first;
            while grid.row_by_buf(last).is_some_and(|row| row.soft_wrapped())
                && grid.row_by_buf(last + 1).is_some()
            {
                last += 1;
            }
            let active = cursor.is_some_and(|cursor| (first..=last).contains(&cursor));
            let generation = (first..=last)
                .filter_map(|index| grid.row_by_buf(index))
                .map(|row| row.generation())
                .max().unwrap_or(0);
            let absolute = retained + first as u64;
            let row_count = last - first + 1;
            let cached = self.matches.get(&absolute).is_some_and(|line| {
                line.generation == generation && line.rows == row_count && line.active == active
            });
            let mut too_long = last - first > MAX_LINE;
            if !cached && !too_long {
                self.text.clear();
                let mut columns = Vec::new();
                let mut utf16_len = 0;
                for index in first..=last {
                    let Some(row) = grid.row_by_buf(index) else { break; };
                    let len = if index < last { row.len() } else { row.trimmed_len() };
                    for (col, cell) in row.cells()[..len].iter().enumerate() {
                        if cell.is_wide_spacer() || cell.is_wrap_spacer() || cell.is_sized_spacer() {
                            continue;
                        }
                        if utf16_len > MAX_LINE && cell.codepoint.is_whitespace() && !cell.has_extra() {
                            continue;
                        }
                        columns.push(MappedCell {
                            byte: self.text.len(), row: index - first, col,
                            width: if cell.is_wide_lead() { 2 } else { 1 },
                        });
                        let previous = self.text.len();
                        if let Some(extra) = grid.cell_extra(cell.extra_id) {
                            extra.write_grapheme(cell.codepoint, &mut self.text);
                        } else {
                            self.text.push(cell.codepoint);
                        }
                        utf16_len += self.text[previous..].encode_utf16().count();
                        if utf16_len > MAX_LINE {
                            if !self.text[previous..].chars().all(char::is_whitespace) {
                                too_long = true;
                                break;
                            }
                            columns.pop();
                            self.text.truncate(previous);
                        }
                    }
                    if too_long { break; }
                }
                if !too_long {
                    let text = self.text.trim_end();
                    let text = if active {
                        prompt(text, false)
                            .and_then(|(_, found)| found.get(0).map(|m| &text[..m.end()]))
                            .unwrap_or("")
                    } else { text };
                    if !text.is_empty() {
                        let output = if serial { serialx::line(text) } else {
                            standard_line(text, light, key.default_background, active)
                        };
                        self.matches.insert(absolute, CachedLine {
                            generation, rows: row_count, active, output, columns,
                        });
                    } else {
                        self.matches.remove(&absolute);
                    }
                }
            }
            if !too_long {
                if let Some(line) = self.matches.get(&absolute) {
                    let eligible = |index, cols: Range<usize>| {
                        grid.row_by_buf(index).is_some_and(|row| {
                            row.cells().get(cols).is_some_and(|cells| cells.iter().all(|cell| {
                                cell.fg.is_default() && cell.bg.is_default()
                                    && !cell.flags.intersects(CellFlags::INVERSE | CellFlags::HIDDEN)
                                    && !cell.underline_style().is_underlined()
                                    && !grid.cell_extra(cell.extra_id).is_some_and(|extra| {
                                        extra.hyperlink_id.is_some() || extra.text_sizing.is_some()
                                    })
                            }))
                        })
                    };
                    if let Some(band) = line.output.band.filter(|_| !active && !key.alternate) {
                        for index in first.max(top)..last.saturating_add(1).min(end) {
                            if eligible(index, 0..usize::from(key.columns)) {
                                self.rows[index - top].band = Some(band);
                            }
                        }
                    }
                    for span in &line.output.spans {
                        let start = line.columns.partition_point(|cell| cell.byte <= span.bytes.start).saturating_sub(1);
                        let stop = line.columns.partition_point(|cell| cell.byte < span.bytes.end);
                        for run in line.columns[start..stop].chunk_by(|a, b| a.row == b.row) {
                            let index = first + run[0].row;
                            if !(top..end).contains(&index) { continue; }
                            let last = run.last().unwrap();
                            let cols = run[0].col..(last.col + last.width).min(usize::from(key.columns));
                            if eligible(index, cols.clone()) {
                                self.rows[index - top].tokens.push(PaintToken {
                                    cols,
                                    ink: span.style.foreground.color(light),
                                    background: span.style.background.map(|ink| ink.color(light)),
                                    underline: span.style.underline,
                                });
                            }
                        }
                    }
                }
            }
            first = last + 1;
        }
    }
}

fn base_quad(mesh: &Mesh, grid: ClipGrid) -> bool {
    let snap = |position: egui::Pos2| {
        let ppp = grid.pixels_per_point;
        egui::pos2((position.x * ppp).round() / ppp, (position.y * ppp).round() / ppp)
    };
    mesh.texture_id == TextureId::default()
        && mesh.indices.len() >= 6
        && mesh.vertices.get(..4).is_some_and(|vertices| {
            vertices.iter().all(|vertex| vertex.uv == WHITE_UV)
                && vertices[0].pos == snap(grid.rect.min) && vertices[3].pos == snap(grid.rect.max)
        })
}

fn paint_backgrounds(mesh: &Mesh, rows: &[RowPaint], grid: ClipGrid, cols: usize) -> Option<Mesh> {
    let mut styled = None;
    for (row, paint) in rows.iter().enumerate() {
        if let Some(band) = paint.band {
            styled.get_or_insert_with(|| mesh.clone()).add_colored_rect(grid.columns(row, 0..cols), band);
        }
        for token in &paint.tokens {
            if let Some(background) = token.background {
                styled.get_or_insert_with(|| mesh.clone()).add_colored_rect(grid.columns(row, token.cols.clone()), background);
            }
        }
    }
    if let Some(styled) = &mut styled {
        // Keep native SGR, selection and search backgrounds over semantic colors.
        let semantic_indices = styled.indices.len() - mesh.indices.len();
        styled.indices[6..].rotate_right(semantic_indices);
    }
    styled
}

fn dim(color: Color32) -> Color32 {
    let [r, g, b, _] = color.to_array();
    let channel = |value| ((u16::from(value) * 2) / 3) as u8;
    Color32::from_rgb(channel(r), channel(g), channel(b))
}

fn paint_glyphs(
    mesh: &Mesh,
    rows: &[RowPaint],
    grid: ClipGrid,
    block_cursor: Option<(usize, usize)>,
    base_color: impl Fn(usize, usize) -> Option<(Color32, bool)>,
) -> Option<Mesh> {
    if !mesh.vertices.len().is_multiple_of(4) || mesh.indices.len() != mesh.vertices.len() / 4 * 6 {
        return None;
    }
    let mut styled = None;
    for (index, quad) in mesh.vertices.chunks_exact(4).enumerate() {
        let center = egui::pos2((quad[0].pos.x + quad[3].pos.x) * 0.5,
            (quad[0].pos.y + quad[3].pos.y) * 0.5);
        let Some((row, col)) = grid.at(center) else { continue; };
        if block_cursor == Some((row, col)) { continue; }
        let Some(paint) = rows.get(row) else { continue; };
        let Some(token) = paint.tokens.partition_point(|token| token.cols.start <= col).checked_sub(1)
            .and_then(|index| paint.tokens.get(index)).filter(|token| token.cols.contains(&col))
        else { continue; };
        let Some((base, dimmed)) = base_color(row, col) else { continue; };
        // Keep cursor/attribute color overrides and intrinsic-color glyphs from the atlas.
        if quad.iter().any(|vertex| vertex.color != base) { continue; }
        let ink = if dimmed { dim(token.ink) } else { token.ink };
        let mesh = styled.get_or_insert_with(|| mesh.clone());
        for vertex in &mut mesh.vertices[index * 4..index * 4 + 4] {
            vertex.color = ink;
        }
    }
    let thickness = 1.0 / grid.pixels_per_point;
    for (row, paint) in rows.iter().enumerate() {
        for token in paint.tokens.iter().filter(|token| token.underline) {
            let mut start = token.cols.start;
            let mut current_ink = None;
            for col in token.cols.clone().chain(std::iter::once(token.cols.end)) {
                let ink = if col < token.cols.end && block_cursor != Some((row, col)) {
                    base_color(row, col).map(|(_, dimmed)| if dimmed { dim(token.ink) } else { token.ink })
                } else {
                    None
                };
                if ink == current_ink { continue; }
                if let Some(current) = current_ink {
                    let mut rect = grid.columns(row, start..col);
                    rect.max.y -= thickness;
                    rect.min.y = rect.max.y - thickness;
                    styled.get_or_insert_with(|| mesh.clone())
                        .add_rect_with_uv(rect, [WHITE_UV, WHITE_UV].into(), current);
                }
                current_ink = ink;
                start = col;
            }
        }
    }
    styled
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erased_semantic_line_drops_its_cached_paint() {
        let mut terminal = Terminal::new(80, 4, Default::default());
        terminal.advance(b"ERROR failed\r\n");
        let key = ViewKey {
            theme: Theme::Dark,
            damage: terminal.damage_epoch(),
            top: 0,
            cursor: 0,
            rows: 4,
            columns: 80,
            alternate: false,
            default_background: Color32::BLACK,
        };
        let mut colors = SemanticColors::default();
        colors.update(&terminal, key);
        assert!(colors.matches.values().any(|line| line.output.band.is_some()));

        terminal.advance(b"\x1b[1A\r\x1b[2K");
        colors.update(&terminal, ViewKey { damage: terminal.damage_epoch(), ..key });
        assert!(colors.matches.values().all(|line| line.output.band.is_none()));
    }

    #[test]
    fn terminal_preserves_semantic_colors_and_underlines_with_lcd_text() {
        let ctx = egui::Context::default();
        let mut colors = SemanticColors::default();
        let mut config = TerminalConfig {
            lcd_subpixel: true,
            theme: crate::native_theme::terminal_theme(Theme::Dark),
            ..Default::default()
        };
        let input = egui_xterm::RingBufferInput::from_bytes(
            b"https://example.com\r\n\x1b[38;2;255;100;40mANSI\x1b[0m\r\n",
        );
        let mut runtime = TerminalRuntime::with_config(input, config.clone());
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            colors.show(ui, &mut runtime, &mut config, Theme::Dark);
        });
        let text = output.shapes.iter().find_map(|shape| match &shape.shape {
            Shape::Mesh(mesh) if mesh.texture_id == TextureId::LCD_FONT_ATLAS => Some(mesh),
            _ => None,
        }).expect("terminal text mesh");
        assert!(text.vertices.iter().any(|v| v.uv != WHITE_UV && v.color == SKY.color(false)));
        assert!(text.vertices.iter().any(|v| v.uv == WHITE_UV && v.color == SKY.color(false)));
        assert!(text.vertices.iter().any(|v| v.uv != WHITE_UV && v.color == Color32::from_rgb(255, 100, 40)));
        output.drop_without_applying_deltas();
    }
}
