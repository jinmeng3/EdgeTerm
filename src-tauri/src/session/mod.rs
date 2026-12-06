pub mod auth;
pub mod cwd;
pub mod encoding;
pub mod ftp;
pub mod local;
pub mod locale;
pub mod recording;
pub mod serial;
pub mod ssh;
pub mod telnet;
pub mod transfer;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use encoding_rs::Encoding;
use parking_lot::{Condvar, Mutex};
use serde::Serialize;
use tokio::sync::{mpsc, oneshot};

use self::recording::Recorder;
use self::transfer::CancelFlag;
use crate::error::{AppError, Result};
use crate::model::{AuthPrompt, DirListing, FileEntry, SessionInfo, SessionKind, SessionProfile};

/// Events produced by native session workers for the frontend.
#[derive(Debug)]
pub enum SessionEvent {
    Output {
        id: String,
        data: Vec<u8>,
    },
    State {
        id: String,
        state: String,
        message: Option<String>,
    },
    AuthPrompt(AuthPrompt),
}

/// Bytes of terminal output a session may leave waiting for the frontend.
///
/// The event channel is unbounded, so without this budget a session whose
/// output outruns the UI would grow the process without limit. Producers wait
/// here instead, which pushes the pressure back through the reader thread and,
/// for a pseudo terminal, through its pipe to the program that is writing.
const OUTPUT_BUDGET_TOTAL: usize = 32 * 1024 * 1024;
const OUTPUT_BUDGET_PER_SESSION: usize = 4 * 1024 * 1024;
/// A stalled frontend must not wedge a session forever: once this long passes,
/// the producer sends anyway and the budget is over until the UI catches up.
const OUTPUT_BUDGET_WAIT: Duration = Duration::from_secs(5);

/// Entries a folder transfer or copy may plan before moving any bytes.
///
/// These plans hold every file and folder in memory before the first byte
/// moves, so the plan itself is what would grow without bound on a huge tree.
/// Refuse one at the limit with a message instead of exhausting memory.
pub const PLAN_ENTRY_LIMIT: usize = 200_000;

#[derive(Default)]
struct OutputBudgetState {
    total: usize,
    sessions: HashMap<String, usize>,
}

/// Terminal output the frontend has been told about but has not consumed yet.
///
/// The sender reserves before queueing an output event and the frontend
/// releases it once the bytes have been handled, so `reserve` is what turns a
/// flood into backpressure.
pub struct OutputBudget {
    state: Mutex<OutputBudgetState>,
    room: Condvar,
}

impl OutputBudget {
    fn new() -> Self {
        Self {
            state: Mutex::new(OutputBudgetState::default()),
            room: Condvar::new(),
        }
    }

    /// Waits until `bytes` more output fits for `id`, then counts them as
    /// waiting. Blocks the calling producer thread, never the UI.
    pub fn reserve(&self, id: &str, bytes: usize) {
        let mut state = self.state.lock();
        let deadline = Instant::now() + OUTPUT_BUDGET_WAIT;
        while !Self::fits(&state, id, bytes) {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            self.room.wait_for(&mut state, deadline - now);
        }
        state.total = state.total.saturating_add(bytes);
        *state.sessions.entry(id.to_owned()).or_default() += bytes;
    }

    /// Called by the frontend once it has consumed `bytes` for `id`.
    pub fn release(&self, id: &str, bytes: usize) {
        let mut state = self.state.lock();
        state.total = state.total.saturating_sub(bytes);
        let empty = match state.sessions.get_mut(id) {
            Some(pending) => {
                *pending = pending.saturating_sub(bytes);
                *pending == 0
            }
            None => false,
        };
        if empty {
            state.sessions.remove(id);
        }
        drop(state);
        self.room.notify_all();
    }

    /// Bytes currently queued for the frontend; used by tests and diagnostics.
    #[cfg(test)]
    pub fn queued(&self) -> usize {
        self.state.lock().total
    }

    fn fits(state: &OutputBudgetState, id: &str, bytes: usize) -> bool {
        let total = state.total.saturating_add(bytes);
        let session = state
            .sessions
            .get(id)
            .copied()
            .unwrap_or_default()
            .saturating_add(bytes);
        total <= OUTPUT_BUDGET_TOTAL && session <= OUTPUT_BUDGET_PER_SESSION
    }
}

impl Default for OutputBudget {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone)]
pub struct SessionEventSender {
    sender: mpsc::UnboundedSender<SessionEvent>,
    budget: Arc<OutputBudget>,
    repaint: eframe::egui::Context,
}

impl SessionEventSender {
    /// Creates the event channel together with the handle the frontend needs
    /// to release output bytes as it drains them.
    pub fn channel(
        repaint: eframe::egui::Context,
    ) -> (
        Self,
        mpsc::UnboundedReceiver<SessionEvent>,
        Arc<OutputBudget>,
    ) {
        let (sender, receiver) = mpsc::unbounded_channel();
        let budget = Arc::new(OutputBudget::new());
        (
            Self {
                sender,
                budget: budget.clone(),
                repaint,
            },
            receiver,
            budget,
        )
    }

    /// Counts `bytes` as queued for `id`, waiting while the budget is full.
    pub fn reserve_output(&self, id: &str, bytes: usize) {
        self.budget.reserve(id, bytes);
    }

    /// Returns queued bytes the channel never delivered.
    pub fn release_output(&self, id: &str, bytes: usize) {
        self.budget.release(id, bytes);
    }

    pub fn send(&self, event: SessionEvent) -> std::result::Result<(), mpsc::error::SendError<SessionEvent>> {
        let result = self.sender.send(event);
        if result.is_ok() {
            self.repaint.request_repaint();
        }
        result
    }
}
pub type TransferProgressSender = mpsc::UnboundedSender<TransferProgress>;
pub enum SftpRequest {
    Home,
    List {
        path: String,
    },
    DirectorySizes { path: String },
    Mkdir {
        path: String,
    },
    /// Creates an empty file, refusing to touch one that already exists.
    CreateFile {
        path: String,
    },
    Remove {
        path: String,
        is_dir: bool,
    },
    Rename {
        from: String,
        to: String,
    },
    Download {
        remote: String,
        local: String,
        progress: TransferProgressSender,
        /// Raised by `cancel_transfer` and polled between chunks; a copy
        /// that stops on it leaves no half-written file behind.
        cancel: CancelFlag,
    },
    DownloadDirectory {
        remote: String,
        local: String,
        progress: TransferProgressSender,
        cancel: CancelFlag,
    },
    Upload {
        local: String,
        remote: String,
        progress: TransferProgressSender,
        cancel: CancelFlag,
    },
    UploadDirectory {
        local: String,
        remote: String,
        progress: TransferProgressSender,
        cancel: CancelFlag,
    },
}

#[derive(Debug)]
pub enum SftpResponse {
    Listing(DirListing),
    DirectorySizes(HashMap<String, u64>),
    Path(String),
    Done,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferProgress {
    pub transferred: u64,
    pub total: u64,
}

pub enum SessionCommand {
    Write(Vec<u8>),
    /// Binary protocol data that needs transport-level backpressure. The
    /// owner resolves `reply` only after the bytes have actually been written
    /// to the PTY, SSH channel, or serial port.
    WriteConfirmed {
        data: Vec<u8>,
        reply: oneshot::Sender<Result<()>>,
    },
    Resize {
        cols: u16,
        rows: u16,
    },
    Sftp {
        request: SftpRequest,
        reply: oneshot::Sender<Result<SftpResponse>>,
    },
    /// The working directory of the shell's foreground job, for the Filer.
    /// Local sessions ask the OS, SSH sessions ask the server; see `cwd`.
    QueryCwd {
        reply: oneshot::Sender<Result<String>>,
    },
    Close,
}

pub struct SessionHandle {
    pub info: SessionInfo,
    pub tx: mpsc::UnboundedSender<SessionCommand>,
    /// What the session's bytes are in; keyboard text is encoded to it by
    /// `write_text` (see `encoding`).
    pub encoding: &'static Encoding,
    /// Serial sessions use a blocking owner thread. Joining it during close
    /// guarantees that the OS device handle is gone before the command returns.
    pub owner_thread: Option<std::thread::JoinHandle<()>>,
}

#[derive(Default)]
pub struct SessionManager {
    sessions: Mutex<HashMap<String, SessionHandle>>,
}

impl SessionManager {
    pub fn insert(&self, handle: SessionHandle) {
        self.sessions.lock().insert(handle.info.id.clone(), handle);
    }

    pub fn remove(&self, id: &str) -> Option<SessionHandle> {
        self.sessions.lock().remove(id)
    }

    pub fn send(&self, id: &str, cmd: SessionCommand) -> Result<()> {
        let guard = self.sessions.lock();
        Self::dispatch(Self::handle(&guard, id)?, cmd)
    }

    /// Keyboard and paste text, encoded the way the session expects it.
    pub fn write_text(&self, id: &str, text: &str) -> Result<()> {
        let guard = self.sessions.lock();
        let handle = Self::handle(&guard, id)?;
        let bytes = encoding::encode_input(handle.encoding, text);
        Self::dispatch(handle, SessionCommand::Write(bytes))
    }

    fn handle<'a>(
        guard: &'a HashMap<String, SessionHandle>,
        id: &str,
    ) -> Result<&'a SessionHandle> {
        guard
            .get(id)
            .ok_or_else(|| AppError::new(format!("session {id} is not open")))
    }

    fn dispatch(handle: &SessionHandle, cmd: SessionCommand) -> Result<()> {
        handle
            .tx
            .send(cmd)
            .map_err(|_| AppError::new(format!("session {} has terminated", handle.info.id)))
    }

    /// Sends one bounded binary chunk and waits until the owning session has
    /// actually written it. Unlike the ordinary keyboard-input path, this
    /// applies backpressure so a large protocol transfer cannot accumulate in
    /// the unbounded command channel.
    pub async fn write_confirmed(&self, id: &str, data: Vec<u8>) -> Result<()> {
        let (reply, response) = oneshot::channel();
        self.send(id, SessionCommand::WriteConfirmed { data, reply })?;
        response
            .await
            .map_err(|_| AppError::new(format!("session {id} closed before writing binary data")))?
    }

    /// Round-trips an SFTP request through the owning session task.
    pub async fn sftp(&self, id: &str, request: SftpRequest) -> Result<SftpResponse> {
        let (reply, rx) = oneshot::channel();
        self.send(id, SessionCommand::Sftp { request, reply })?;
        rx.await
            .map_err(|_| AppError::new("session closed before the request completed"))?
    }

    /// Round-trips a working-directory query through the owning session.
    pub async fn query_cwd(&self, id: &str) -> Result<String> {
        let (reply, rx) = oneshot::channel();
        self.send(id, SessionCommand::QueryCwd { reply })?;
        rx.await
            .map_err(|_| AppError::new("session closed before the request completed"))?
    }
}

// --- events -----------------------------------------------------------------

/// Reports a change the session went through on its own: it came up, or the
/// peer / device / shell ended it. A close the frontend requested through
/// `close_session` is deliberately *not* reported: the frontend records that
/// state itself when the command returns, and it may reconnect under the
/// same session id right away, so a late "closed" from the old session would
/// otherwise be taken for the new one going down.
pub fn emit_state(events: &SessionEventSender, id: &str, state: &str, message: Option<String>) {
    let _ = events.send(SessionEvent::State {
        id: id.to_string(),
        state: state.to_string(),
        message,
    });
}

/// Coalesces small writes so a flood of output does not turn into a flood of
/// IPC messages. Callers must `flush` whenever their read loop goes idle.
/// Every byte pushed also goes to the session's recording, when the profile
/// asked for one (see `recording`); dropping the pump ends the recording.
pub struct OutputPump {
    events: SessionEventSender,
    id: String,
    buf: Vec<u8>,
    recorder: Option<Recorder>,
}

impl OutputPump {
    const MAX: usize = 64 * 1024;

    pub fn new(events: SessionEventSender, id: String, recorder: Option<Recorder>) -> Self {
        Self {
            events,
            id,
            buf: Vec::with_capacity(8192),
            recorder,
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        if let Some(recorder) = &self.recorder {
            recorder.write(bytes);
        }
        self.buf.extend_from_slice(bytes);
        if self.buf.len() >= Self::MAX {
            self.flush();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn flush(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        let data = std::mem::replace(&mut self.buf, Vec::with_capacity(8192));
        let len = data.len();
        // Wait for room before queueing: this is the backpressure that keeps a
        // flooding program from growing the channel without limit.
        self.events.reserve_output(&self.id, len);
        if self
            .events
            .send(SessionEvent::Output {
                id: self.id.clone(),
                data,
            })
            .is_err()
        {
            // The frontend is gone, so nothing will ever release these bytes.
            self.events.release_output(&self.id, len);
        }
    }
}

// --- helpers shared by the backends ----------------------------------------

/// Answers the request-reply commands a backend cannot serve, so the caller
/// gets an error instead of a dropped reply channel.
pub fn reject_unsupported(cmd: SessionCommand, kind: SessionKind) {
    match cmd {
        SessionCommand::Sftp { reply, .. } => {
            let _ = reply.send(Err(AppError::new(format!(
                "{:?} sessions have no remote filesystem",
                kind
            ))));
        }
        SessionCommand::QueryCwd { reply } => {
            let _ = reply.send(Err(AppError::new(format!(
                "{:?} sessions have no shell working directory",
                kind
            ))));
        }
        SessionCommand::WriteConfirmed { reply, .. } => {
            let _ = reply.send(Err(AppError::new(format!(
                "{:?} session does not accept binary terminal data",
                kind
            ))));
        }
        _ => {}
    }
}

/// Normalises a possibly-relative remote path into an absolute one.
pub fn join_remote(base: &str, name: &str) -> String {
    if name.starts_with('/') {
        return name.to_string();
    }
    if base.is_empty() || base == "/" {
        format!("/{name}")
    } else if base.ends_with('/') {
        format!("{base}{name}")
    } else {
        format!("{base}/{name}")
    }
}

pub fn sort_entries(entries: &mut [FileEntry]) {
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

pub fn make_info(id: &str, profile: &SessionProfile) -> SessionInfo {
    SessionInfo {
        id: id.to_string(),
        profile_id: if profile.id.is_empty() {
            None
        } else {
            Some(profile.id.clone())
        },
        name: profile.name.clone(),
        kind: profile.kind,
        protocol: profile.protocol().to_string(),
        address: profile.address(),
        color: profile.color.clone(),
        supports_remote_files: matches!(
            profile.kind,
            SessionKind::Ssh | SessionKind::Ftp | SessionKind::Sftp
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[tokio::test]
    async fn confirmed_binary_write_waits_for_the_session_owner() {
        let manager = Arc::new(SessionManager::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        manager.insert(SessionHandle {
            info: SessionInfo {
                id: "confirmed-write".into(),
                profile_id: None,
                name: "test".into(),
                kind: SessionKind::Ssh,
                protocol: "ssh".into(),
                address: "example.test:22".into(),
                color: None,
                supports_remote_files: true,
            },
            tx,
            encoding: encoding_rs::UTF_8,
            owner_thread: None,
        });

        let write_task = tokio::spawn({
            let manager = manager.clone();
            async move {
                manager
                    .write_confirmed("confirmed-write", vec![1, 2, 3, 4])
                    .await
            }
        });

        let command = rx.recv().await.expect("write command");
        let SessionCommand::WriteConfirmed { data, reply } = command else {
            panic!("expected a confirmed write command");
        };
        assert_eq!(data, vec![1, 2, 3, 4]);
        assert!(
            !write_task.is_finished(),
            "the caller must remain blocked until the owner finishes writing"
        );

        reply.send(Ok(())).expect("acknowledge write");
        write_task
            .await
            .expect("write task should not panic")
            .expect("confirmed write should succeed");
    }

    #[tokio::test]
    async fn text_is_encoded_for_the_session_it_goes_to() {
        let manager = SessionManager::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        manager.insert(SessionHandle {
            info: SessionInfo {
                id: "gbk".into(),
                profile_id: None,
                name: "test".into(),
                kind: SessionKind::Ssh,
                protocol: "ssh".into(),
                address: "example.test:22".into(),
                color: None,
                supports_remote_files: true,
            },
            tx,
            encoding: encoding_rs::GBK,
            owner_thread: None,
        });

        manager.write_text("gbk", "ls 你好\r").expect("write");
        let SessionCommand::Write(bytes) = rx.recv().await.expect("write command") else {
            panic!("expected a plain write");
        };
        assert_eq!(bytes, b"ls \xc4\xe3\xba\xc3\r".to_vec());

        assert!(manager.write_text("missing", "x").is_err());
    }

    #[test]
    fn output_budget_holds_a_flooding_producer_until_the_frontend_drains() {
        let budget = Arc::new(OutputBudget::new());
        budget.reserve("flood", OUTPUT_BUDGET_PER_SESSION);
        let producer = {
            let budget = budget.clone();
            std::thread::spawn(move || {
                budget.reserve("flood", 1);
                budget.release("flood", 1);
            })
        };
        // The session is at its limit, so the producer must still be waiting.
        std::thread::sleep(Duration::from_millis(80));
        assert!(!producer.is_finished());
        budget.release("flood", OUTPUT_BUDGET_PER_SESSION);
        producer.join().expect("producer finishes once drained");
    }

    #[test]
    fn output_pump_stays_accounted_while_the_frontend_drains_a_flood() {
        let (events, mut receiver, budget) =
            SessionEventSender::channel(eframe::egui::Context::default());
        let consumer_budget = budget.clone();
        let consumer = std::thread::spawn(move || {
            let mut bytes = 0_usize;
            while let Some(event) = receiver.blocking_recv() {
                if let SessionEvent::Output { id, data } = event {
                    bytes = bytes.saturating_add(data.len());
                    // The frontend releases a block once it has consumed it.
                    consumer_budget.release(&id, data.len());
                }
            }
            bytes
        });

        let chunk = vec![b'x'; 8 * 1024];
        let chunks = OUTPUT_BUDGET_PER_SESSION / chunk.len() * 4;
        let mut pump = OutputPump::new(events, "flood".to_string(), None);
        for _ in 0..chunks {
            pump.push(&chunk);
        }
        pump.flush();
        drop(pump);

        let received = consumer.join().expect("consumer finishes");
        assert_eq!(received, chunk.len() * chunks);
        assert_eq!(budget.queued(), 0);
    }
}
