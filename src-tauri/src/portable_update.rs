use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{ipc::Channel, AppHandle};
use tauri_plugin_updater::UpdaterExt;
use futures_util::StreamExt;
use zip::ZipArchive;

const PORTABLE_TARGET: &str = "windows-x86_64-portable";
const PORTABLE_APP_NAME: &str = "EdgeTerm.exe";
const PORTABLE_HELPER_NAME: &str = "portable_update_helper.exe";
const MAX_PACKAGE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_APP_BYTES: u64 = 96 * 1024 * 1024;
const MAX_HELPER_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortableUpdateInfo {
    version: String,
    current_version: String,
    body: Option<String>,
    date: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortableUpdateProgress {
    downloaded: u64,
    content_length: Option<u64>,
}

#[tauri::command]
pub fn portable_updater_supported() -> bool {
    cfg!(all(target_os = "windows", target_arch = "x86_64"))
}

#[tauri::command]
pub async fn check_portable_update(
    app: AppHandle,
) -> Result<Option<PortableUpdateInfo>, String> {
    ensure_portable_update_supported()?;
    let updater = build_portable_updater(&app)?;
    let update = updater.check().await.map_err(|error| error.to_string())?;

    Ok(update.map(|update| PortableUpdateInfo {
        version: update.version,
        current_version: update.current_version,
        body: update.body,
        date: update.date.map(|date| date.to_string()),
    }))
}

#[tauri::command(rename_all = "camelCase")]
pub async fn install_portable_update(
    app: AppHandle,
    version: String,
    on_progress: Channel<PortableUpdateProgress>,
) -> Result<(), String> {
    ensure_portable_update_supported()?;
    let updater = build_portable_updater(&app)?;
    let update = updater
        .check()
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "The portable update is no longer available.".to_string())?;
    if update.version != version {
        return Err("A newer update became available. Check for updates again.".into());
    }

    let package = download_and_verify(&app, &update, &on_progress).await?;

    stage_and_launch_helper(&package)?;
    Ok(())
}
async fn download_and_verify(
    app: &AppHandle,
    update: &tauri_plugin_updater::Update,
    on_progress: &Channel<PortableUpdateProgress>,
) -> Result<Vec<u8>, String> {
    if update.download_url.scheme() != "https" {
        return Err("The portable update URL must use HTTPS.".into());
    }

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|error| format!("Could not create the update client: {error}"))?;
    let response = client
        .get(update.download_url.clone())
        .header(reqwest::header::ACCEPT, "application/octet-stream")
        .header(reqwest::header::USER_AGENT, "EdgeTerm Updater")
        .send()
        .await
        .map_err(|error| format!("Could not download the portable update: {error}"))?
        .error_for_status()
        .map_err(|error| format!("Could not download the portable update: {error}"))?;

    let content_length = response.content_length();
    if content_length.is_some_and(|length| length > MAX_PACKAGE_BYTES) {
        return Err("The portable update package is unexpectedly large.".into());
    }
    let capacity = content_length.unwrap_or(0).min(MAX_PACKAGE_BYTES) as usize;
    let mut package = Vec::with_capacity(capacity);
    let mut downloaded = 0_u64;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| format!("Could not download the portable update: {error}"))?;
        downloaded = downloaded
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| "The portable update package is unexpectedly large.".to_string())?;
        if downloaded > MAX_PACKAGE_BYTES {
            return Err("The portable update package is unexpectedly large.".into());
        }
        package.extend_from_slice(&chunk);
        let _ = on_progress.send(PortableUpdateProgress {
            downloaded,
            content_length,
        });
    }

    let public_key = app
        .config()
        .plugins
        .0
        .get("updater")
        .and_then(|config| config.get("pubkey"))
        .and_then(|key| key.as_str())
        .ok_or_else(|| "The updater public key is missing.".to_string())?;
    crate::portable_signature::verify_signed_update(
        &package,
        public_key,
        &update.signature,
        &update.version,
    )?;
    Ok(package)
}

fn ensure_portable_update_supported() -> Result<(), String> {
    if !cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        return Err("Online updates are not supported for this portable platform.".into());
    }
    if !crate::commands::portable_mode() {
        return Err("This copy is not running in portable mode.".into());
    }
    Ok(())
}


fn build_portable_updater(app: &AppHandle) -> Result<tauri_plugin_updater::Updater, String> {
    app.updater_builder()
        .target(PORTABLE_TARGET)
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|error| error.to_string())
}

fn stage_and_launch_helper(package: &[u8]) -> Result<(), String> {
    let target_exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let parent = target_exe
        .parent()
        .ok_or_else(|| "Could not determine the portable application directory.".to_string())?;
    let stage_dir = create_stage_dir(parent)?;
    let result = stage_package(package, &stage_dir, &target_exe);
    if let Err(error) = result {
        let _ = std::fs::remove_dir_all(&stage_dir);
        return Err(error);
    }

    let staged_exe = stage_dir.join(PORTABLE_APP_NAME);
    let staged_helper = stage_dir.join(PORTABLE_HELPER_NAME);
    let helper_path = match copy_helper_to_temp(&staged_helper) {
        Ok(path) => path,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&stage_dir);
            return Err(error);
        }
    };

    let spawn_result = std::process::Command::new(&helper_path)
        .arg(std::process::id().to_string())
        .arg(&target_exe)
        .arg(&staged_exe)
        .arg(&stage_dir)
        .spawn();
    if let Err(error) = spawn_result {
        let _ = std::fs::remove_file(&helper_path);
        let _ = std::fs::remove_dir_all(&stage_dir);
        return Err(format!("Could not start the portable update helper: {error}"));
    }

    Ok(())
}

fn create_stage_dir(parent: &Path) -> Result<PathBuf, String> {
    for attempt in 0..32_u32 {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_nanos();
        let path = parent.join(format!(
            ".edgeterm-update-{}-{nonce}-{attempt}",
            std::process::id()
        ));
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("Could not create update staging directory: {error}")),
        }
    }
    Err("Could not allocate a unique update staging directory.".into())
}

fn copy_helper_to_temp(source: &Path) -> Result<PathBuf, String> {
    let temp_dir = std::env::temp_dir();
    for attempt in 0..32_u32 {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_nanos();
        let path = temp_dir.join(format!(
            "EdgeTermUpdateHelper-{}-{nonce}-{attempt}.exe",
            std::process::id()
        ));
        let mut output = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("Could not stage the update helper: {error}")),
        };
        let copy_result = (|| {
            let mut input = std::fs::File::open(source).map_err(|error| error.to_string())?;
            std::io::copy(&mut input, &mut output).map_err(|error| error.to_string())?;
            output.sync_all().map_err(|error| error.to_string())
        })();
        if let Err(error) = copy_result {
            drop(output);
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        return Ok(path);
    }
    Err("Could not allocate a unique update helper path.".into())
}

fn stage_package(package: &[u8], stage_dir: &Path, target_exe: &Path) -> Result<(), String> {
    if !target_exe.is_file() {
        return Err("The current portable executable is missing.".into());
    }

    let cursor = Cursor::new(package);
    let mut archive = ZipArchive::new(cursor).map_err(|error| {
        format!("The signed portable update package is not a valid ZIP: {error}")
    })?;
    write_zip_entry(
        &mut archive,
        PORTABLE_APP_NAME,
        &stage_dir.join(PORTABLE_APP_NAME),
        MAX_APP_BYTES,
    )?;
    write_zip_entry(
        &mut archive,
        PORTABLE_HELPER_NAME,
        &stage_dir.join(PORTABLE_HELPER_NAME),
        MAX_HELPER_BYTES,
    )?;
    Ok(())
}

fn write_zip_entry<R: std::io::Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    destination: &Path,
    max_size: u64,
) -> Result<(), String> {
    let matches = archive.file_names().filter(|file_name| *file_name == name).count();
    if matches != 1 {
        return Err(format!("The portable update package must contain exactly one {name}."));
    }

    let entry = archive
        .by_name(name)
        .map_err(|error| format!("Could not read {name} from the portable update: {error}"))?;
    if entry.is_dir() || entry.size() == 0 || entry.size() > max_size {
        return Err(format!("The portable update contains an invalid {name}."));
    }
    let expected_size = entry.size();
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
        .map_err(|error| format!("Could not stage {name}: {error}"))?;
    let mut bounded_entry = entry.take(max_size.saturating_add(1));
    let written = std::io::copy(&mut bounded_entry, &mut output)
        .map_err(|error| format!("Could not extract {name}: {error}"))?;
    if written > max_size {
        return Err(format!("The extracted {name} exceeds its size limit."));
    }
    if written != expected_size {
        return Err(format!("The extracted {name} has an unexpected size."));
    }
    output
        .flush()
        .and_then(|()| output.sync_all())
        .map_err(|error| format!("Could not flush staged {name}: {error}"))
}
