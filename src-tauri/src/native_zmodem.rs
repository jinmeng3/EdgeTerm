//! UI-neutral ZMODEM bridge for one terminal session.
//!
//! Feed backend output to [`ZmodemBridge::ingest`]. The returned actions keep
//! terminal display bytes separate from binary protocol bytes. The caller must
//! send `WriteWire` through the session's confirmed binary write path, then
//! call [`ZmodemBridge::wire_written`] with the acknowledged byte count.
//!
//! File I/O is synchronous and bounded to [`FILE_CHUNK_SIZE`] per protocol
//! action. A UI chooses a destination with [`ZmodemBridge::accept_offer`], or
//! skips the offered file with [`ZmodemBridge::skip_offer`].
//!
//! The upstream `zmodem2` API currently limits file positions to `u32`, only
//! supports known-size files, and has no resume support. The bridge rejects
//! files larger than 4 GiB and does not support resumed transfers. It handles
//! standard ZMODEM `sz`/`rz` file transfer sessions, not ZMODEM command mode.

use std::collections::VecDeque;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_RECEIVE_FILE_ID: AtomicU64 = AtomicU64::new(1);

use zmodem2::{Action, Event, FileInfo, Position, Receiver, Sender};

/// Maximum file bytes read from or written to disk for one protocol action.
pub const FILE_CHUNK_SIZE: usize = 8 * 1024;

const DETECTION_MARKER: &[u8] = b"**\x18B";
const DETECTOR_TAIL: usize = DETECTION_MARKER.len() - 1;

/// Output from the bridge. `WriteWire` always contains unmodified binary wire
/// bytes; `Terminal` is safe to hand to the terminal renderer as raw output.
#[derive(Debug)]
pub enum NativeZmodemAction {
    Terminal(Vec<u8>),
    WriteWire(Vec<u8>),
    Offer {
        name: String,
        size: u64,
    },
    Progress {
        name: String,
        transferred: u64,
        total: u64,
    },
    Finished {
        files: usize,
    },
    Aborted {
        files: usize,
    },
    Error(String),
}

enum Engine {
    Receive(Receiver),
    Send(Sender),
}

impl fmt::Debug for Engine {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Receive(_) => formatter.write_str("Receive(..)"),
            Self::Send(_) => formatter.write_str("Send(..)"),
        }
    }
}

#[derive(Debug)]
struct PendingOffer {
    name: String,
    size: u64,
}

#[derive(Debug)]
struct ReceiveFile {
    file: File,
    partial_path: PathBuf,
    destination: PathBuf,
    name: String,
    written: u64,
    total: u64,
}

#[derive(Debug)]
struct SendFile {
    path: PathBuf,
    name: String,
    size: u64,
}

/// Per-session ZMODEM state. It owns only protocol state and one bounded
/// transfer buffer; file contents remain on disk.
#[derive(Debug, Default)]
pub struct ZmodemBridge {
    detector: Vec<u8>,
    engine: Option<Engine>,
    receive_file: Option<ReceiveFile>,
    pending_offer: Option<PendingOffer>,
    send_files: Vec<SendFile>,
    send_index: usize,
    sent_files: usize,
    received_files: usize,
    pending_wire_ack: usize,
    manual_wire_ack: bool,
    pending_input: VecDeque<u8>,
    finished: bool,
}

impl ZmodemBridge {
    /// Consume backend output. Ordinary bytes are returned as `Terminal`;
    /// bytes following a detected ZMODEM marker are consumed by the protocol.
    pub fn ingest(&mut self, bytes: &[u8]) -> Vec<NativeZmodemAction> {
        if bytes.is_empty() {
            return Vec::new();
        }
        if self.finished {
            if self.pending_wire_ack != 0 {
                return vec![NativeZmodemAction::Terminal(bytes.to_vec())];
            }
            self.engine = None;
            self.finished = false;
            self.detector.clear();
        }
        if self.engine.is_some() {
            return self.feed_engine(bytes);
        }

        if self.detector.is_empty() && !bytes.contains(&DETECTION_MARKER[0]) {
            return vec![NativeZmodemAction::Terminal(bytes.to_vec())];
        }
        self.detector.extend_from_slice(bytes);
        if let Some(marker) = find_subslice(&self.detector, DETECTION_MARKER) {
            let mut actions = Vec::new();
            if marker > 0 {
                actions.push(NativeZmodemAction::Terminal(
                    self.detector[..marker].to_vec(),
                ));
            }
            let protocol = self.detector[marker..].to_vec();
            self.detector.clear();
            match Receiver::new() {
                Ok(receiver) => {
                    self.engine = Some(Engine::Receive(receiver));
                    actions.extend(self.feed_engine(&protocol));
                }
                Err(error) => actions.push(NativeZmodemAction::Error(error.to_string())),
            }
            return actions;
        }

        // Only a possible split marker must wait. Buffering unrelated bytes can
        // stall a terminal query while the peer waits for its answer.
        let retain = (1..=DETECTOR_TAIL.min(self.detector.len())).rev()
            .find(|&len| self.detector.ends_with(&DETECTION_MARKER[..len]))
            .unwrap_or(0);
        let mut terminal = std::mem::take(&mut self.detector);
        if retain != 0 {
            self.detector = terminal.split_off(terminal.len() - retain);
        }
        if terminal.is_empty() { Vec::new() } else { vec![NativeZmodemAction::Terminal(terminal)] }
    }

    /// Begin a local multi-file send. `sz` peer responses arrive through
    /// [`Self::ingest`], and wire output is returned as `WriteWire` actions.
    pub fn start_send<I, P>(&mut self, paths: I) -> Vec<NativeZmodemAction>
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        if self.finished {
            self.engine = None;
            self.finished = false;
            self.detector.clear();
            self.pending_input.clear();
            self.pending_offer = None;
            self.pending_wire_ack = 0;
            self.manual_wire_ack = false;
            self.send_files.clear();
            self.send_index = 0;
            self.sent_files = 0;
            self.received_files = 0;
        }
        if self.engine.is_some() {
            return vec![NativeZmodemAction::Error(
                "a ZMODEM session is already active".into(),
            )];
        }
        let mut files = Vec::new();
        for path in paths {
            let path = path.as_ref().to_path_buf();
            let metadata = match std::fs::metadata(&path) {
                Ok(metadata) if metadata.is_file() => metadata,
                Ok(_) => {
                    return vec![NativeZmodemAction::Error(format!(
                        "{} is not a file",
                        path.display()
                    ))]
                }
                Err(error) => {
                    return vec![NativeZmodemAction::Error(format!(
                        "{}: {error}",
                        path.display()
                    ))]
                }
            };
            let size = metadata.len();
            if size > u64::from(u32::MAX) {
                return vec![NativeZmodemAction::Error(format!(
                    "{} exceeds zmodem2's 4 GiB file limit",
                    path.display()
                ))];
            }
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            if name.is_empty() {
                return vec![NativeZmodemAction::Error("file has no usable name".into())];
            }
            files.push(SendFile { path, name, size });
        }
        if files.is_empty() {
            return Vec::new();
        }
        let mut sender = match Sender::new() {
            Ok(sender) => sender,
            Err(error) => return vec![NativeZmodemAction::Error(error.to_string())],
        };
        self.send_files = files;
        self.sent_files = 0;
        self.send_index = 0;
        let Some(file) = self.send_files.first() else {
            return vec![NativeZmodemAction::Error("no selected file".into())];
        };
        if let Err(error) = Self::start_file(file, &mut sender) {
            return vec![NativeZmodemAction::Error(error)];
        }
        self.engine = Some(Engine::Send(sender));
        self.drive()
    }

    /// Accept the currently offered remote file without replacing the chosen
    /// destination until the transfer completes successfully.
    pub fn accept_offer(&mut self, path: impl AsRef<Path>) -> Vec<NativeZmodemAction> {
        let Some(offer) = self.pending_offer.take() else {
            return vec![NativeZmodemAction::Error(
                "there is no pending ZMODEM file offer".into(),
            )];
        };
        match create_receive_file(path.as_ref(), offer.name.clone(), offer.size) {
            Ok(received) => {
                self.receive_file = Some(received);
                let mut actions = self.drive();
                actions.extend(self.feed_engine(&[]));
                actions
            }
            Err(error) => {
                self.pending_offer = Some(offer);
                vec![NativeZmodemAction::Error(format!(
                    "{}: {error}",
                    path.as_ref().display()
                ))]
            }
        }
    }

    /// Skip one offered file while keeping the ZMODEM batch alive.
    pub fn skip_offer(&mut self) -> Vec<NativeZmodemAction> {
        let Some(offer) = self.pending_offer.take() else {
            return vec![NativeZmodemAction::Error(
                "there is no pending ZMODEM file offer".into(),
            )];
        };
        let mut actions = Vec::new();
        // Receiver queued ZRPOS(0) when parsing the offer. Discard that queued
        // reply and replace it with the standard ZSKIP header, which asks the
        // sender to continue with the next file.
        if let Some(Engine::Receive(receiver)) = self.engine.as_mut() {
            if let Action::WriteWire(bytes) = receiver.poll() {
                let len = bytes.len();
                receiver.wire_written(len);
            }
        }
        let bytes = zskip_header();
        self.pending_wire_ack = bytes.len();
        self.manual_wire_ack = true;
        actions.push(NativeZmodemAction::WriteWire(bytes));
        actions.push(NativeZmodemAction::Progress {
            name: offer.name,
            transferred: 0,
            total: offer.size,
        });
        actions.extend(self.drive());
        actions
    }

    /// Call after `WriteWire` bytes were handed to `SessionManager::write_confirmed`.
    pub fn wire_written(&mut self, written: usize) -> Vec<NativeZmodemAction> {
        if written != self.pending_wire_ack {
            return vec![NativeZmodemAction::Error(format!(
                "ZMODEM wire acknowledgement mismatch: expected {}, got {written}",
                self.pending_wire_ack
            ))];
        }
        self.pending_wire_ack = 0;
        if !self.manual_wire_ack {
            if let Some(engine) = self.engine.as_mut() {
                match engine {
                    Engine::Receive(receiver) => receiver.wire_written(written),
                    Engine::Send(sender) => sender.wire_written(written),
                }
            }
        }
        self.manual_wire_ack = false;
        let mut actions = self.drive();
        actions.extend(self.feed_engine(&[]));
        actions
    }

    /// Abort after the transport failed to acknowledge a pending wire write.
    pub fn wire_failed(&mut self, message: impl Into<String>) -> Vec<NativeZmodemAction> {
        self.pending_wire_ack = 0;
        self.manual_wire_ack = false;
        self.fail(message.into())
    }

    /// Abort the active transfer and discard any pending local file state.
    pub fn cancel(&mut self) -> Vec<NativeZmodemAction> {
        let cleanup_error = self.discard_receive_file();
        self.pending_offer = None;
        self.send_files.clear();
        let result = match self.engine.as_mut() {
            Some(Engine::Receive(receiver)) => receiver.abort().map_err(|error| error.to_string()),
            Some(Engine::Send(sender)) => {
                sender.abort();
                Ok(())
            }
            None => {
                return cleanup_error
                    .into_iter()
                    .map(NativeZmodemAction::Error)
                    .collect();
            }
        };
        self.pending_input.clear();
        if let Err(error) = result {
            return self.fail(error);
        }
        let mut actions = self.drive();
        if let Some(error) = cleanup_error {
            actions.push(NativeZmodemAction::Error(error));
        }
        actions
    }
    pub fn is_active(&self) -> bool {
        self.engine.is_some() && !self.finished
    }

    /// Notify the protocol state machine that its response timer expired.
    pub fn timeout(&mut self) -> Vec<NativeZmodemAction> {
        if self.pending_wire_ack != 0 || self.finished {
            return Vec::new();
        }
        let result = match self.engine.as_mut() {
            Some(Engine::Receive(receiver)) => receiver.timeout(),
            Some(Engine::Send(sender)) => sender.timeout(),
            None => return Vec::new(),
        };
        if let Err(error) = result {
            return self.fail(error.to_string());
        }
        self.drive()
    }

    fn feed_engine(&mut self, bytes: &[u8]) -> Vec<NativeZmodemAction> {
        if self.pending_input.len().saturating_add(bytes.len()) > 64 * 1024 {
            return self
                .fail("ZMODEM input backlog exceeded 64 KiB while waiting for user action".into());
        }
        self.pending_input.extend(bytes);
        let mut actions = Vec::new();
        while !self.pending_input.is_empty()
            && self.pending_wire_ack == 0
            && self.pending_offer.is_none()
            && !self.finished
        {
            let input: Vec<u8> = match self.engine.as_ref() {
                Some(Engine::Receive(_)) => vec![self.pending_input.pop_front().unwrap()],
                Some(Engine::Send(_)) => self.pending_input.drain(..).collect(),
                None => break,
            };
            let result = match self.engine.as_mut() {
                Some(Engine::Receive(receiver)) => receiver.submit_wire(&input),
                Some(Engine::Send(sender)) => sender.submit_wire(&input),
                None => return actions,
            };
            let consumed = match result {
                Ok(consumed) => consumed,
                Err(error) => return self.fail(error.to_string()),
            };
            if consumed < input.len() {
                for byte in input[consumed..].iter().rev() {
                    self.pending_input.push_front(*byte);
                }
            }
            actions.extend(self.drive());
            if consumed == 0 && self.pending_wire_ack == 0 && self.pending_offer.is_none() {
                return self.fail("ZMODEM protocol made no progress on available input".into());
            }
        }
        actions
    }

    fn drive(&mut self) -> Vec<NativeZmodemAction> {
        let mut actions = Vec::new();
        if self.pending_wire_ack != 0 || self.pending_offer.is_some() || self.finished {
            return actions;
        }
        for _ in 0..128 {
            let action = match self.engine.as_mut() {
                Some(Engine::Receive(receiver)) => match receiver.poll() {
                    Action::WriteWire(bytes) => DriveAction::Wire(bytes.to_vec()),
                    Action::WriteFile(bytes) => DriveAction::ReceiveData(bytes.to_vec()),
                    Action::Event(Event::FileStarted(info)) => {
                        DriveAction::ReceiveEvent(OwnedEvent::FileStarted(
                            safe_name(info.name),
                            info.size.map(|size| u64::from(size.get())).unwrap_or(0),
                        ))
                    }
                    Action::Event(Event::FileCompleted) => {
                        DriveAction::ReceiveEvent(OwnedEvent::FileCompleted)
                    }
                    Action::Event(Event::SessionCompleted) => {
                        DriveAction::ReceiveEvent(OwnedEvent::SessionCompleted)
                    }
                    Action::Event(Event::Aborted) => DriveAction::ReceiveEvent(OwnedEvent::Aborted),
                    Action::Event(_) | Action::Idle | Action::ReadFile { .. } => DriveAction::Idle,
                    _ => DriveAction::Idle,
                },
                Some(Engine::Send(sender)) => match sender.poll() {
                    Action::WriteWire(bytes) => DriveAction::Wire(bytes.to_vec()),
                    Action::ReadFile { offset, max_len } => {
                        DriveAction::ReadFile(offset.get(), max_len)
                    }
                    Action::Event(Event::FileCompleted) => {
                        DriveAction::SendEvent(OwnedEvent::FileCompleted)
                    }
                    Action::Event(Event::SessionCompleted) => {
                        DriveAction::SendEvent(OwnedEvent::SessionCompleted)
                    }
                    Action::Event(Event::Aborted) => DriveAction::SendEvent(OwnedEvent::Aborted),
                    Action::Event(_) | Action::Idle | Action::WriteFile(_) => DriveAction::Idle,
                    _ => DriveAction::Idle,
                },
                None => return actions,
            };
            match action {
                DriveAction::Wire(bytes) => {
                    self.pending_wire_ack = bytes.len();
                    actions.push(NativeZmodemAction::WriteWire(bytes));
                    break;
                }
                DriveAction::ReceiveData(bytes) => {
                    let write_result = match self.receive_file.as_mut() {
                        Some(received) => {
                            match bytes
                                .chunks(FILE_CHUNK_SIZE)
                                .try_for_each(|chunk| received.file.write_all(chunk))
                            {
                                Ok(()) => {
                                    received.written += bytes.len() as u64;
                                    Ok(())
                                }
                                Err(error) => Err(error.to_string()),
                            }
                        }
                        None => Err("received file data before an offer was accepted".into()),
                    };
                    if let Err(error) = write_result {
                        return self.fail(error);
                    }
                    let (transferred, total, name) = self
                        .receive_file
                        .as_ref()
                        .map(|received| (received.written, received.total, received.name.clone()))
                        .unwrap();
                    let result = if let Some(Engine::Receive(receiver)) = self.engine.as_mut() {
                        receiver
                            .file_written(bytes.len())
                            .map_err(|error| error.to_string())
                    } else {
                        Ok(())
                    };
                    if let Err(error) = result {
                        return self.fail(error);
                    }
                    actions.push(NativeZmodemAction::Progress {
                        name,
                        transferred,
                        total,
                    });
                }
                DriveAction::ReceiveEvent(OwnedEvent::FileStarted(name, size)) => {
                    self.pending_offer = Some(PendingOffer {
                        name: name.clone(),
                        size,
                    });
                    actions.push(NativeZmodemAction::Offer { name, size });
                    break;
                }
                DriveAction::ReceiveEvent(OwnedEvent::FileCompleted) => {
                    if let Some(received) = self.receive_file.take() {
                        let ReceiveFile {
                            mut file,
                            partial_path,
                            destination,
                            ..
                        } = received;
                        let sync_result = file.flush().and_then(|()| file.sync_all());
                        drop(file);
                        if let Err(error) = sync_result {
                            let cleanup = remove_partial_file(&partial_path);
                            let message = cleanup.map_or_else(
                                || error.to_string(),
                                |cleanup| format!("{error}; {cleanup}"),
                            );
                            return self.fail(message);
                        }
                        if let Err(error) = replace_received_file(&partial_path, &destination) {
                            let cleanup = remove_partial_file(&partial_path);
                            let message = cleanup.map_or_else(
                                || error.to_string(),
                                |cleanup| format!("{error}; {cleanup}"),
                            );
                            return self.fail(message);
                        }
                    }
                    self.received_files += 1;
                }
                DriveAction::ReceiveEvent(OwnedEvent::SessionCompleted) => {
                    self.finished = true;
                    self.pending_input.clear();
                    actions.push(NativeZmodemAction::Finished {
                        files: self.received_files,
                    });
                }
                DriveAction::ReceiveEvent(OwnedEvent::Aborted) => {
                    let cleanup_error = self.discard_receive_file();
                    self.finished = true;
                    actions.push(NativeZmodemAction::Aborted {
                        files: self.received_files,
                    });
                    if let Some(error) = cleanup_error {
                        actions.push(NativeZmodemAction::Error(error));
                    }
                    break;
                }
                DriveAction::ReadFile(offset, max_len) => {
                    let Some(file) = self.send_files.get(self.send_index) else {
                        return self.fail("sender requested data without a selected file".into());
                    };
                    let path = file.path.clone();
                    let name = file.name.clone();
                    let total = file.size;
                    let mut source = match File::open(&path) {
                        Ok(source) => source,
                        Err(error) => return self.fail(error.to_string()),
                    };
                    if let Err(error) = source.seek(SeekFrom::Start(u64::from(offset))) {
                        return self.fail(error.to_string());
                    }
                    let mut buffer = vec![0; max_len.min(FILE_CHUNK_SIZE)];
                    let count = match source.read(&mut buffer) {
                        Ok(count) => count,
                        Err(error) => return self.fail(error.to_string()),
                    };
                    if count == 0 {
                        return self.fail(format!("{} ended before its advertised size", name));
                    }
                    buffer.truncate(count);
                    let result = if let Some(Engine::Send(sender)) = self.engine.as_mut() {
                        sender
                            .submit_file(&buffer)
                            .map_err(|error| error.to_string())
                    } else {
                        Ok(())
                    };
                    if let Err(error) = result {
                        return self.fail(error);
                    }
                    actions.push(NativeZmodemAction::Progress {
                        name,
                        transferred: u64::from(offset) + count as u64,
                        total,
                    });
                }
                DriveAction::SendEvent(OwnedEvent::FileCompleted) => {
                    self.sent_files += 1;
                    self.send_index += 1;
                    let next = self.send_index < self.send_files.len();
                    let next_file = self.send_files.get(self.send_index);
                    if let Some(Engine::Send(sender)) = self.engine.as_mut() {
                        if next {
                            let result = next_file
                                .ok_or_else(|| "no selected file".to_owned())
                                .and_then(|file| Self::start_file(file, sender));
                            if let Err(error) = result {
                                return self.fail(error);
                            }
                        } else if let Err(error) = sender.finish() {
                            return self.fail(error.to_string());
                        }
                    }
                }
                DriveAction::SendEvent(OwnedEvent::SessionCompleted) => {
                    self.finished = true;
                    self.pending_input.clear();
                    actions.push(NativeZmodemAction::Finished {
                        files: self.sent_files,
                    });
                }
                DriveAction::SendEvent(OwnedEvent::Aborted) => {
                    self.finished = true;
                    actions.push(NativeZmodemAction::Aborted {
                        files: self.sent_files,
                    });
                    break;
                }
                DriveAction::SendEvent(_) => {}
                DriveAction::Idle => break,
            }
        }
        actions
    }

    fn start_file(file: &SendFile, sender: &mut Sender) -> Result<(), String> {
        let size = u32::try_from(file.size)
            .map_err(|_| "file exceeds zmodem2's 4 GiB file limit".to_owned())?;
        sender
            .start_file(FileInfo::new(
                file.name.as_bytes(),
                Some(Position::new(size)),
            ))
            .map_err(|error| error.to_string())
    }

    fn discard_receive_file(&mut self) -> Option<String> {
        let received = self.receive_file.take()?;
        drop(received.file);
        remove_partial_file(&received.partial_path)
    }

    fn fail(&mut self, message: String) -> Vec<NativeZmodemAction> {
        if let Some(engine) = self.engine.as_mut() {
            match engine {
                Engine::Receive(receiver) => {
                    let _ = receiver.abort();
                }
                Engine::Send(sender) => {
                    let _ = sender.abort();
                }
            }
        }
        let cleanup_error = self.discard_receive_file();
        self.pending_offer = None;
        self.send_files.clear();
        self.pending_input.clear();
        self.pending_wire_ack = 0;
        self.manual_wire_ack = false;
        self.engine = None;
        self.finished = true;
        let message =
            cleanup_error.map_or(message.clone(), |cleanup| format!("{message}; {cleanup}"));
        vec![NativeZmodemAction::Error(message)]
    }
}

impl Drop for ZmodemBridge {
    fn drop(&mut self) {
        let _ = self.discard_receive_file();
    }
}

fn receive_sidecar_path(destination: &Path, kind: &str) -> std::io::Result<PathBuf> {
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = destination
        .file_name()
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "destination has no filename",
            )
        })?
        .to_string_lossy();
    let id = NEXT_RECEIVE_FILE_ID.fetch_add(1, Ordering::Relaxed);
    Ok(parent.join(format!(
        ".{name}.edgeterm-{kind}-{}-{id}",
        std::process::id()
    )))
}

fn create_receive_file(
    destination: &Path,
    name: String,
    total: u64,
) -> std::io::Result<ReceiveFile> {
    for _ in 0..32 {
        let partial_path = receive_sidecar_path(destination, "partial")?;
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&partial_path)
        {
            Ok(file) => {
                return Ok(ReceiveFile {
                    file,
                    partial_path,
                    destination: destination.to_path_buf(),
                    name,
                    written: 0,
                    total,
                })
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not allocate a unique partial file",
    ))
}

fn remove_partial_file(path: &Path) -> Option<String> {
    match fs::remove_file(path) {
        Ok(()) => None,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => Some(format!(
            "could not remove partial file {}: {error}",
            path.display()
        )),
    }
}

fn replace_received_file(partial: &Path, destination: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    if destination.exists() {
        let mut backup = None;
        for _ in 0..32 {
            let candidate = receive_sidecar_path(destination, "backup")?;
            if !candidate.exists() {
                match fs::rename(destination, &candidate) {
                    Ok(()) => {
                        backup = Some(candidate);
                        break;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error),
                }
            }
        }
        let backup = backup.ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "could not allocate a backup path for the existing destination",
            )
        })?;
        if let Err(error) = fs::rename(partial, destination) {
            if let Err(restore) = fs::rename(&backup, destination) {
                return Err(std::io::Error::new(
                    error.kind(),
                    format!(
                        "{error}; failed to restore {} from {}: {restore}",
                        destination.display(),
                        backup.display()
                    ),
                ));
            }
            return Err(error);
        }
        let _ = fs::remove_file(backup);
        return Ok(());
    }
    fs::rename(partial, destination)
}

#[derive(Debug)]
enum OwnedEvent {
    FileStarted(String, u64),
    FileCompleted,
    SessionCompleted,
    Aborted,
}

#[derive(Debug)]
enum DriveAction {
    Wire(Vec<u8>),
    ReceiveData(Vec<u8>),
    ReceiveEvent(OwnedEvent),
    ReadFile(u32, usize),
    SendEvent(OwnedEvent),
    Idle,
}

fn find_subslice(bytes: &[u8], needle: &[u8]) -> Option<usize> {
    bytes
        .windows(needle.len())
        .position(|window| window == needle)
}

fn safe_name(raw: &[u8]) -> String {
    let decoded = String::from_utf8_lossy(raw);
    let leaf = decoded.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut name: String = leaf
        .chars()
        .map(|ch| {
            if ch.is_control() || "<>:\"|?*".contains(ch) {
                '_'
            } else {
                ch
            }
        })
        .collect();
    while name.ends_with('.') || name.ends_with(' ') {
        name.pop();
    }
    if name.is_empty() || name == "." || name == ".." {
        "zmodem-download".into()
    } else if ["con", "prn", "aux", "nul"]
        .iter()
        .any(|reserved| name.eq_ignore_ascii_case(reserved))
    {
        format!("_{name}")
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detector_delivers_terminal_queries_before_a_split_marker() {
        let mut bridge = ZmodemBridge::default();
        assert!(matches!(bridge.ingest(b"\x1b[6n").as_slice(),
            [NativeZmodemAction::Terminal(bytes)] if bytes == b"\x1b[6n"));
        assert!(matches!(bridge.ingest(b"prompt*").as_slice(),
            [NativeZmodemAction::Terminal(bytes)] if bytes == b"prompt"));
        assert!(matches!(bridge.ingest(b"x").as_slice(),
            [NativeZmodemAction::Terminal(bytes)] if bytes == b"*x"));
        assert!(bridge.ingest(b"**\x18").is_empty());
        assert!(!bridge.ingest(b"B").iter().any(|action| matches!(action, NativeZmodemAction::Terminal(_))));
        assert!(bridge.is_active());
    }
}

fn zskip_header() -> Vec<u8> {
    // ZSKIP is frame type 5; ZMODEM hexadecimal headers carry five data bytes
    // followed by a big-endian CRC-16/XMODEM.
    let frame = [5u8, 0, 0, 0, 0];
    let crc = crc16_xmodem(&frame);
    let mut bytes = Vec::with_capacity(18);
    bytes.extend_from_slice(b"*\x18B");
    let bytes_to_encode = [
        frame[0],
        frame[1],
        frame[2],
        frame[3],
        frame[4],
        (crc >> 8) as u8,
        crc as u8,
    ];
    for byte in bytes_to_encode {
        bytes.push(hex_digit(byte >> 4));
        bytes.push(hex_digit(byte & 0x0f));
    }
    bytes.extend_from_slice(b"\r\n\x11");
    bytes
}

fn crc16_xmodem(bytes: &[u8]) -> u16 {
    let mut crc = 0u16;
    for byte in bytes {
        crc ^= u16::from(*byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn hex_digit(value: u8) -> u8 {
    match value {
        0..=9 => b'0' + value,
        _ => b'A' + value - 10,
    }
}
