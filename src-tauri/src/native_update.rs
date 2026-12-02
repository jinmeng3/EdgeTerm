use std::fmt;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use zip::ZipArchive;

const MANIFEST_URL: &str =
    "https://github.com/jinmeng3/EdgeTerm/releases/latest/download/latest.json";
const RELEASES_URL: &str = "https://github.com/jinmeng3/EdgeTerm/releases/latest";
const PORTABLE_TARGET: &str = "windows-x86_64-portable";
const PORTABLE_APP_NAME: &str = "EdgeTerm.exe";
const PORTABLE_HELPER_NAME: &str = "portable_update_helper.exe";
const MAX_PACKAGE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_APP_BYTES: u64 = 96 * 1024 * 1024;
const MAX_HELPER_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateCapability {
    ApplyPortableWindowsX64,
    ReleasesPageOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateCheck {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub notes: Option<String>,
    pub published_at: Option<String>,
    pub release_page_url: &'static str,
    pub capability: UpdateCapability,
    artifact_url: Option<String>,
    signature: Option<String>,
}

impl UpdateCheck {
    pub fn can_apply(&self) -> bool {
        self.update_available
            && self.capability == UpdateCapability::ApplyPortableWindowsX64
            && self.artifact_url.is_some()
            && self.signature.is_some()
    }
}

#[derive(Debug)]
pub enum UpdateError {
    Network(String),
    Manifest(String),
    Verification(String),
    Installation(String),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Network(message)
            | Self::Manifest(message)
            | Self::Verification(message)
            | Self::Installation(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for UpdateError {}

#[derive(Deserialize)]
struct ReleaseManifest {
    version: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    pub_date: Option<String>,
    #[serde(default)]
    platforms: std::collections::HashMap<String, ManifestArtifact>,
}

#[derive(Deserialize)]
struct ManifestArtifact {
    url: String,
    signature: String,
}

/// Returns the installation path this build can safely update in place.
pub fn update_capability() -> UpdateCapability {
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) && is_portable_windows_copy() {
        UpdateCapability::ApplyPortableWindowsX64
    } else {
        UpdateCapability::ReleasesPageOnly
    }
}

/// Fetches the signed updater manifest and compares its version with this build.
pub async fn check_latest_release() -> Result<UpdateCheck, UpdateError> {
    let response = http_client()?
        .get(MANIFEST_URL)
        .header(reqwest::header::ACCEPT, "application/json")
        .header(reqwest::header::USER_AGENT, "EdgeTerm Updater")
        .send()
        .await
        .map_err(|error| UpdateError::Network(format!("Could not check for updates: {error}")))?
        .error_for_status()
        .map_err(|error| UpdateError::Network(format!("Could not check for updates: {error}")))?;
    if response.url().scheme() != "https" {
        return Err(UpdateError::Network(
            "The update manifest must use HTTPS.".into(),
        ));
    }
    if response
        .content_length()
        .is_some_and(|length| length > 1024 * 1024)
    {
        return Err(UpdateError::Manifest(
            "The update manifest is unexpectedly large.".into(),
        ));
    }
    let mut bytes =
        Vec::with_capacity(response.content_length().unwrap_or(0).min(1024 * 1024) as usize);
    let mut stream = response.bytes_stream();
    use futures_util::StreamExt;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| {
            UpdateError::Network(format!("Could not read the update manifest: {error}"))
        })?;
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return Err(UpdateError::Manifest(
                "The update manifest is unexpectedly large.".into(),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    let manifest: ReleaseManifest = serde_json::from_slice(&bytes).map_err(|error| {
        UpdateError::Manifest(format!("Could not parse the update manifest: {error}"))
    })?;
    if parse_version(&manifest.version).is_none() {
        return Err(UpdateError::Manifest(
            "The release manifest contains an invalid version.".into(),
        ));
    }

    let capability = update_capability();
    let artifact = if capability == UpdateCapability::ApplyPortableWindowsX64 {
        manifest.platforms.get(PORTABLE_TARGET)
    } else {
        None
    };
    Ok(UpdateCheck {
        current_version: env!("CARGO_PKG_VERSION").to_owned(),
        update_available: is_newer(&manifest.version, env!("CARGO_PKG_VERSION")),
        latest_version: manifest.version,
        notes: manifest.notes,
        published_at: manifest.pub_date,
        release_page_url: RELEASES_URL,
        capability,
        artifact_url: artifact.map(|entry| entry.url.clone()),
        signature: artifact.map(|entry| entry.signature.clone()),
    })
}

/// Downloads, verifies, stages, and starts the helper for the checked portable release.
/// Other package targets deliberately stop at the release page and never run an installer.
pub async fn apply_update(check: &UpdateCheck) -> Result<(), UpdateError> {
    if !check.update_available {
        return Err(UpdateError::Installation(
            "There is no newer update to install.".into(),
        ));
    }
    if update_capability() != UpdateCapability::ApplyPortableWindowsX64
        || check.capability != UpdateCapability::ApplyPortableWindowsX64
    {
        return Err(UpdateError::Installation(
            "In-place updates are unavailable for this package. Open the releases page to install the matching package.".into(),
        ));
    }

    // Fetch fresh metadata so stale UI state cannot select a removed or changed artifact.
    let fresh = check_latest_release().await?;
    if fresh.latest_version != check.latest_version || !fresh.update_available {
        return Err(UpdateError::Manifest(
            "A newer release is available. Check for updates again.".into(),
        ));
    }
    let url = fresh
        .artifact_url
        .as_deref()
        .ok_or_else(|| UpdateError::Manifest("The portable update artifact is missing.".into()))?;
    let signature = fresh
        .signature
        .as_deref()
        .ok_or_else(|| UpdateError::Manifest("The portable update signature is missing.".into()))?;
    let parsed_url = reqwest::Url::parse(url).map_err(|error| {
        UpdateError::Manifest(format!("The portable update URL is invalid: {error}"))
    })?;
    if parsed_url.scheme() != "https" {
        return Err(UpdateError::Network(
            "The portable update URL must use HTTPS.".into(),
        ));
    }
    let response = http_client()?
        .get(parsed_url)
        .header(reqwest::header::ACCEPT, "application/octet-stream")
        .header(reqwest::header::USER_AGENT, "EdgeTerm Updater")
        .send()
        .await
        .map_err(|error| {
            UpdateError::Network(format!("Could not download the portable update: {error}"))
        })?
        .error_for_status()
        .map_err(|error| {
            UpdateError::Network(format!("Could not download the portable update: {error}"))
        })?;
    if response.url().scheme() != "https" {
        return Err(UpdateError::Network(
            "The portable update download must remain on HTTPS.".into(),
        ));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_PACKAGE_BYTES)
    {
        return Err(UpdateError::Network(
            "The portable update package is unexpectedly large.".into(),
        ));
    }
    let mut package = Vec::with_capacity(
        response
            .content_length()
            .unwrap_or(0)
            .min(MAX_PACKAGE_BYTES) as usize,
    );
    let mut stream = response.bytes_stream();
    use futures_util::StreamExt;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| {
            UpdateError::Network(format!("Could not download the portable update: {error}"))
        })?;
        if package.len() as u64 + chunk.len() as u64 > MAX_PACKAGE_BYTES {
            return Err(UpdateError::Network(
                "The portable update package is unexpectedly large.".into(),
            ));
        }
        package.extend_from_slice(&chunk);
    }
    let public_key = include_str!("../native_update.json");
    let config: serde_json::Value = serde_json::from_str(public_key).map_err(|error| {
        UpdateError::Verification(format!("Could not read the updater configuration: {error}"))
    })?;
    let key = config
        .pointer("/plugins/updater/pubkey")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| UpdateError::Verification("The updater public key is missing.".into()))?;
    crate::portable_signature::verify_signed_update(
        &package,
        key,
        signature,
        &fresh.latest_version,
    )
    .map_err(UpdateError::Verification)?;
    stage_and_launch_helper(&package).map_err(UpdateError::Installation)
}

/// Opens the project's latest-release page for manual downloads.
pub fn open_releases_page() -> Result<(), UpdateError> {
    open::that(RELEASES_URL).map(|_| ()).map_err(|error| {
        UpdateError::Installation(format!("Could not open the releases page: {error}"))
    })
}

fn http_client() -> Result<reqwest::Client, UpdateError> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|error| {
            UpdateError::Network(format!("Could not create the update client: {error}"))
        })
}

fn parse_version(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.trim_start_matches('v').split('.');
    let parsed = (
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    parts.next().is_none().then_some(parsed)
}

fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    }
}

fn is_portable_windows_copy() -> bool {
    let Ok(executable) = std::env::current_exe() else {
        return false;
    };
    let Some(directory) = executable.parent() else {
        return false;
    };
    let single_file = executable
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.to_ascii_lowercase().ends_with("-portable"));
    single_file || directory.join("data").is_dir()
}

fn stage_and_launch_helper(package: &[u8]) -> Result<(), String> {
    let target_exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let parent = target_exe
        .parent()
        .ok_or_else(|| "Could not determine the portable application directory.".to_string())?;
    let stage_dir = create_stage_dir(parent)?;
    if let Err(error) = stage_package(package, &stage_dir, &target_exe) {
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
    if let Err(error) = std::process::Command::new(&helper_path)
        .arg(std::process::id().to_string())
        .arg(&target_exe)
        .arg(&staged_exe)
        .arg(&stage_dir)
        .spawn()
    {
        let _ = std::fs::remove_file(&helper_path);
        let _ = std::fs::remove_dir_all(&stage_dir);
        return Err(format!(
            "Could not start the portable update helper: {error}"
        ));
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
            Err(error) => {
                return Err(format!(
                    "Could not create update staging directory: {error}"
                ))
            }
        }
    }
    Err("Could not allocate a unique update staging directory.".into())
}

fn copy_helper_to_temp(source: &Path) -> Result<PathBuf, String> {
    for attempt in 0..32_u32 {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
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
        let result = (|| {
            let mut input = std::fs::File::open(source).map_err(|error| error.to_string())?;
            std::io::copy(&mut input, &mut output).map_err(|error| error.to_string())?;
            output.sync_all().map_err(|error| error.to_string())
        })();
        if let Err(error) = result {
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
    let mut archive = ZipArchive::new(Cursor::new(package)).map_err(|error| {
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
    )
}

fn write_zip_entry<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    destination: &Path,
    max_size: u64,
) -> Result<(), String> {
    if archive
        .file_names()
        .filter(|file_name| *file_name == name)
        .count()
        != 1
    {
        return Err(format!(
            "The portable update package must contain exactly one {name}."
        ));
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
    let written = std::io::copy(&mut entry.take(max_size.saturating_add(1)), &mut output)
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
