use std::str;

const DCS_START: &[u8] = b"\x1bP1000p";
const MAX_LINE: usize = 8 * 1024 * 1024;

pub(super) enum StreamEvent {
    Start,
    Line(Vec<u8>),
    OversizedLine,
    End,
}

#[derive(Default)]
pub(super) struct Stream {
    prefix: usize,
    line: Vec<u8>,
    escape: bool,
    dropping: bool,
    active: bool,
}

impl Stream {
    pub fn finish_shell(&mut self) -> Vec<u8> {
        let prefix = std::mem::take(&mut self.prefix);
        DCS_START[..prefix].to_vec()
    }

    pub fn feed(&mut self, bytes: Vec<u8>, mut emit: impl FnMut(StreamEvent)) -> Vec<u8> {
        if !self.active && self.prefix == 0 && !bytes.contains(&0x1b) {
            return bytes;
        }
        let mut ordinary = Vec::new();
        for byte in bytes {
            if !self.active {
                if byte == DCS_START[self.prefix] {
                    self.prefix += 1;
                    if self.prefix == DCS_START.len() {
                        self.prefix = 0;
                        self.active = true;
                        emit(StreamEvent::Start);
                    }
                } else {
                    ordinary.extend_from_slice(&DCS_START[..self.prefix]);
                    self.prefix = usize::from(byte == 0x1b);
                    if self.prefix == 0 {
                        ordinary.push(byte);
                    }
                }
                continue;
            }
            if self.escape && byte == b'\\' {
                self.active = false;
                self.escape = false;
                self.dropping = false;
                self.line.clear();
                emit(StreamEvent::End);
                continue;
            }
            if self.escape {
                self.push_line(0x1b, &mut emit);
            }
            self.escape = byte == 0x1b;
            if self.escape {
                continue;
            }
            if byte == b'\n' {
                if !self.dropping {
                    if self.line.last() == Some(&b'\r') {
                        self.line.pop();
                    }
                    emit(StreamEvent::Line(std::mem::take(&mut self.line)));
                }
                self.dropping = false;
            } else {
                self.push_line(byte, &mut emit);
            }
        }
        ordinary
    }

    fn push_line(&mut self, byte: u8, emit: &mut impl FnMut(StreamEvent)) {
        if self.dropping {
            return;
        }
        if self.line.len() == MAX_LINE {
            self.line.clear();
            self.dropping = true;
            emit(StreamEvent::OversizedLine);
        } else {
            self.line.push(byte);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Guard {
    time: u64,
    sequence: u64,
    flags: u32,
}

impl Guard {
    pub fn client_command(self) -> bool {
        self.flags & 1 != 0
    }
}

pub(super) fn guard(line: &[u8]) -> Option<(&[u8], Guard)> {
    // A guard is always short. Capture payload lines can contain arbitrary bytes.
    if line.len() > 72 || line.first() != Some(&b'%') {
        return None;
    }
    let mut fields = line.split(|byte| *byte == b' ');
    let tag = fields.next()?;
    if !matches!(tag, b"%begin" | b"%end" | b"%error") {
        return None;
    }
    let guard = Guard {
        time: number(fields.next()?)?,
        sequence: number(fields.next()?)?,
        flags: number(fields.next()?)?,
    };
    fields.next().is_none().then_some((tag, guard))
}

fn number<T: str::FromStr>(bytes: &[u8]) -> Option<T> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    str::from_utf8(bytes).ok()?.parse().ok()
}

pub(super) fn id(bytes: &[u8], prefix: u8) -> Option<u32> {
    number(bytes.strip_prefix(&[prefix])?)
}

pub(super) fn pane_output(line: &[u8]) -> Option<(u32, &[u8])> {
    if let Some(rest) = line.strip_prefix(b"%output ") {
        let split = rest.iter().position(|byte| *byte == b' ')?;
        return Some((id(&rest[..split], b'%')?, &rest[split + 1..]));
    }
    let rest = line.strip_prefix(b"%extended-output ")?;
    let space = rest.iter().position(|byte| *byte == b' ')?;
    let pane = id(&rest[..space], b'%')?;
    let split = rest[space + 1..].windows(2).position(|pair| pair == b": ")?;
    Some((pane, &rest[space + split + 3..]))
}

/// Keep tmux's binary payload intact, including input for non-UTF-8 panes.
pub(super) fn unescape(bytes: &[u8], output: &mut Vec<u8>) {
    let mut remaining = bytes;
    while let Some(index) = remaining.iter().position(|byte| *byte == b'\\') {
        output.extend_from_slice(&remaining[..index]);
        remaining = &remaining[index..];
        if let [b'\\', a @ b'0'..=b'3', b @ b'0'..=b'7', c @ b'0'..=b'7', ..] = remaining {
            output.push((a - b'0') * 64 + (b - b'0') * 8 + (c - b'0'));
            remaining = &remaining[4..];
        } else {
            output.push(b'\\');
            remaining = &remaining[1..];
        }
    }
    output.extend_from_slice(remaining);
}

/// Translate the screen/tmux title sequence to OSC 2, even across output records.
#[derive(Default)]
pub(super) struct PaneStream {
    escape: bool,
}

impl PaneStream {
    pub fn needs_translation(&self, bytes: &[u8]) -> bool {
        self.escape || bytes.contains(&0x1b)
    }

    pub fn feed(&mut self, bytes: &[u8], output: &mut Vec<u8>) {
        let mut remaining = bytes;
        loop {
            if self.escape {
                let Some((&byte, rest)) = remaining.split_first() else {
                    break;
                };
                self.escape = false;
                if byte == b'k' {
                    output.extend_from_slice(b"\x1b]2;");
                    remaining = rest;
                } else {
                    output.push(0x1b);
                }
            }
            let Some(index) = remaining.iter().position(|byte| *byte == 0x1b) else {
                output.extend_from_slice(remaining);
                break;
            };
            output.extend_from_slice(&remaining[..index]);
            remaining = &remaining[index + 1..];
            self.escape = true;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Geometry {
    pub cols: u16,
    pub rows: u16,
    pub x: u16,
    pub y: u16,
}

impl Geometry {
    pub fn valid_size(cols: u16, rows: u16) -> bool {
        cols != 0 && rows != 0 && u32::from(cols) * u32::from(rows) <= 4_000_000
    }

    fn contains(self, child: Self) -> bool {
        fn end(start: u16, length: u16) -> u32 {
            u32::from(start) + u32::from(length)
        }
        self.x <= child.x && self.y <= child.y
            && end(self.x, self.cols) >= end(child.x, child.cols)
            && end(self.y, self.rows) >= end(child.y, child.rows)
    }
}

pub(super) struct Layout {
    pub grid: Geometry,
    pub kind: LayoutKind,
}

pub(super) enum LayoutKind {
    Pane(u32),
    Split { horizontal: bool, children: Vec<Layout> },
}

impl Layout {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let (checksum, mut body) = split_once(bytes, b',')?;
        if checksum.len() != 4 || !checksum.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        let layout = Self::parse_node(&mut body, 0, &mut 1024)?;
        body.is_empty().then_some(layout)
    }

    fn parse_node(body: &mut &[u8], depth: usize, remaining: &mut usize) -> Option<Self> {
        if depth > 64 || *remaining == 0 {
            return None;
        }
        *remaining -= 1;
        let cols = take_number(body)?;
        consume(body, b'x')?;
        let rows = take_number(body)?;
        consume(body, b',')?;
        let x = take_number(body)?;
        consume(body, b',')?;
        let y = take_number(body)?;
        if !Geometry::valid_size(cols, rows) {
            return None;
        }
        let grid = Geometry { cols, rows, x, y };
        let (&marker, rest) = body.split_first()?;
        *body = rest;
        let kind = match marker {
            b',' => LayoutKind::Pane(take_number(body)?),
            b'{' | b'[' => {
                let horizontal = marker == b'{';
                let close = if horizontal { b'}' } else { b']' };
                let mut children = Vec::new();
                loop {
                    let child = Self::parse_node(body, depth + 1, remaining)?;
                    if !grid.contains(child.grid) {
                        return None;
                    }
                    children.push(child);
                    if consume(body, b',').is_none() {
                        break;
                    }
                }
                consume(body, close)?;
                if children.len() < 2 {
                    return None;
                }
                LayoutKind::Split { horizontal, children }
            }
            _ => return None,
        };
        Some(Self { grid, kind })
    }

    pub fn visit_panes(&self, visit: &mut impl FnMut(u32, Geometry)) {
        match &self.kind {
            LayoutKind::Pane(id) => visit(*id, self.grid),
            LayoutKind::Split { children, .. } => {
                for child in children {
                    child.visit_panes(visit);
                }
            }
        }
    }

    pub fn first_pane(&self) -> u32 {
        match &self.kind {
            LayoutKind::Pane(id) => *id,
            LayoutKind::Split { children, .. } => children[0].first_pane(),
        }
    }
}

pub(super) fn split_once(bytes: &[u8], delimiter: u8) -> Option<(&[u8], &[u8])> {
    let index = bytes.iter().position(|byte| *byte == delimiter)?;
    Some((&bytes[..index], &bytes[index + 1..]))
}

fn consume(body: &mut &[u8], byte: u8) -> Option<()> {
    *body = body.strip_prefix(&[byte])?;
    Some(())
}

fn take_number<T: str::FromStr>(body: &mut &[u8]) -> Option<T> {
    let len = body.iter().take_while(|byte| byte.is_ascii_digit()).count();
    let value = number(&body[..len])?;
    *body = &body[len..];
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_shell_bytes_and_frames_tmux_at_every_chunk_boundary() {
        let input = b"before\x1bP1000q\x1b\\\x1b\x1bP1000p%output %0 a\r\n%exit\n\x1b\\after\x1b[0m";
        for chunk_size in 1..=input.len() {
            let mut stream = Stream::default();
            let mut shell = Vec::new();
            let mut events = Vec::new();
            for chunk in input.chunks(chunk_size) {
                shell.extend(stream.feed(chunk.to_vec(), |event| events.push(event)));
            }
            assert_eq!(shell, b"before\x1bP1000q\x1b\\\x1bafter\x1b[0m");
            assert!(matches!(events.as_slice(), [StreamEvent::Start, StreamEvent::Line(output), StreamEvent::Line(exit), StreamEvent::End] if output == b"%output %0 a" && exit == b"%exit"));
        }
    }

    #[test]
    fn flushes_an_uncompleted_shell_prefix_only_outside_control_mode() {
        let mut stream = Stream::default();
        assert_eq!(stream.feed(b"prompt\x1bP1000".to_vec(), |_| panic!("unexpected tmux event")), b"prompt");
        assert_eq!(stream.finish_shell(), b"\x1bP1000");
        assert!(stream.finish_shell().is_empty());

        stream.feed(b"\x1bP1000p%output %0 pending\x1b".to_vec(), |_| {});
        assert!(stream.finish_shell().is_empty());
    }

    #[test]
    fn decodes_extended_output_and_retains_incomplete_pane_escape() {
        let (pane, bytes) = pane_output(b"%extended-output %42 17 extra : \xff\\134\\033").unwrap();
        let mut decoded = Vec::new();
        unescape(bytes, &mut decoded);
        let mut stream = PaneStream::default();
        let mut output = Vec::new();
        stream.feed(&decoded, &mut output);
        stream.feed(b"ktitle\x1b\\", &mut output);
        assert_eq!(pane, 42);
        assert_eq!(output, b"\xff\\\x1b]2;title\x1b\\");
    }

    #[test]
    fn distinguishes_client_reply_guards_from_other_commands() {
        let (_, startup) = guard(b"%begin 1900000000 2 0").unwrap();
        let (_, begin) = guard(b"%begin 1900000000 3 1").unwrap();
        let (_, end) = guard(b"%end 1900000000 3 1").unwrap();
        assert!(!startup.client_command());
        assert!(begin.client_command());
        assert_eq!(begin, end);
        assert_ne!(startup, end);
        assert!(guard(b"%end 1900000000 3 1 extra").is_none());
    }

    #[test]
    fn reads_nested_layout_and_rejects_trailing_or_invalid_geometry() {
        let layout = Layout::parse(b"aaaa,80x24,0,0{39x24,0,0,2,40x24,40,0[40x11,40,0,4,40x12,40,12,5]}").unwrap();
        let mut panes = Vec::new();
        layout.visit_panes(&mut |id, grid| panes.push((id, grid.cols, grid.rows)));
        assert_eq!(panes, [(2, 39, 24), (4, 40, 11), (5, 40, 12)]);
        assert!(Layout::parse(b"aaaa,80x24,0,0,1!").is_none());
        assert!(Layout::parse(b"aaaa,80x24,0,0{39x24,0,0,2,41x24,40,0,4}").is_none());
    }
}
