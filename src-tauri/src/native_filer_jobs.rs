use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc as tokio_mpsc;

use crate::error::{AppError, Result};
use crate::fs_local;
use crate::native_file_service::{self as files, TransferDirection};
use crate::native_filer::{FilerTransfer, TransferKind, TransferStatus};
use crate::remote_edit::RemoteEditEvent;
use crate::session::transfer::{CancelFlag, TRANSFER_CANCELLED};
use crate::session::{TransferProgress, TransferProgressSender};

use super::{Connection, FileOpener, FilerAuxResult, FilerOperation, NativeApp};

const COMPLETE_TIME: Duration = Duration::from_millis(1800);
const ERROR_TIME: Duration = Duration::from_secs(3);
const RATE_WINDOW: Duration = Duration::from_secs(1);
const RATE_SAMPLE: Duration = Duration::from_millis(250);

#[derive(Default)]
struct SourceActivity {
    working: Option<u64>,
    refresh_pending: bool,
    feedback: Option<Feedback>,
    transfer: Option<Transfer>,
}

impl SourceActivity {
    fn busy(&self) -> bool {
        self.working.is_some() || self.transfer.as_ref().is_some_and(|transfer| {
            transfer.view.kind != TransferKind::Sync && transfer.view.status == TransferStatus::Running
        })
    }
}

enum Feedback {
    Error(String),
    CopySkipped { skipped: usize, total: usize },
}

impl Feedback {
    fn text(&self, chinese: bool) -> Cow<'_, str> {
        match self {
            Self::Error(error) => error.as_str().into(),
            Self::CopySkipped { skipped, total } if skipped == total => {
                if chinese { "项目已在此文件夹中" } else { "Already in this folder" }.into()
            }
            Self::CopySkipped { skipped, total } => {
                if chinese { format!("{total} 个项目中有 {skipped} 个已在此文件夹中") }
                else { format!("{skipped} of {total} items were already in this folder") }.into()
            }
        }
    }
}

struct Transfer {
    id: u64,
    view: FilerTransfer,
    cancel: Option<CancelFlag>,
    expires_at: Option<Instant>,
    samples: VecDeque<(Instant, u64)>,
    sync_path: Option<String>,
}

impl Transfer {
    fn new(id: u64, kind: TransferKind, name: String, cancel: Option<CancelFlag>) -> Self {
        Self {
            id,
            view: FilerTransfer {
                kind, name, transferred: 0, total: 0, bytes_per_second: 0,
                status: TransferStatus::Running,
                cancellable: cancel.is_some(),
            },
            cancel,
            expires_at: None,
            samples: VecDeque::from([(Instant::now(), 0)]),
            sync_path: None,
        }
    }

    fn progress(&mut self, progress: TransferProgress, at: Instant) {
        if progress.transferred < self.view.transferred {
            self.samples.clear();
        }
        self.view.transferred = progress.transferred;
        self.view.total = progress.total;
        if self.samples.back().is_none_or(|&(last, bytes)| {
            bytes != progress.transferred || at.saturating_duration_since(last) >= RATE_SAMPLE
        }) {
            self.samples.push_back((at, progress.transferred));
        }
        while self.samples.len() > 2 && at.saturating_duration_since(self.samples[1].0) >= RATE_WINDOW {
            self.samples.pop_front();
        }
        self.view.bytes_per_second = self.samples.front().map_or(0, |&(first, start)| {
            let seconds = at.saturating_duration_since(first).as_secs_f64();
            if seconds > 0.0 { ((progress.transferred - start) as f64 / seconds) as u64 } else { 0 }
        });
    }

    fn finish(&mut self, status: TransferStatus, now: Instant) {
        self.view.status = status;
        if status == TransferStatus::Complete && self.view.total > 0 {
            self.view.transferred = self.view.total;
        }
        self.cancel = None;
        self.samples.clear();
        self.expires_at = Some(now + if status == TransferStatus::Error { ERROR_TIME } else { COMPLETE_TIME });
    }
}

#[derive(Default)]
struct Activities {
    sources: HashMap<String, SourceActivity>,
    next_id: u64,
}

impl Activities {
    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn source(&mut self, source: &str) -> &mut SourceActivity {
        self.sources.entry(source.to_owned()).or_default()
    }

    fn current(&mut self, source: &str, id: u64) -> Option<&mut Transfer> {
        self.sources.get_mut(source)?.transfer.as_mut()
            .filter(|transfer| transfer.id == id && transfer.view.status == TransferStatus::Running)
    }

    fn finish(&mut self, source: &str, id: u64, outcome: Result<()>, now: Instant) -> Option<TransferStatus> {
        let transfer = self.current(source, id)?;
        let status = match &outcome {
            Ok(()) => TransferStatus::Complete,
            Err(error) if error.0 == TRANSFER_CANCELLED => TransferStatus::Cancelled,
            Err(_) => TransferStatus::Error,
        };
        transfer.finish(status, now);
        if status == TransferStatus::Error {
            self.source(source).feedback = outcome.err().map(|error| Feedback::Error(error.to_string()));
        }
        Some(status)
    }

    fn cancel(&mut self, source: &str, kind: Option<TransferKind>, now: Instant) {
        let Some(transfer) = self.sources.get_mut(source).and_then(|source| source.transfer.as_mut()) else { return; };
        if kind.is_some_and(|kind| transfer.view.kind != kind) { return; }
        if let Some(cancel) = transfer.cancel.as_ref() {
            cancel.cancel();
            transfer.finish(TransferStatus::Cancelled, now);
        }
    }

    fn clear(&mut self, source: &str) {
        self.cancel(source, None, Instant::now());
        self.sources.remove(source);
    }

    fn expire(&mut self, now: Instant) {
        self.sources.retain(|_, source| {
            if source.transfer.as_ref().and_then(|transfer| transfer.expires_at).is_some_and(|at| now >= at) {
                source.transfer = None;
            }
            source.working.is_some() || source.refresh_pending || source.feedback.is_some() || source.transfer.is_some()
        });
    }
}

enum JobEvent {
    Name(String, Instant),
    Progress(TransferProgress, Instant),
    TransferDone { result: Result<TransferOutput>, refresh: bool },
    WorkDone(Result<()>),
}

#[derive(Default)]
struct TransferOutput {
    skipped: Option<(usize, usize)>,
    staged: Option<(PathBuf, bool)>,
}

struct JobMessage {
    source: Arc<str>,
    id: u64,
    event: JobEvent,
}

struct Job {
    source: Arc<str>,
    id: u64,
    tx: Sender<JobMessage>,
}

impl Job {
    fn send(&self, event: JobEvent) {
        let message = JobMessage { source: self.source.clone(), id: self.id, event };
        if let Err(error) = self.tx.send(message) {
            if let JobEvent::TransferDone { result: Ok(output), .. } = error.0.event {
                if let Some((path, _)) = output.staged { remove_staged(&path); }
            }
        }
    }

    fn finish(&self, result: Result<TransferOutput>, refresh: bool) {
        self.send(JobEvent::TransferDone { result, refresh });
    }

    fn set_name(&self, name: String) {
        self.send(JobEvent::Name(name, Instant::now()));
    }

    async fn with_progress<T, F>(&self, run: impl FnOnce(TransferProgressSender) -> F) -> Result<T>
    where F: Future<Output = Result<T>>,
    {
        let (tx, mut rx) = tokio_mpsc::unbounded_channel();
        let mut run = std::pin::pin!(run(tx));
        loop {
            tokio::select! {
                progress = rx.recv() => match progress {
                    Some(progress) => self.send(JobEvent::Progress(progress, Instant::now())),
                    None => return run.await,
                },
                result = &mut run => {
                    while let Ok(progress) = rx.try_recv() {
                        self.send(JobEvent::Progress(progress, Instant::now()));
                    }
                    return result;
                }
            }
        }
    }
}

pub(super) struct FilerJobs {
    activities: Activities,
    tx: Sender<JobMessage>,
    rx: Receiver<JobMessage>,
}

impl Default for FilerJobs {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { activities: Activities::default(), tx, rx }
    }
}

impl FilerJobs {
    fn job(&self, source: &str, id: u64) -> Job {
        Job { source: source.into(), id, tx: self.tx.clone() }
    }

    fn begin(&mut self, source: &str, kind: TransferKind, name: String, cancellable: bool) -> Option<(Job, CancelFlag)> {
        if self.busy(source) { return None; }
        let id = self.activities.next_id();
        let cancel = CancelFlag::default();
        let activity = self.activities.source(source);
        activity.feedback = None;
        activity.transfer = Some(Transfer::new(id, kind, name, cancellable.then(|| cancel.clone())));
        Some((self.job(source, id), cancel))
    }

    pub(super) fn busy(&self, source: &str) -> bool {
        self.activities.sources.get(source).is_some_and(SourceActivity::busy)
    }

    pub(super) fn working(&self, source: &str) -> bool {
        self.activities.sources.get(source).is_some_and(|activity| activity.working.is_some())
    }

    pub(super) fn feedback(&self, source: &str, chinese: bool) -> Option<Cow<'_, str>> {
        self.activities.sources.get(source)?.feedback.as_ref().map(|feedback| feedback.text(chinese))
    }

    pub(super) fn transfer(&self, source: &str) -> Option<&FilerTransfer> {
        Some(&self.activities.sources.get(source)?.transfer.as_ref()?.view)
    }

    pub(super) fn error(&mut self, source: &str, error: impl Into<String>) {
        self.activities.source(source).feedback = Some(Feedback::Error(error.into()));
    }

    pub(super) fn clear_error(&mut self, source: &str) {
        if let Some(activity) = self.activities.sources.get_mut(source) { activity.feedback = None; }
    }

    pub(super) fn clear(&mut self, source: &str) {
        self.activities.clear(source);
    }

    pub(super) fn cancel(&mut self, source: &str) {
        self.activities.cancel(source, None, Instant::now());
    }

    pub(super) fn cancel_stage(&mut self, source: &str) {
        self.activities.cancel(source, Some(TransferKind::Stage), Instant::now());
    }

    pub(super) fn remote_edit(&mut self, event: RemoteEditEvent) {
        let RemoteEditEvent { session_id, remote_path, name, status, message } = event;
        if status == "uploading" {
            if self.transfer(&session_id).is_some_and(|transfer| {
                transfer.kind != TransferKind::Sync && transfer.status == TransferStatus::Running
            }) { return; }
            let id = self.activities.next_id();
            let mut transfer = Transfer::new(id, TransferKind::Sync, name, None);
            transfer.sync_path = Some(remote_path);
            self.activities.source(&session_id).transfer = Some(transfer);
            return;
        }
        let id = self.activities.sources.get(&session_id).and_then(|source| source.transfer.as_ref())
            .filter(|transfer| transfer.view.status == TransferStatus::Running
                && transfer.sync_path.as_deref() == Some(remote_path.as_str()))
            .map(|transfer| transfer.id);
        let now = Instant::now();
        if status == "synced" {
            if let Some(id) = id { self.activities.finish(&session_id, id, Ok(()), now); }
        } else {
            let message = message.as_deref().unwrap_or(if status == "kept" { "local copy kept" } else { "sync failed" });
            let error = format!("{name}: {message}");
            if let Some(id) = id { self.activities.finish(&session_id, id, Err(AppError::new(error)), now); }
            else { self.error(&session_id, error); }
        }
    }
}

fn remote_name(path: &str) -> &str {
    path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path)
}

fn batch_name(name: &str, index: usize, count: usize) -> String {
    if count > 1 { format!("{name} ({}/{count})", index + 1) } else { name.to_owned() }
}

fn item_error(name: &str, error: AppError) -> AppError {
    if error.0 == TRANSFER_CANCELLED { error } else { AppError::new(format!("{name}: {error}")) }
}

fn remove_staged(path: &std::path::Path) {
    if let Err(error) = fs_local::remove_drag_staging(path) {
        eprintln!("EdgeTerm: could not remove drag staging: {error}");
    }
}

impl NativeApp {
    pub(super) fn run_filer_operation(&mut self, operation: FilerOperation) {
        let target = self.filer_target.clone();
        let source = target.as_deref().unwrap_or_default();
        if self.filer_jobs.busy(source) { return; }
        let id = self.filer_jobs.activities.next_id();
        let activity = self.filer_jobs.activities.source(source);
        activity.working = Some(id);
        activity.feedback = None;
        let job = self.filer_jobs.job(source, id);
        let state = self.state.clone();
        self.runtime.spawn(async move {
            let result = match operation {
                FilerOperation::CreateFile(path) => files::create_file(&state, target.as_deref(), &path).await,
                FilerOperation::CreateFolder(path) => files::create_folder(&state, target.as_deref(), &path).await,
                FilerOperation::Rename(from, to) => files::rename(&state, target.as_deref(), &from, &to).await,
                FilerOperation::Remove(path, is_dir) => files::remove(&state, target.as_deref(), &path, is_dir).await,
            };
            job.send(JobEvent::WorkDone(result));
        });
    }

    pub(super) fn start_remote_transfer(&mut self, session_id: String, direction: TransferDirection, entries: Vec<(String, String, bool)>) {
        let Some((_, first, _)) = entries.first() else { return; };
        if !self.terminals.get(&session_id).is_some_and(|terminal| terminal.connection == Connection::Connected) { return; }
        let upload = matches!(direction, TransferDirection::Upload);
        let kind = if upload { TransferKind::Upload } else { TransferKind::Download };
        let count = entries.len();
        let numbered = if upload { 1 } else { count };
        let Some((job, cancel)) = self.filer_jobs.begin(&session_id, kind, batch_name(remote_name(first), 0, numbered), true) else { return; };
        let state = self.state.clone();
        self.runtime.spawn(async move {
            let result = async {
                for (index, (local, remote, is_dir)) in entries.into_iter().enumerate() {
                    cancel.check()?;
                    let name = remote_name(&remote).to_owned();
                    if index > 0 { job.set_name(batch_name(&name, index, numbered)); }
                    job.with_progress(|progress| files::transfer_one(&state, &session_id, direction, local, remote, is_dir, progress, cancel.clone()))
                        .await.map_err(|error| if numbered > 1 { item_error(&name, error) } else { error })?;
                }
                Ok(TransferOutput::default())
            }.await;
            job.finish(result, upload);
        });
    }

    pub(super) fn start_local_copy(&mut self, sources: Vec<PathBuf>, destination: String) {
        let Some(first) = sources.first() else { return; };
        let count = sources.len();
        let name = first.file_name().unwrap_or_default().to_string_lossy();
        let Some((job, cancel)) = self.filer_jobs.begin("", TransferKind::Copy, name.into_owned(), false) else { return; };
        self.runtime.spawn(async move {
            let result = async {
                let mut skipped = 0;
                for (index, source) in sources.into_iter().enumerate() {
                    if index > 0 {
                        job.set_name(source.file_name().unwrap_or_default().to_string_lossy().into_owned());
                    }
                    let destination = destination.clone();
                    let cancel = cancel.clone();
                    let summary = job.with_progress(|progress| async move {
                        tokio::task::spawn_blocking(move || fs_local::copy_into_cancellable(
                            &source.to_string_lossy(), &destination, &progress, &cancel,
                        )).await.map_err(|error| AppError::new(error.to_string()))?
                    }).await?;
                    if summary.files == 0 && summary.skipped > 0 { skipped += 1; }
                }
                Ok(TransferOutput {
                    skipped: (skipped > 0).then_some((skipped, count)),
                    ..Default::default()
                })
            }.await;
            job.finish(result, true);
        });
    }

    pub(super) fn open_remote_file(&mut self, session_id: String, remote_path: String, opener: FileOpener) {
        let name = remote_name(&remote_path).to_owned();
        let local_path = match self.state.remote_edits.local_path(&session_id, &remote_path, &name) {
            Ok(path) => path,
            Err(error) => {
                self.filer_jobs.error(&session_id, error.to_string());
                return;
            }
        };
        let Some((job, cancel)) = self.filer_jobs.begin(&session_id, TransferKind::Download, name.clone(), true) else { return; };
        let state = self.state.clone();
        let events = self.remote_edit_tx.clone();
        let runtime = self.runtime.handle().clone();
        let aux = self.filer_aux_tx.clone();
        self.runtime.spawn(async move {
            let result = async {
                let local = local_path.to_string_lossy().into_owned();
                job.with_progress(|progress| files::transfer_one(&state, &session_id, TransferDirection::Download,
                    local, remote_path.clone(), false, progress, cancel.clone())).await?;
                cancel.check()?;
                state.remote_edits.watch(runtime, state.clone(), events, session_id, local_path.clone(), remote_path)?;
                opener.open(&local_path).map_err(|error| AppError::new(format!("{}: {error}", local_path.display())))?;
                if let FileOpener::Application(application) = opener {
                    let _ = aux.send(FilerAuxResult::OpenedWith(application));
                }
                Ok(TransferOutput::default())
            }.await.map_err(|error| item_error(&name, error));
            job.finish(result, false);
        });
    }

    pub(super) fn start_remote_drag_download(&mut self, session_id: String, remote_path: String, local_path: PathBuf, is_dir: bool) {
        let name = remote_name(&remote_path).to_owned();
        let Some((job, cancel)) = self.filer_jobs.begin(&session_id, TransferKind::Stage, name.clone(), true) else {
            remove_staged(&local_path);
            return;
        };
        let state = self.state.clone();
        self.runtime.spawn(async move {
            let local = local_path.to_string_lossy().into_owned();
            let result = job.with_progress(|progress| files::transfer_one(&state, &session_id, TransferDirection::Download,
                local, remote_path, is_dir, progress, cancel)).await;
            if result.is_err() { remove_staged(&local_path); }
            job.finish(result.map(|()| TransferOutput {
                staged: Some((local_path, is_dir)), ..Default::default()
            }).map_err(|error| item_error(&name, error)), false);
        });
    }

    pub(super) fn start_remote_promise_write(&mut self, drag_id: String, token: String, destination: PathBuf) {
        let Some(source) = self.remote_drag_sources.get(&drag_id) else {
            crate::native_drag::finish_remote_file_drag(&token, Some("Remote drag source is no longer available".into()));
            return;
        };
        let (session_id, remote_path, is_dir) = (source.session_id.clone(), source.remote_path.clone(), source.is_dir);
        if !self.terminals.get(&session_id).is_some_and(|terminal| terminal.connection == Connection::Connected) {
            self.finish_filer_promise(&drag_id, &token, Some("Remote drag source is no longer connected".into()));
            return;
        }
        let name = remote_name(&remote_path).to_owned();
        let Some((job, cancel)) = self.filer_jobs.begin(&session_id, TransferKind::Download, name.clone(), true) else {
            self.finish_filer_promise(&drag_id, &token, Some("Another file operation is running".into()));
            return;
        };
        let state = self.state.clone();
        let sender = self.remote_drag_done_tx.clone();
        self.runtime.spawn(async move {
            let local = destination.to_string_lossy().into_owned();
            let result = job.with_progress(|progress| files::transfer_one(&state, &session_id, TransferDirection::Download,
                local, remote_path, is_dir, progress, cancel)).await;
            let error = result.as_ref().err().map(ToString::to_string);
            job.finish(result.map(|()| TransferOutput::default()).map_err(|error| item_error(&name, error)), false);
            let _ = sender.send(super::RemoteDragResult { drag_id, token, error });
        });
    }

    pub(super) fn finish_filer_promise(&mut self, drag_id: &str, token: &str, error: Option<String>) {
        crate::native_drag::finish_remote_file_drag(token, error);
        if let Some(source) = self.remote_drag_sources.get_mut(drag_id) {
            source.pending_writes = source.pending_writes.saturating_sub(1);
            if source.ended && source.pending_writes == 0 {
                source.expires_at = Some(Instant::now() + Duration::from_secs(60));
            }
        }
    }

    pub(super) fn poll_filer_jobs(&mut self) {
        let now = Instant::now();
        while let Ok(JobMessage { source, id, event }) = self.filer_jobs.rx.try_recv() {
            let active = self.filer_target.as_deref().unwrap_or_default() == &*source;
            match event {
                JobEvent::Name(name, at) => if let Some(transfer) = self.filer_jobs.activities.current(&source, id) {
                    transfer.view.name = name;
                    transfer.view.transferred = 0;
                    transfer.view.total = 0;
                    transfer.view.bytes_per_second = 0;
                    transfer.samples.clear();
                    transfer.samples.push_back((at, 0));
                },
                JobEvent::Progress(progress, at) => if let Some(transfer) = self.filer_jobs.activities.current(&source, id) {
                    transfer.progress(progress, at);
                },
                JobEvent::WorkDone(result) => {
                    let Some(activity) = self.filer_jobs.activities.sources.get_mut(&*source) else { continue; };
                    if activity.working != Some(id) { continue; }
                    activity.working = None;
                    match result {
                        Ok(()) => activity.refresh_pending = true,
                        Err(error) => activity.feedback = Some(Feedback::Error(error.to_string())),
                    }
                }
                JobEvent::TransferDone { result, refresh } => {
                    let mut output = TransferOutput::default();
                    let status = self.filer_jobs.activities.finish(&source, id, result.map(|value| output = value), now);
                    if let Some((path, is_dir)) = output.staged {
                        if status == Some(TransferStatus::Complete) && active { self.ready_drag = Some((path, is_dir)); }
                        else { remove_staged(&path); }
                    }
                    if let Some(TransferStatus::Complete | TransferStatus::Error) = status {
                        let activity = self.filer_jobs.activities.source(&source);
                        if let Some((skipped, total)) = output.skipped {
                            activity.feedback = Some(Feedback::CopySkipped { skipped, total });
                        }
                        activity.refresh_pending |= refresh;
                    }
                }
            }
        }
        if !self.filer_loading && !self.filer_is_offline() && !self.filer_path.is_empty() {
            let source = self.filer_target.as_deref().unwrap_or_default();
            let refresh = self.filer_jobs.activities.sources.get_mut(source)
                .is_some_and(|activity| std::mem::take(&mut activity.refresh_pending));
            if refresh { self.refresh_filer_after_work(); }
        }
        self.filer_jobs.activities.expire(now);
    }

    pub(super) fn handle_filer_edit_event(&mut self, event: RemoteEditEvent) {
        if self.terminals.get(&event.session_id).is_some_and(|terminal| terminal.connection == Connection::Connected) {
            self.filer_jobs.remote_edit(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_one_source_preserves_other_work_and_rejects_late_results() {
        let mut jobs = FilerJobs::default();
        let (local, _) = jobs.begin("", TransferKind::Copy, "local".into(), false).unwrap();
        let (ssh, cancel) = jobs.begin("ssh", TransferKind::Download, "remote".into(), true).unwrap();
        let transfer = jobs.activities.current("ssh", ssh.id).unwrap();
        let start = transfer.samples[0].0;
        transfer.progress(TransferProgress { transferred: 0, total: 100 }, start);
        transfer.progress(TransferProgress { transferred: 25, total: 100 }, start + Duration::from_millis(250));
        assert_eq!(jobs.transfer("ssh").unwrap().bytes_per_second, 100);

        jobs.cancel("ssh");
        assert!(cancel.check().is_err());
        assert!(!jobs.busy("ssh"));
        assert_eq!(jobs.activities.finish("ssh", ssh.id, Err(AppError::new("late failure")), start), None);
        assert!(jobs.feedback("ssh", false).is_none());
        assert_eq!(jobs.transfer("ssh").unwrap().status, TransferStatus::Cancelled);
        assert_eq!(jobs.transfer("").unwrap().name, "local");
        assert_eq!(jobs.activities.finish("", local.id, Ok(()), start), Some(TransferStatus::Complete));
        assert_eq!(jobs.transfer("").unwrap().status, TransferStatus::Complete);

        jobs.clear("ssh");
        let (replacement, _) = jobs.begin("ssh", TransferKind::Upload, "new".into(), true).unwrap();
        assert!(jobs.activities.current("ssh", ssh.id).is_none());
        assert!(jobs.activities.current("ssh", replacement.id).is_some());
        jobs.activities.expire(start + COMPLETE_TIME);
        assert!(jobs.transfer("").is_none());
        assert!(jobs.busy("ssh"));
    }
}
