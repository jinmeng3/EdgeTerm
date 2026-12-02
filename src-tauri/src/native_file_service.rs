use std::borrow::Cow;
use std::collections::HashMap;

use crate::error::{AppError, Result};
use crate::fs_local;
use crate::model::{DirListing, FileEntry};
use crate::native_services::AppState;
use crate::session::transfer::CancelFlag;
use crate::session::{SftpRequest, SftpResponse, TransferProgressSender};

#[derive(Clone, Copy)]
pub enum TransferDirection {
    Upload,
    Download,
}

pub(crate) fn transfer_collisions<'a>(items: impl Iterator<Item = &'a FileEntry>, present: &[FileEntry],
    local: bool, fold_case: bool, use_zh: bool) -> Result<Vec<&'a FileEntry>> {
    let by_name: HashMap<_, _> = present.iter().map(|entry| (destination_name(&entry.name, fold_case), entry)).collect();
    let mut existing = Vec::new();
    for item in items {
        let Some(taken) = by_name.get(&destination_name(&item.name, fold_case)) else { continue; };
        if local && taken.is_symlink {
            return Err(AppError::new(if use_zh { format!("无法替换本地符号链接“{}”。", taken.name) }
                else { format!("Refusing to replace local symlink “{}”.", taken.name) }));
        }
        if taken.is_dir != item.is_dir {
            let side = match (local, use_zh) { (true, true) => "本地", (true, false) => "local", (false, true) => "远程", (false, false) => "remote" };
            let kind = match (taken.is_dir, use_zh) { (true, true) => "文件夹", (true, false) => "folder", (false, true) => "文件", (false, false) => "file" };
            return Err(AppError::new(if use_zh { format!("{side}已存在名为“{}”的{kind}。", taken.name) }
                else { format!("A {side} {kind} named “{}” already exists.", taken.name) }));
        }
        existing.push(item);
    }
    Ok(existing)
}

fn destination_name(name: &str, fold_case: bool) -> Cow<'_, str> {
    if fold_case { Cow::Owned(name.to_lowercase()) } else { Cow::Borrowed(name) }
}

pub(crate) fn replace_prompt(existing: &[&FileEntry], local: bool, use_zh: bool) -> Option<(String, bool)> {
    if existing.is_empty() { return None; }
    let merge = existing.iter().all(|entry| entry.is_dir);
    let target = match (local, use_zh) { (true, true) => "本地", (true, false) => "local", (false, true) => "远程", (false, false) => "remote" };
    let mut names: Vec<_> = existing.iter().take(5).map(|entry| format!("“{}”", entry.name)).collect();
    if existing.len() > 5 {
        let more = existing.len() - 5;
        names.push(if use_zh { format!("另有 {more} 项") } else { format!("and {more} more") });
    }
    let names = names.join(if use_zh { "、" } else { ", " });
    let message = if use_zh {
        format!("{target}目录中已存在 {names}。同名文件将被替换，文件夹将被合并。")
    } else {
        format!("The {target} folder already contains {names}. Files with the same names will be replaced and folders merged.")
    };
    Some((message, merge))
}

pub async fn home(state: &AppState, session_id: Option<&str>) -> Result<String> {
    match session_id {
        Some(id) => match state.sessions.sftp(id, SftpRequest::Home).await? {
            SftpResponse::Path(path) => Ok(path),
            _ => Err(AppError::new(
                "remote home request returned an unexpected response",
            )),
        },
        None => Ok(fs_local::home()),
    }
}

pub async fn list(state: &AppState, session_id: Option<&str>, path: &str) -> Result<DirListing> {
    match session_id {
        Some(id) => match state
            .sessions
            .sftp(
                id,
                SftpRequest::List {
                    path: path.to_owned(),
                },
            )
            .await?
        {
            SftpResponse::Listing(listing) => Ok(listing),
            _ => Err(AppError::new(
                "remote directory request returned an unexpected response",
            )),
        },
        None => fs_local::list(path),
    }
}

pub(crate) async fn directory_sizes(state: &AppState, session_id: &str, path: String) -> Result<HashMap<String, u64>> {
    match state.sessions.sftp(session_id, SftpRequest::DirectorySizes { path }).await? {
        SftpResponse::DirectorySizes(sizes) => Ok(sizes),
        _ => Err(AppError::new("remote size request returned an unexpected response")),
    }
}

pub async fn create_file(state: &AppState, session_id: Option<&str>, path: &str) -> Result<()> {
    match session_id {
        Some(id) => {
            state
                .sessions
                .sftp(
                    id,
                    SftpRequest::CreateFile {
                        path: path.to_owned(),
                    },
                )
                .await?;
        }
        None => fs_local::create_file(path)?,
    }
    Ok(())
}

pub async fn create_folder(state: &AppState, session_id: Option<&str>, path: &str) -> Result<()> {
    match session_id {
        Some(id) => {
            state
                .sessions
                .sftp(
                    id,
                    SftpRequest::Mkdir {
                        path: path.to_owned(),
                    },
                )
                .await?;
        }
        None => fs_local::mkdir(path)?,
    }
    Ok(())
}

pub async fn rename(
    state: &AppState,
    session_id: Option<&str>,
    from: &str,
    to: &str,
) -> Result<()> {
    match session_id {
        Some(id) => {
            state
                .sessions
                .sftp(
                    id,
                    SftpRequest::Rename {
                        from: from.to_owned(),
                        to: to.to_owned(),
                    },
                )
                .await?;
        }
        None => fs_local::rename(from, to)?,
    }
    Ok(())
}

pub async fn remove(
    state: &AppState,
    session_id: Option<&str>,
    path: &str,
    is_dir: bool,
) -> Result<()> {
    match session_id {
        Some(id) => {
            state
                .sessions
                .sftp(
                    id,
                    SftpRequest::Remove {
                        path: path.to_owned(),
                        is_dir,
                    },
                )
                .await?;
        }
        None => fs_local::remove(path, is_dir)?,
    }
    Ok(())
}

pub async fn transfer(
    state: &AppState,
    session_id: &str,
    direction: TransferDirection,
    local_path: String,
    remote_path: String,
    directory: bool,
    progress: TransferProgressSender,
    transfer_id: String,
) -> Result<()> {
    let active = state.transfers.begin(Some(transfer_id));
    transfer_one(state, session_id, direction, local_path, remote_path, directory, progress, active.flag()).await
}

pub(crate) async fn transfer_batch(
    state: &AppState,
    session_id: &str,
    direction: TransferDirection,
    files: Vec<(String, String, bool)>,
    progress: TransferProgressSender,
    transfer_id: String,
) -> Result<()> {
    let active = state.transfers.begin(Some(transfer_id));
    let cancel = active.flag();
    for (local, remote, is_dir) in files {
        cancel.check()?;
        transfer_one(state, session_id, direction, local, remote, is_dir, progress.clone(), cancel.clone()).await?;
    }
    Ok(())
}

async fn transfer_one(
    state: &AppState,
    session_id: &str,
    direction: TransferDirection,
    local_path: String,
    remote_path: String,
    directory: bool,
    progress: TransferProgressSender,
    cancel: CancelFlag,
) -> Result<()> {
    let request = match (direction, directory) {
        (TransferDirection::Upload, false) => SftpRequest::Upload {
            local: local_path,
            remote: remote_path,
            progress,
            cancel,
        },
        (TransferDirection::Upload, true) => SftpRequest::UploadDirectory {
            local: local_path,
            remote: remote_path,
            progress,
            cancel,
        },
        (TransferDirection::Download, false) => SftpRequest::Download {
            remote: remote_path,
            local: local_path,
            progress,
            cancel,
        },
        (TransferDirection::Download, true) => SftpRequest::DownloadDirectory {
            remote: remote_path,
            local: local_path,
            progress,
            cancel,
        },
    };
    match state.sessions.sftp(session_id, request).await? {
        SftpResponse::Done => Ok(()),
        _ => Err(AppError::new(
            "file transfer returned an unexpected response",
        )),
    }
}
