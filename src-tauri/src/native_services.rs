use crate::error::{AppError, Result};
use crate::model::{
    AppData, DataSummary, OpenSessionOutcome, SessionKind, SessionProfile, APP_DATA_EXTENSION,
};
use crate::remote_edit::RemoteEdits;
use crate::session::auth::{AuthPrompter, AuthPrompts};
use crate::session::recording::Recorder;
use crate::session::ssh::{ConnectOutcome, SftpConnectOutcome};
use crate::session::transfer::Transfers;
use crate::session::{self, SessionCommand, SessionHandle, SessionManager};
use crate::store::Store;
use std::path::Path;

pub struct AppState {
    pub sessions: SessionManager,
    pub store: Store,
    pub remote_edits: RemoteEdits,
    pub auth_prompts: AuthPrompts,
    pub transfers: Transfers,
}

pub async fn open_session_native(
    events: session::SessionEventSender,
    state: &AppState,
    profile: SessionProfile,
    session_id: String,
) -> Result<OpenSessionOutcome> {
    let profile = if !profile.id.is_empty() {
        match state.store.get(&profile.id)? {
            Some(saved) => merge_secrets(saved, profile),
            None => profile,
        }
    } else {
        profile
    };

    let id = if session_id.is_empty() {
        uuid::Uuid::new_v4().to_string()
    } else {
        session_id
    };
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let info = session::make_info(&id, &profile);
    let start_recording = || -> Result<Option<Recorder>> {
        if profile.record {
            Recorder::start(&id, &profile).map(Some)
        } else {
            Ok(None)
        }
    };

    let owner_thread = match profile.kind {
        SessionKind::Ftp => {
            let connect_profile = profile.clone();
            let conn = tokio::task::spawn_blocking(move || session::ftp::connect(&connect_profile))
                .await
                .map_err(|e| AppError::new(format!("ftp connection task failed: {e}")))??;
            session::ftp::spawn(events.clone(), id.clone(), conn, rx)?;
            None
        }
        SessionKind::Local => {
            let recorder = start_recording()?;
            session::local::spawn(events.clone(), id.clone(), &profile, rx, recorder)?;
            None
        }
        SessionKind::Serial => {
            let recorder = start_recording()?;
            Some(session::serial::spawn(
                events.clone(),
                id.clone(),
                &profile,
                rx,
                recorder,
            )?)
        }
        SessionKind::Telnet => {
            let stream = session::telnet::connect(&profile).await?;
            let recorder = start_recording()?;
            session::telnet::spawn(
                events.clone(),
                id.clone(),
                stream,
                profile.port.unwrap_or(session::telnet::DEFAULT_PORT),
                rx,
                recorder,
                session::telnet::AutoLogin::new(&profile, std::time::Instant::now()),
            );
            None
        }
        SessionKind::Ssh => {
            let prompter = AuthPrompter::ui(&events, &state.auth_prompts, &id);
            let conn = match session::ssh::connect(
                &profile,
                &state.store.jump_chain(&profile)?,
                &prompter,
            )
            .await?
            {
                ConnectOutcome::Ready(conn) => conn,
                ConnectOutcome::HostKeyChanged(change) => {
                    return Ok(OpenSessionOutcome::HostKeyChanged { change });
                }
            };
            let recorder = start_recording()?;
            session::ssh::spawn(events.clone(), id.clone(), conn, rx, recorder);
            None
        }
        SessionKind::Sftp => {
            let prompter = AuthPrompter::ui(&events, &state.auth_prompts, &id);
            let conn = match session::ssh::connect_sftp(
                &profile,
                &state.store.jump_chain(&profile)?,
                &prompter,
            )
            .await?
            {
                SftpConnectOutcome::Ready(conn) => conn,
                SftpConnectOutcome::HostKeyChanged(change) => {
                    return Ok(OpenSessionOutcome::HostKeyChanged { change });
                }
            };
            session::ssh::spawn_sftp(events.clone(), id.clone(), conn, rx);
            None
        }
    };

    state.sessions.insert(SessionHandle {
        info: info.clone(),
        tx,
        encoding: session::encoding::terminal_encoding(&profile),
        owner_thread,
    });
    Ok(OpenSessionOutcome::Connected { info })
}

pub fn accept_host_key(host: String, port: u16, public_key: String) -> Result<()> {
    session::ssh::accept_host_key(&host, port, &public_key)
}

pub fn close_session_native(state: &AppState, id: &str) -> Result<()> {
    if let Some(handle) = state.sessions.remove(id) {
        let _ = handle.tx.send(SessionCommand::Close);
        if let Some(owner_thread) = handle.owner_thread {
            owner_thread.join().map_err(|_| {
                AppError::new(format!("serial session {id} panicked while closing"))
            })?;
        }
    }
    Ok(())
}

fn merge_secrets(mut saved: SessionProfile, incoming: SessionProfile) -> SessionProfile {
    if incoming.password.is_some() {
        saved.password = incoming.password;
    }
    if incoming.passphrase.is_some() {
        saved.passphrase = incoming.passphrase;
    }
    saved
}

pub fn preserve_profile_secrets(
    state: &AppState,
    incoming: SessionProfile,
) -> Result<SessionProfile> {
    match state.store.get(&incoming.id)? {
        Some(saved) => Ok(merge_secrets(saved, incoming)),
        None => Ok(incoming),
    }
}
pub fn export_app_data(
    state: &AppState,
    path: &str,
    settings: serde_json::Value,
    exported_at: String,
) -> Result<DataSummary> {
    require_data_file_path(path)?;
    let mut data = state.store.snapshot();
    data.exported_at = Some(exported_at);
    data.settings = Some(settings);
    std::fs::write(path, serde_json::to_string_pretty(&data)?)?;
    Ok(DataSummary {
        profiles: data.profiles.len(),
        groups: data.groups.len(),
        sender_commands: data.sender_commands.len(),
        skipped_sender_commands: 0,
    })
}

pub fn read_app_data(path: &str) -> Result<AppData> {
    require_data_file_path(path)?;
    let raw = std::fs::read_to_string(path)?;
    let mut data: AppData = serde_json::from_str(&raw)
        .map_err(|error| AppError::new(format!("not an EdgeTerm data file: {error}")))?;
    crate::store::validate_app_data(&data)?;
    data.profiles = data
        .profiles
        .into_iter()
        .map(crate::store::redact_profile)
        .collect();
    Ok(data)
}

pub fn import_app_data(state: &AppState, data: AppData) -> Result<DataSummary> {
    state.store.import_data(data)
}

fn require_data_file_path(path: &str) -> Result<()> {
    if crate::store::is_data_file_path(Path::new(path)) {
        Ok(())
    } else {
        Err(AppError::new(format!(
            "not an EdgeTerm data file: expected a .{APP_DATA_EXTENSION} file"
        )))
    }
}
