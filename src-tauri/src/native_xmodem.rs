//! Single-file XMODEM for a terminal session. While active, feed the raw input
//! stream to `ingest` and send `WriteWire` actions as ordered binary writes.
//! Call `tick` immediately after starting a receive and periodically thereafter.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const SOH: u8 = 0x01;
const STX: u8 = 0x02;
const EOT: u8 = 0x04;
const ACK: u8 = 0x06;
const NAK: u8 = 0x15;
const CAN: u8 = 0x18;
const PAD: u8 = 0x1a;
const CRC_REQUEST: u8 = b'C';
const STREAMING_REQUEST: u8 = b'G';
const BACKSPACE: u8 = 0x08;
const CANCEL_SEQUENCE: [u8; 16] = [
    CAN, CAN, CAN, CAN, CAN, CAN, CAN, CAN,
    BACKSPACE, BACKSPACE, BACKSPACE, BACKSPACE, BACKSPACE, BACKSPACE, BACKSPACE, BACKSPACE,
];

const MAX_ERRORS: u8 = 10;
const CRC_REQUESTS: u8 = 3;
const SHORT_TAIL: u64 = 896;
const MAX_PACKET: usize = 3 + 1024 + 2;
const CRC_WAIT: Duration = Duration::from_secs(3);
const BLOCK_WAIT: Duration = Duration::from_secs(10);
const INTER_BYTE_WAIT: Duration = Duration::from_secs(2);
const PURGE_QUIET: Duration = Duration::from_secs(1);
const CRC_PROBE: Duration = Duration::from_millis(300);
const HANDSHAKE_WAIT: Duration = Duration::from_secs(60);

static NEXT_PARTIAL_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockSize {
    Bytes128,
    Bytes1024,
}

#[derive(Debug)]
pub enum Action {
    WriteWire(Vec<u8>),
    Progress {
        transferred: u64,
        total: Option<u64>,
    },
    Terminal(Vec<u8>),
    /// The completed byte count includes padding when receiving.
    Finished(Result<u64, TransferError>),
}

#[derive(Debug)]
pub enum TransferError {
    Canceled,
    PeerCanceled,
    Io(io::Error),
}

impl std::fmt::Display for TransferError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Canceled => f.write_str("transfer canceled"),
            Self::PeerCanceled => f.write_str("the peer canceled the transfer"),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for TransferError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for TransferError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

type Step = Result<Option<u64>, TransferError>;

#[derive(Debug)]
pub struct Xmodem {
    state: State,
}

#[derive(Debug)]
enum State {
    Send(Sender),
    Receive(Receiver),
    Finished,
}

impl Xmodem {
    pub fn send(path: PathBuf, block_size: BlockSize) -> io::Result<Self> {
        let source = File::open(path)?;
        let metadata = source.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "source is not a file",
            ));
        }
        Ok(Self {
            state: State::Send(Sender {
                source,
                total: metadata.len(),
                transferred: 0,
                block_size,
                sequence: 1,
                packet: Vec::with_capacity(MAX_PACKET),
                phase: SendPhase::Opening,
                deadline: Instant::now() + HANDSHAKE_WAIT,
                errors: 0,
                saw_can: false,
            }),
        })
    }

    pub fn receive(path: PathBuf) -> io::Result<Self> {
        Ok(Self {
            state: State::Receive(Receiver {
                destination: ReceiveFile::create(path)?,
                transferred: 0,
                expected: 1,
                packet: Vec::with_capacity(MAX_PACKET),
                phase: ReceivePhase::Starting,
                deadline: Instant::now(),
                mode: None,
                handshake: CRC_REQUEST,
                unanswered_crc: 0,
                errors: 0,
                saw_can: false,
            }),
        })
    }

    pub fn ingest(&mut self, bytes: &[u8]) -> Vec<Action> {
        self.ingest_at(bytes, Instant::now())
    }

    pub fn tick(&mut self) -> Vec<Action> {
        self.tick_at(Instant::now())
    }

    pub fn cancel(&mut self) -> Vec<Action> {
        let mut actions = Vec::new();
        self.finish(Err(TransferError::Canceled), true, &mut actions);
        actions
    }

    /// Stops a transfer after the connection or its binary write path fails.
    pub fn abandon(&mut self, error: io::Error) -> Vec<Action> {
        let mut actions = Vec::new();
        self.finish(Err(error.into()), false, &mut actions);
        actions
    }

    fn ingest_at(&mut self, mut bytes: &[u8], now: Instant) -> Vec<Action> {
        let mut actions = Vec::new();
        let step = match &mut self.state {
            State::Send(sender) => sender.ingest(&mut bytes, now, &mut actions),
            State::Receive(receiver) => receiver.ingest(&mut bytes, now, &mut actions),
            State::Finished => Ok(None),
        };
        self.apply(step, &mut actions);
        if !bytes.is_empty() {
            actions.push(Action::Terminal(bytes.to_vec()));
        }
        actions
    }

    fn tick_at(&mut self, now: Instant) -> Vec<Action> {
        let mut actions = Vec::new();
        let step = match &mut self.state {
            State::Send(sender) if now >= sender.deadline => sender.timeout(now, &mut actions),
            State::Receive(receiver)
                if matches!(receiver.phase, ReceivePhase::Starting) || now >= receiver.deadline =>
            {
                receiver.timeout(now, &mut actions)
            }
            _ => Ok(None),
        };
        self.apply(step, &mut actions);
        actions
    }

    fn apply(&mut self, step: Step, actions: &mut Vec<Action>) {
        match step {
            Ok(Some(bytes)) => self.finish(Ok(bytes), false, actions),
            Err(error) => {
                let notify_peer = !matches!(error, TransferError::PeerCanceled);
                self.finish(Err(error), notify_peer, actions);
            }
            Ok(None) => {}
        }
    }

    fn finish(
        &mut self,
        result: Result<u64, TransferError>,
        notify_peer: bool,
        actions: &mut Vec<Action>,
    ) {
        if matches!(self.state, State::Finished) {
            return;
        }
        self.state = State::Finished;
        if notify_peer {
            actions.push(Action::WriteWire(CANCEL_SEQUENCE.to_vec()));
        }
        actions.push(Action::Finished(result));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CheckMode {
    Crc,
    Checksum,
}

#[derive(Debug)]
enum SendPhase {
    Opening,
    Data { mode: CheckMode, payload: usize },
    Ending,
}

#[derive(Debug)]
struct Sender {
    source: File,
    total: u64,
    transferred: u64,
    block_size: BlockSize,
    sequence: u8,
    packet: Vec<u8>,
    phase: SendPhase,
    deadline: Instant,
    errors: u8,
    saw_can: bool,
}

impl Sender {
    fn ingest(&mut self, bytes: &mut &[u8], now: Instant, actions: &mut Vec<Action>) -> Step {
        if matches!(self.phase, SendPhase::Opening) {
            let mut mode = None;
            while let Some(byte) = take_byte(bytes) {
                note_cancel(&mut self.saw_can, byte)?;
                match byte {
                    CRC_REQUEST => mode = Some(CheckMode::Crc),
                    NAK => mode = Some(CheckMode::Checksum),
                    STREAMING_REQUEST => {
                        return Err(protocol_error(
                            "the receiver asked for YMODEM-G streaming, which is not supported",
                        ));
                    }
                    _ => {}
                }
            }
            if let Some(mode) = mode {
                self.saw_can = false;
                self.next_packet(mode, now, actions)?;
            }
            return Ok(None);
        }

        // The input was already in flight before any new packet emitted here.
        // A second ACK in this chunk cannot acknowledge that new packet.
        let mut reply = None;
        while let Some(byte) = take_byte(bytes) {
            note_cancel(&mut self.saw_can, byte)?;
            match byte {
                ACK if matches!(self.phase, SendPhase::Ending) => return Ok(Some(self.transferred)),
                ACK => reply = Some(ACK),
                NAK if reply.is_none() => reply = Some(NAK),
                CRC_REQUEST
                    if reply.is_none() && self.transferred == 0
                        && matches!(self.phase, SendPhase::Data { .. }) =>
                {
                    reply = Some(NAK);
                }
                _ => {}
            }
        }
        match reply {
            Some(ACK) => {
                let SendPhase::Data { mode, payload } = self.phase else {
                    unreachable!("only data packets reach this ACK handler");
                };
                self.transferred += payload as u64;
                self.sequence = self.sequence.wrapping_add(1);
                self.errors = 0;
                actions.push(Action::Progress {
                    transferred: self.transferred,
                    total: Some(self.total),
                });
                self.next_packet(mode, now, actions)?;
            }
            Some(NAK) => self.retry(now, false, actions)?,
            _ => {}
        }
        Ok(None)
    }

    fn next_packet(
        &mut self,
        mode: CheckMode,
        now: Instant,
        actions: &mut Vec<Action>,
    ) -> io::Result<()> {
        let remaining = self.total - self.transferred;
        self.packet.clear();
        if remaining == 0 {
            self.packet.push(EOT);
            self.phase = SendPhase::Ending;
        } else {
            let (header, size) = if mode == CheckMode::Crc
                && self.block_size == BlockSize::Bytes1024
                && remaining > SHORT_TAIL
            {
                (STX, 1024)
            } else {
                (SOH, 128)
            };
            let payload = remaining.min(size as u64) as usize;
            self.packet.extend([header, self.sequence, !self.sequence]);
            self.packet.resize(3 + size, PAD);
            self.source
                .read_exact(&mut self.packet[3..3 + payload])
                .map_err(|error| {
                    if error.kind() == io::ErrorKind::UnexpectedEof {
                        io::Error::new(error.kind(), "the file ended before its reported size")
                    } else {
                        error
                    }
                })?;
            match mode {
                CheckMode::Crc => self.packet.extend(crc16(&self.packet[3..]).to_be_bytes()),
                CheckMode::Checksum => self.packet.push(checksum(&self.packet[3..])),
            }
            self.phase = SendPhase::Data { mode, payload };
        }
        self.transmit(now, actions);
        Ok(())
    }

    fn retry(
        &mut self,
        now: Instant,
        timed_out: bool,
        actions: &mut Vec<Action>,
    ) -> Result<(), TransferError> {
        self.errors += 1;
        if self.errors >= MAX_ERRORS {
            return Err(if timed_out {
                timeout_error("the receiver stopped responding")
            } else {
                protocol_error("the receiver rejected the block too many times")
            });
        }
        self.transmit(now, actions);
        Ok(())
    }

    fn transmit(&mut self, now: Instant, actions: &mut Vec<Action>) {
        actions.push(Action::WriteWire(self.packet.clone()));
        self.deadline = now + BLOCK_WAIT;
    }

    fn timeout(&mut self, now: Instant, actions: &mut Vec<Action>) -> Step {
        if matches!(self.phase, SendPhase::Opening) {
            return Err(timeout_error(
                "no receiver asked for the file (start rx or the device's XMODEM receive first)",
            ));
        }
        self.retry(now, true, actions)?;
        Ok(None)
    }
}

#[derive(Clone, Copy, Debug)]
enum ReceivePhase {
    Starting,
    Header,
    Packet { size: usize },
    Purging { problem: &'static str, limit: Instant },
}

#[derive(Debug)]
struct Receiver {
    destination: ReceiveFile,
    transferred: u64,
    expected: u8,
    packet: Vec<u8>,
    phase: ReceivePhase,
    deadline: Instant,
    mode: Option<CheckMode>,
    handshake: u8,
    unanswered_crc: u8,
    errors: u8,
    saw_can: bool,
}

impl Receiver {
    fn ingest(&mut self, bytes: &mut &[u8], now: Instant, actions: &mut Vec<Action>) -> Step {
        if matches!(self.phase, ReceivePhase::Starting) {
            self.wait_for_header(self.handshake, now, actions);
        }
        while !bytes.is_empty() {
            match self.phase {
                ReceivePhase::Header => {
                    let byte = take_byte(bytes).expect("the input is nonempty");
                    note_cancel(&mut self.saw_can, byte)?;
                    match byte {
                        SOH | STX => {
                            self.packet.clear();
                            self.phase = ReceivePhase::Packet {
                                size: if byte == SOH { 128 } else { 1024 },
                            };
                            self.deadline = now + INTER_BYTE_WAIT;
                        }
                        EOT => {
                            self.destination.persist()?;
                            write_control(ACK, actions);
                            return Ok(Some(self.transferred));
                        }
                        CAN => {} // A second CAN may arrive in the next chunk.
                        _ if self.mode.is_some() => self.purge("too much line noise", now),
                        _ => {} // Ignore a command echo or banner during negotiation.
                    }
                }
                ReceivePhase::Packet { size } => {
                    // Sequence, complement, payload, and at least one check byte.
                    let base = 2 + size + 1;
                    let end = base + usize::from(self.mode != Some(CheckMode::Checksum));
                    let count = (end - self.packet.len()).min(bytes.len());
                    self.packet.extend_from_slice(&bytes[..count]);
                    *bytes = &bytes[count..];
                    if self.packet.len() == end {
                        let mode = if end == base { CheckMode::Checksum } else { CheckMode::Crc };
                        self.check_packet(size, mode, now, actions)?;
                    } else {
                        self.deadline = now + if self.mode.is_none() && self.packet.len() == base {
                            CRC_PROBE
                        } else {
                            INTER_BYTE_WAIT
                        };
                    }
                }
                ReceivePhase::Purging { problem, limit } => {
                    if now >= limit {
                        return Err(protocol_error(problem));
                    }
                    self.deadline = (now + PURGE_QUIET).min(limit);
                    *bytes = &[];
                }
                ReceivePhase::Starting => unreachable!("the first request started the receiver"),
            }
        }
        Ok(None)
    }

    fn check_packet(
        &mut self,
        size: usize,
        mode: CheckMode,
        now: Instant,
        actions: &mut Vec<Action>,
    ) -> Result<(), TransferError> {
        let sequence = self.packet[0];
        let payload = &self.packet[2..2 + size];
        let check = &self.packet[2 + size..];
        let valid = self.packet[1] == !sequence
            && match mode {
                CheckMode::Crc => crc16(payload) == u16::from_be_bytes([check[0], check[1]]),
                CheckMode::Checksum => checksum(payload) == check[0],
            };
        if !valid {
            self.purge("too many corrupted blocks", now);
            return Ok(());
        }
        self.mode = Some(mode);
        if sequence == self.expected {
            self.destination.file.write_all(payload)?;
            self.transferred += size as u64;
            self.expected = self.expected.wrapping_add(1);
            self.errors = 0;
            actions.push(Action::Progress {
                transferred: self.transferred,
                total: None,
            });
        } else if sequence != self.expected.wrapping_sub(1) || self.transferred == 0 {
            return Err(if sequence == 0 && self.expected == 1 {
                protocol_error(
                    "the sender is using YMODEM (it sent a file header block); only XMODEM is supported",
                )
            } else {
                protocol_error(format!(
                    "block sequence error: expected {}, received {sequence}",
                    self.expected
                ))
            });
        }
        // An already received block can be repeated after a lost ACK.
        self.wait_for_header(ACK, now, actions);
        Ok(())
    }

    fn wait_for_header(&mut self, request: u8, now: Instant, actions: &mut Vec<Action>) {
        write_control(request, actions);
        self.phase = ReceivePhase::Header;
        self.deadline = now + if self.mode.is_none() && self.handshake == CRC_REQUEST {
            CRC_WAIT
        } else {
            BLOCK_WAIT
        };
    }

    fn purge(&mut self, problem: &'static str, now: Instant) {
        self.phase = ReceivePhase::Purging {
            problem,
            limit: now + BLOCK_WAIT,
        };
        self.deadline = now + PURGE_QUIET;
    }

    fn timeout(&mut self, now: Instant, actions: &mut Vec<Action>) -> Step {
        match self.phase {
            ReceivePhase::Starting => self.wait_for_header(self.handshake, now, actions),
            ReceivePhase::Header => {
                if self.mode.is_none() && self.handshake == CRC_REQUEST {
                    self.unanswered_crc += 1;
                    if self.unanswered_crc >= CRC_REQUESTS {
                        self.handshake = NAK;
                    }
                }
                let problem = if self.mode.is_none() {
                    "no sender answered (start sx or the device's XMODEM send first)"
                } else {
                    "the sender stopped responding"
                };
                self.retry(|| timeout_error(problem), now, actions)?;
            }
            ReceivePhase::Packet { size } => {
                if self.mode.is_none() && self.packet.len() == 2 + size + 1 {
                    self.check_packet(size, CheckMode::Checksum, now, actions)?;
                } else {
                    self.purge("the sender kept sending incomplete blocks", now);
                }
            }
            ReceivePhase::Purging { problem, .. } => {
                self.retry(|| protocol_error(problem), now, actions)?;
            }
        }
        Ok(None)
    }

    fn retry(
        &mut self,
        error: impl FnOnce() -> TransferError,
        now: Instant,
        actions: &mut Vec<Action>,
    ) -> Result<(), TransferError> {
        self.errors += 1;
        if self.errors >= MAX_ERRORS {
            return Err(error());
        }
        let request = if self.mode.is_some() { NAK } else { self.handshake };
        self.wait_for_header(request, now, actions);
        Ok(())
    }
}

#[derive(Debug)]
struct ReceiveFile {
    file: File,
    partial: PartialPath,
    destination: PathBuf,
}

#[derive(Debug)]
struct PartialPath(Option<PathBuf>);

impl ReceiveFile {
    fn create(destination: PathBuf) -> io::Result<Self> {
        if destination.file_name().is_none() || destination.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "destination must name a file",
            ));
        }
        let parent = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        for _ in 0..32 {
            let id = NEXT_PARTIAL_ID.fetch_add(1, Ordering::Relaxed);
            let name = format!(".edgeterm-xmodem-{}-{id}.part", std::process::id());
            if destination
                .file_name()
                .is_some_and(|destination| destination.eq_ignore_ascii_case(&name))
            {
                continue;
            }
            let partial = parent.join(name);
            match OpenOptions::new().write(true).create_new(true).open(&partial) {
                Ok(file) => {
                    return Ok(Self {
                        file,
                        partial: PartialPath(Some(partial)),
                        destination,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a unique partial file",
        ))
    }

    fn persist(&mut self) -> io::Result<()> {
        self.file.sync_all()?;
        let partial = self
            .partial
            .0
            .as_ref()
            .expect("the receive file is still staged");
        fs::rename(partial, &self.destination)?;
        self.partial.0 = None;
        Ok(())
    }
}

impl Drop for PartialPath {
    fn drop(&mut self) {
        // ReceiveFile drops the file handle first, including on Windows.
        if let Some(path) = &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

fn take_byte(bytes: &mut &[u8]) -> Option<u8> {
    let (&first, rest) = bytes.split_first()?;
    *bytes = rest;
    Some(first)
}

fn note_cancel(saw_can: &mut bool, byte: u8) -> Result<(), TransferError> {
    if byte == CAN && *saw_can {
        return Err(TransferError::PeerCanceled);
    }
    *saw_can = byte == CAN;
    Ok(())
}

fn write_control(byte: u8, actions: &mut Vec<Action>) {
    actions.push(Action::WriteWire(vec![byte]));
}

fn protocol_error(message: impl Into<String>) -> TransferError {
    io::Error::new(io::ErrorKind::InvalidData, message.into()).into()
}

fn timeout_error(message: &'static str) -> TransferError {
    io::Error::new(io::ErrorKind::TimedOut, message).into()
}

fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 == 0 { crc << 1 } else { (crc << 1) ^ 0x1021 };
        }
    }
    crc
}

fn checksum(data: &[u8]) -> u8 {
    data.iter().copied().fold(0, u8::wrapping_add)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let parent = std::env::temp_dir();
            loop {
                let id = NEXT_PARTIAL_ID.fetch_add(1, Ordering::Relaxed);
                let path = parent.join(format!("edgeterm-xmodem-test-{}-{id}", std::process::id()));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("could not create test directory: {error}"),
                }
            }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn wire(mut actions: Vec<Action>) -> Vec<u8> {
        let mut packets = actions.drain(..).filter_map(|action| match action {
            Action::WriteWire(bytes) => Some(bytes),
            _ => None,
        });
        let bytes = packets.next().expect("a wire packet");
        assert!(packets.next().is_none(), "more than one wire packet");
        bytes
    }

    fn crc_packet(sequence: u8, data: &[u8; 128]) -> Vec<u8> {
        let mut packet = vec![SOH, sequence, !sequence];
        packet.extend_from_slice(data);
        packet.extend(crc16(data).to_be_bytes());
        packet
    }

    #[test]
    fn interoperates_with_crc_1k_and_short_128_byte_tail() {
        assert_eq!(crc16(b"123456789"), 0x31c3);
        let dir = TestDir::new();
        let source = dir.path("source");
        let target = dir.path("target");
        let data: Vec<u8> = (0..2500).map(|index| ((index * 31) % 251) as u8).collect();
        fs::write(&source, &data).unwrap();
        fs::write(&target, b"old file").unwrap();
        let mut sender = Xmodem::send(source, BlockSize::Bytes1024).unwrap();
        let mut receiver = Xmodem::receive(target.clone()).unwrap();
        let now = Instant::now();
        let mut reply = wire(receiver.tick_at(now));
        assert_eq!(reply, [CRC_REQUEST]);

        for (index, (header, acknowledged)) in [
            (STX, 0), (STX, 1024), (SOH, 2048), (SOH, 2176), (SOH, 2304), (SOH, 2432),
        ].into_iter().enumerate() {
            let actions = sender.ingest_at(&reply, now);
            if index > 0 {
                assert!(matches!(actions.first(), Some(Action::Progress { transferred, total: Some(2500) }) if *transferred == acknowledged));
            }
            let packet = wire(actions);
            assert_eq!(&packet[..3], &[header, index as u8 + 1, !(index as u8 + 1)]);
            assert_eq!(packet.len(), if header == STX { 1029 } else { 133 });
            let (first, second_check) = packet.split_at(packet.len() - 1);
            assert!(receiver.ingest_at(first, now).is_empty());
            reply = wire(receiver.ingest_at(second_check, now));
            assert_eq!(reply, [ACK]);
        }
        assert_eq!(fs::read(&target).unwrap(), b"old file");
        let actions = sender.ingest_at(&reply, now);
        assert!(matches!(actions.first(), Some(Action::Progress { transferred: 2500, total: Some(2500) })));
        assert_eq!(wire(actions), [EOT]);
        let actions = receiver.ingest_at(b"\x04shell> ", now);
        assert!(matches!(&actions[..], [Action::WriteWire(ack), Action::Finished(Ok(2560)), Action::Terminal(tail)] if ack == &[ACK] && tail == b"shell> "));
        assert!(matches!(&sender.ingest_at(&[ACK], now)[..], [Action::Finished(Ok(2500))]));
        let result = fs::read(target).unwrap();
        assert_eq!(&result[..2500], &data);
        assert_eq!(&result[2500..], &[PAD; 60]);
    }

    #[test]
    fn falls_back_to_checksum_and_selects_latest_opening_request() {
        let dir = TestDir::new();
        let source = dir.path("source");
        let target = dir.path("target");
        fs::write(&source, [0xff, 1, 2]).unwrap();
        let mut sender = Xmodem::send(source, BlockSize::Bytes1024).unwrap();
        let mut receiver = Xmodem::receive(target.clone()).unwrap();
        let now = Instant::now();
        for attempt in 0..CRC_REQUESTS {
            assert_eq!(wire(receiver.tick_at(now + CRC_WAIT * u32::from(attempt))), [CRC_REQUEST]);
        }
        let now = now + CRC_WAIT * u32::from(CRC_REQUESTS);
        assert_eq!(wire(receiver.tick_at(now)), [NAK]);
        let packet = wire(sender.ingest_at(&[CRC_REQUEST, NAK], now));
        assert_eq!(packet.len(), 132);
        assert_eq!(&packet[..6], &[SOH, 1, 254, 0xff, 1, 2]);
        assert_eq!(packet[131], 2u8.wrapping_add(PAD.wrapping_mul(125)));
        assert!(receiver.ingest_at(&packet, now).is_empty());
        assert!(receiver.tick_at(now + CRC_PROBE - Duration::from_millis(1)).is_empty());
        let now = now + CRC_PROBE;
        let actions = receiver.tick_at(now);
        assert!(matches!(actions.first(), Some(Action::Progress { transferred: 128, total: None })));
        let reply = wire(actions);
        assert_eq!(reply, [ACK]);
        assert_eq!(wire(sender.ingest_at(&reply, now)), [EOT]);
        assert!(matches!(&receiver.ingest_at(&[EOT], now)[..], [Action::WriteWire(_), Action::Finished(Ok(128))]));
        assert_eq!(&fs::read(target).unwrap()[..3], &[0xff, 1, 2]);
    }

    #[test]
    fn retries_corruption_and_ignores_duplicate_data_or_accumulated_acks() {
        let dir = TestDir::new();
        let source = dir.path("source");
        let target = dir.path("target");
        fs::write(&source, [CAN; 256]).unwrap();
        let mut sender = Xmodem::send(source, BlockSize::Bytes128).unwrap();
        let mut receiver = Xmodem::receive(target.clone()).unwrap();
        let now = Instant::now();
        let first = wire(sender.ingest_at(&wire(receiver.tick_at(now)), now));
        let mut corrupt = first.clone();
        corrupt[30] ^= 0xff;
        assert!(receiver.ingest_at(&corrupt, now).is_empty());
        let now = now + PURGE_QUIET;
        // The mode has yet to settle. Recover with the original C request.
        let request = wire(receiver.tick_at(now));
        assert_eq!(request, [CRC_REQUEST]);
        assert_eq!(wire(sender.ingest_at(&request, now)), first);
        assert_eq!(wire(receiver.ingest_at(&first, now)), [ACK]);

        let now = now + BLOCK_WAIT;
        assert_eq!(wire(sender.tick_at(now)), first);
        let repeated = receiver.ingest_at(&first, now);
        assert!(matches!(&repeated[..], [Action::WriteWire(ack)] if ack == &[ACK]));
        let second = wire(sender.ingest_at(&[ACK, ACK], now));
        assert_eq!(second[1], 2);
        let mut corrupt = second.clone();
        corrupt[132] ^= 1;
        assert!(receiver.ingest_at(&corrupt, now).is_empty());
        let now = now + PURGE_QUIET;
        assert_eq!(wire(receiver.tick_at(now)), [NAK]);
        assert_eq!(wire(sender.ingest_at(&[NAK], now)), second);
        assert_eq!(wire(receiver.ingest_at(&second, now)), [ACK]);
        assert_eq!(wire(sender.ingest_at(&[ACK], now)), [EOT]);
        assert_eq!(wire(sender.ingest_at(&[NAK], now)), [EOT]);
        assert_eq!(wire(receiver.ingest_at(&[EOT], now)), [ACK]);
        assert!(matches!(&sender.ingest_at(b"\x06ready", now)[..], [Action::Finished(Ok(256)), Action::Terminal(tail)] if tail == b"ready"));
        assert_eq!(fs::read(target).unwrap(), [CAN; 256]);
    }

    #[test]
    fn detects_split_peer_cancel_and_discards_staged_data() {
        let dir = TestDir::new();
        let target = dir.path("target");
        fs::write(&target, b"keep me").unwrap();
        let now = Instant::now();
        let mut receiver = Xmodem::receive(target.clone()).unwrap();
        assert_eq!(wire(receiver.tick_at(now)), [CRC_REQUEST]);
        assert_eq!(wire(receiver.ingest_at(&crc_packet(1, &[0; 128]), now)), [ACK]);
        assert!(receiver.ingest_at(&[CAN], now).is_empty());
        assert!(matches!(&receiver.ingest_at(b"\x18shell> ", now)[..], [Action::Finished(Err(TransferError::PeerCanceled)), Action::Terminal(tail)] if tail == b"shell> "));
        assert_eq!(fs::read(&target).unwrap(), b"keep me");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);

        let mut receiver = Xmodem::receive(target.clone()).unwrap();
        assert!(matches!(&receiver.cancel()[..], [Action::WriteWire(cancel), Action::Finished(Err(TransferError::Canceled))] if cancel == &CANCEL_SEQUENCE));
        assert!(receiver.cancel().is_empty());
        let mut receiver = Xmodem::receive(target.clone()).unwrap();
        assert!(matches!(&receiver.abandon(io::ErrorKind::BrokenPipe.into())[..], [Action::Finished(Err(TransferError::Io(error)))] if error.kind() == io::ErrorKind::BrokenPipe));
        assert_eq!(fs::read(target).unwrap(), b"keep me");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn rejects_ymodem_and_exhausts_a_timeout_budget() {
        let dir = TestDir::new();
        let target = dir.path("target");
        let now = Instant::now();
        let mut receiver = Xmodem::receive(target.clone()).unwrap();
        assert_eq!(wire(receiver.tick_at(now)), [CRC_REQUEST]);
        let actions = receiver.ingest_at(&crc_packet(0, &[0; 128]), now);
        assert!(matches!(&actions[..], [Action::WriteWire(cancel), Action::Finished(Err(error))] if cancel == &CANCEL_SEQUENCE && error.to_string().contains("YMODEM")));
        assert!(!target.exists());

        let mut receiver = Xmodem::receive(target.clone()).unwrap();
        assert_eq!(wire(receiver.tick_at(now)), [CRC_REQUEST]);
        let mut elapsed = Duration::ZERO;
        for attempt in 1..=MAX_ERRORS {
            elapsed += if attempt <= CRC_REQUESTS { CRC_WAIT } else { BLOCK_WAIT };
            let actions = receiver.tick_at(now + elapsed);
            if attempt == MAX_ERRORS {
                assert!(matches!(&actions[..], [Action::WriteWire(cancel), Action::Finished(Err(TransferError::Io(error)))] if cancel == &CANCEL_SEQUENCE && error.kind() == io::ErrorKind::TimedOut && error.to_string().contains("no sender answered")));
            } else {
                assert_eq!(wire(actions), [if attempt < CRC_REQUESTS { CRC_REQUEST } else { NAK }]);
            }
        }
        assert!(!target.exists());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
    }

    #[test]
    fn handles_an_empty_file_and_surfaces_commit_failure() {
        let dir = TestDir::new();
        let source = dir.path("source");
        let target = dir.path("target");
        fs::write(&source, []).unwrap();
        let mut sender = Xmodem::send(source, BlockSize::Bytes128).unwrap();
        let mut receiver = Xmodem::receive(target.clone()).unwrap();
        let now = Instant::now();
        assert_eq!(wire(sender.ingest_at(&wire(receiver.tick_at(now)), now)), [EOT]);
        let actions = receiver.ingest_at(&[EOT], now);
        assert!(matches!(&actions[..], [Action::WriteWire(ack), Action::Finished(Ok(0))] if ack == &[ACK]));
        assert!(matches!(&sender.ingest_at(&[ACK], now)[..], [Action::Finished(Ok(0))]));
        assert_eq!(fs::metadata(&target).unwrap().len(), 0);

        fs::remove_file(&target).unwrap();
        let mut receiver = Xmodem::receive(target.clone()).unwrap();
        assert_eq!(wire(receiver.tick_at(now)), [CRC_REQUEST]);
        fs::create_dir(&target).unwrap();
        fs::write(target.join("existing"), b"directory data").unwrap();
        let actions = receiver.ingest_at(&[EOT], now);
        assert!(matches!(&actions[..], [Action::WriteWire(cancel), Action::Finished(Err(TransferError::Io(_)))] if cancel == &CANCEL_SEQUENCE));
        assert_eq!(fs::read(target.join("existing")).unwrap(), b"directory data");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
    }
}
