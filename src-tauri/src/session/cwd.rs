//! Where a session's shell is right now, for the Filer's "Reveal Working
//! Directory in Filer" action (⌘J / Ctrl+Shift+J). Nothing here follows the
//! directory over time: each query answers for the moment it is made, and
//! only when the user asks.
//!
//! A local shell is asked through the OS: the pty's foreground process group
//! is looked up and its working directory read from the kernel
//! (`proc_pidinfo` on macOS, `/proc/<pid>/cwd` on Linux). An SSH shell is
//! asked through the server: a second exec channel on the same connection
//! runs [`REMOTE_CWD_SCRIPT`], which finds the shell by the `SSH_CONNECTION`
//! variable sshd stamps on every process of the connection and reads the
//! working directory of the foreground job on the shell's terminal. The exec
//! channel carries the very same `SSH_CONNECTION` as the shell channel, so
//! nothing about the client side (ports, NAT, jump hosts) has to be known.

use crate::error::{AppError, Result};

/// The working directory of a local shell's foreground job.
#[cfg(unix)]
pub fn local_shell_cwd(
    master: &dyn portable_pty::MasterPty,
    child: &dyn portable_pty::Child,
) -> Result<String> {
    // The foreground process group is what the user is interacting with — a
    // nested shell, or a program started from the shell — so its leader is
    // the process whose directory the Filer should show. The master side of
    // a pty answers TIOCGPGRP on both macOS and Linux (Terminal.app and
    // iTerm2 make the same call).
    let mut candidates = Vec::new();
    if let Some(fd) = master.as_raw_fd() {
        // SAFETY: plain ioctl on a file descriptor the pty keeps open.
        let pgrp = unsafe { libc::tcgetpgrp(fd) };
        if pgrp > 0 {
            candidates.push(pgrp as u32);
        }
    }
    // The group leader may be gone already (the first stage of a pipeline
    // usually exits first); the shell itself is the fallback.
    if let Some(pid) = child.process_id() {
        if !candidates.contains(&pid) {
            candidates.push(pid);
        }
    }
    let mut last_error = AppError::new("the shell has no process to inspect");
    for pid in candidates {
        match process_cwd(pid) {
            Ok(path) => return Ok(path),
            Err(e) => last_error = e,
        }
    }
    Err(last_error)
}

#[cfg(windows)]
pub fn local_shell_cwd(
    _master: &dyn portable_pty::MasterPty,
    child: &dyn portable_pty::Child,
) -> Result<String> {
    let pid = child
        .process_id()
        .ok_or_else(|| AppError::new("the shell has no process to inspect"))?;
    process_cwd(pid)
}

#[cfg(windows)]
#[derive(Clone, Copy)]
struct WindowsCurrentDirectory {
    dos_path: windows_sys::Win32::Foundation::UNICODE_STRING,
    _handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
struct WindowsProcessParametersPrefix {
    _reserved1: [u8; 16],
    _reserved2: [usize; 5],
    current_directory: WindowsCurrentDirectory,
}

#[cfg(windows)]
fn read_process_value<T: Copy>(
    process: windows_sys::Win32::Foundation::HANDLE,
    pid: u32,
    address: *const std::ffi::c_void,
) -> Result<T> {
    use std::mem::{size_of, MaybeUninit};

    let size = size_of::<T>();
    let mut value = MaybeUninit::<T>::uninit();
    let mut bytes_read = 0usize;
    let read = unsafe {
        windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory(
            process,
            address,
            value.as_mut_ptr().cast(),
            size,
            &mut bytes_read,
        )
    };
    if read == 0 {
        return Err(AppError::new(format!(
            "cannot read the working directory of process {pid}: {}",
            std::io::Error::last_os_error()
        )));
    }
    if bytes_read != size {
        return Err(AppError::new(format!(
            "cannot read the working directory of process {pid}: read {bytes_read} of {size} bytes"
        )));
    }
    // SAFETY: ReadProcessMemory reported that it filled the entire value.
    Ok(unsafe { value.assume_init() })
}

// shortcut: inspect the shell process, not nested foreground children; add Windows job tracking if required.
#[cfg(windows)]
pub fn process_cwd(pid: u32) -> Result<String> {
    use std::mem::{size_of, MaybeUninit};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, IsWow64Process, OpenProcess, PEB, PROCESS_BASIC_INFORMATION,
        PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };

    let raw_process = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid) };
    if raw_process.is_null() {
        return Err(AppError::new(format!(
            "cannot open process {pid} to read its working directory: {}",
            std::io::Error::last_os_error()
        )));
    }
    let owned_process = unsafe { OwnedHandle::from_raw_handle(raw_process) };
    let process = owned_process.as_raw_handle();

    let mut process_wow64 = 0;
    let mut current_wow64 = 0;
    if unsafe { IsWow64Process(process, &mut process_wow64) } == 0
        || unsafe { IsWow64Process(GetCurrentProcess(), &mut current_wow64) } == 0
    {
        return Err(AppError::new(format!(
            "cannot determine the architecture of process {pid}: {}",
            std::io::Error::last_os_error()
        )));
    }
    if process_wow64 != current_wow64 {
        return Err(AppError::new(format!(
            "cannot read the working directory of process {pid}: different process architecture"
        )));
    }

    let mut info = MaybeUninit::<PROCESS_BASIC_INFORMATION>::uninit();
    let status = unsafe {
        NtQueryInformationProcess(
            process,
            ProcessBasicInformation,
            info.as_mut_ptr().cast(),
            size_of::<PROCESS_BASIC_INFORMATION>() as u32,
            std::ptr::null_mut(),
        )
    };
    if status < 0 {
        return Err(AppError::new(format!(
            "cannot query process {pid} working directory: NTSTATUS 0x{:08X}",
            status as u32
        )));
    }
    // SAFETY: NtQueryInformationProcess succeeded for PROCESS_BASIC_INFORMATION.
    let info = unsafe { info.assume_init() };
    if info.PebBaseAddress.is_null() {
        return Err(AppError::new(format!(
            "process {pid} has no PEB to read its working directory"
        )));
    }

    let peb: PEB = read_process_value(process, pid, info.PebBaseAddress.cast())?;
    if peb.ProcessParameters.is_null() {
        return Err(AppError::new(format!(
            "process {pid} has no parameters to read its working directory"
        )));
    }
    // The generated RTL_USER_PROCESS_PARAMETERS binding hides CurrentDirectory in Reserved2.
    let parameters: WindowsProcessParametersPrefix =
        read_process_value(process, pid, peb.ProcessParameters.cast())?;
    let path = parameters.current_directory.dos_path;
    let byte_len = usize::from(path.Length);
    if path.Buffer.is_null()
        || byte_len == 0
        || byte_len > usize::from(path.MaximumLength)
        || byte_len % size_of::<u16>() != 0
    {
        return Err(AppError::new(format!(
            "process {pid} has an invalid current directory"
        )));
    }

    let mut utf16 = vec![0u16; byte_len / size_of::<u16>()];
    let mut bytes_read = 0usize;
    let read = unsafe {
        windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory(
            process,
            path.Buffer.cast(),
            utf16.as_mut_ptr().cast(),
            byte_len,
            &mut bytes_read,
        )
    };
    if read == 0 {
        return Err(AppError::new(format!(
            "cannot read the working directory of process {pid}: {}",
            std::io::Error::last_os_error()
        )));
    }
    if bytes_read != byte_len {
        return Err(AppError::new(format!(
            "cannot read the working directory of process {pid}: read {bytes_read} of {byte_len} bytes"
        )));
    }
    String::from_utf16(&utf16).map_err(|error| {
        AppError::new(format!(
            "cannot decode the working directory of process {pid}: {error}"
        ))
    })
}

#[cfg(windows)]
#[test]
fn process_cwd_reads_child_shell_directory() {
    use std::process::{Command, Stdio};

    let dir = std::env::temp_dir().join(format!("edgeterm-cwd-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create cwd test directory");
    let shell = std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
    let mut child = Command::new(shell)
        .args(["/d", "/q"])
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn cmd.exe");

    let cwd = process_cwd(child.id());
    let _ = child.kill();
    let _ = child.wait();
    let actual = std::path::PathBuf::from(cwd.expect("read child shell directory"));
    let expected = dir.clone();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        actual.components().collect::<std::path::PathBuf>(),
        expected.components().collect::<std::path::PathBuf>()
    );
}

/// The working directory of a process of the current user.
#[cfg(target_os = "macos")]
pub fn process_cwd(pid: u32) -> Result<String> {
    use std::mem::{size_of, size_of_val, MaybeUninit};

    let mut info = MaybeUninit::<libc::proc_vnodepathinfo>::uninit();
    let size = size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: the buffer is exactly the struct this flavor fills, and its
    // size is passed along.
    let written = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if written < size {
        return Err(AppError::new(format!(
            "cannot read the working directory of process {pid}: {}",
            std::io::Error::last_os_error()
        )));
    }
    // SAFETY: proc_pidinfo reported that it filled the whole struct.
    let info = unsafe { info.assume_init() };
    let path = &info.pvi_cdir.vip_path;
    // SAFETY: vip_path is MAXPATHLEN bytes holding a NUL-terminated C string
    // (libc declares it as [[c_char; 32]; 32] for old compilers).
    let bytes =
        unsafe { std::slice::from_raw_parts(path.as_ptr().cast::<u8>(), size_of_val(path)) };
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    Ok(String::from_utf8_lossy(&bytes[..end]).into_owned())
}

/// The working directory of a process of the current user.
#[cfg(target_os = "linux")]
pub fn process_cwd(pid: u32) -> Result<String> {
    std::fs::read_link(format!("/proc/{pid}/cwd"))
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(|e| {
            AppError::new(format!(
                "cannot read the working directory of process {pid}: {e}"
            ))
        })
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
pub fn process_cwd(pid: u32) -> Result<String> {
    Err(AppError::new(format!(
        "reading the working directory of process {pid} is not supported on this platform"
    )))
}

/// Prefix of the one stdout line of [`REMOTE_CWD_SCRIPT`] that carries the
/// answer, so anything a login shell's rc file prints (Debian's bash sources
/// `~/.bashrc` for commands run over ssh) cannot be mistaken for it.
const REMOTE_CWD_MARKER: &str = "EDGETERM-CWD ";

/// POSIX `sh` script run on the server, fed through stdin of `sh` so the
/// user's login shell (sshd runs the command through it) never parses it.
///
/// It finds the processes of this SSH connection by the exact
/// `SSH_CONNECTION` value of its own environment — `grep -l` over
/// `/proc/*/environ` narrows the field in one pass, the `tr | grep -x`
/// check then rules out a longer value with the same prefix — keeps the one
/// that has a controlling terminal (that is the shell channel; exec
/// channels have none), and reads the working directory of the foreground
/// process group of that terminal, so a nested shell or a program started
/// from the shell is answered for. Exit codes are mapped in
/// [`parse_remote_cwd`]. Everything used is in busybox as well.
pub const REMOTE_CWD_SCRIPT: &str = r#"LC_ALL=C
export LC_ALL
[ -r /proc/$$/environ ] || exit 4
needle=$(tr '\000' '\n' < /proc/$$/environ | grep '^SSH_CONNECTION=') || exit 2
for f in $(grep -lF -- "$needle" /proc/[0-9]*/environ 2>/dev/null); do
  d=${f%/environ}
  [ "$d" = "/proc/$$" ] && continue
  tr '\000' '\n' < "$d/environ" 2>/dev/null | grep -qxF -- "$needle" || continue
  set -- $(sed 's/^.*) //' "$d/stat" 2>/dev/null)
  [ "${5:-0}" != 0 ] || continue
  cwd=$(readlink "/proc/$6/cwd") || exit 3
  printf 'EDGETERM-CWD %s\n' "$cwd"
  exit 0
done
exit 1
"#;

/// Reads the answer of [`REMOTE_CWD_SCRIPT`] out of what the exec channel
/// returned.
pub fn parse_remote_cwd(stdout: &str, stderr: &str, exit_status: Option<u32>) -> Result<String> {
    if let Some(path) = stdout
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix(REMOTE_CWD_MARKER))
    {
        if !path.is_empty() {
            return Ok(path.to_string());
        }
    }
    let reason = match exit_status {
        Some(1) => "no shell of this connection was found on the server".to_string(),
        Some(2) => {
            "the server did not set SSH_CONNECTION, so the shell cannot be located".to_string()
        }
        Some(3) => {
            "the foreground process cannot be inspected (running as another user via sudo / su?)"
                .to_string()
        }
        Some(4) => "the server has no /proc filesystem; only Linux hosts can be asked".to_string(),
        Some(code) => format!("the query exited with status {code}"),
        None => "the server sent no answer".to_string(),
    };
    let detail = stderr.trim();
    let detail = if detail.is_empty() {
        String::new()
    } else {
        format!(" ({detail})")
    };
    Err(AppError::new(format!(
        "{reason}{detail}; a shell that reports its directory with OSC 7 is answered everywhere"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_takes_the_marker_line_and_ignores_rc_noise() {
        let out = "Welcome banner from .bashrc\nEDGETERM-CWD /srv/www/app\n";
        assert_eq!(parse_remote_cwd(out, "", Some(0)).unwrap(), "/srv/www/app");
        // Spaces inside the path survive; CRLF from a pty-less channel does
        // not occur, but a stray CR would be stripped by `lines()` anyway.
        let out = "EDGETERM-CWD /home/me/my docs\n";
        assert_eq!(
            parse_remote_cwd(out, "", Some(0)).unwrap(),
            "/home/me/my docs"
        );
    }

    #[test]
    fn parse_maps_exit_codes_to_reasons() {
        let no_proc = parse_remote_cwd("", "", Some(4)).unwrap_err().to_string();
        assert!(no_proc.contains("no /proc"), "{no_proc}");
        let other_user = parse_remote_cwd("", "", Some(3)).unwrap_err().to_string();
        assert!(other_user.contains("sudo"), "{other_user}");
        let none = parse_remote_cwd("", "sh: not found", None)
            .unwrap_err()
            .to_string();
        assert!(
            none.contains("no answer") && none.contains("sh: not found"),
            "{none}"
        );
        // A marker with nothing after it is not an answer either.
        assert!(parse_remote_cwd("EDGETERM-CWD \n", "", Some(0)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn remote_script_is_valid_posix_sh() {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let mut sh = Command::new("sh")
            .arg("-n")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn sh");
        sh.stdin
            .take()
            .expect("stdin")
            .write_all(REMOTE_CWD_SCRIPT.as_bytes())
            .expect("write script");
        let output = sh.wait_with_output().expect("wait sh");
        assert!(
            output.status.success(),
            "sh -n rejected the script: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(REMOTE_CWD_SCRIPT.contains(REMOTE_CWD_MARKER));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn process_cwd_reads_a_child_process_directory() {
        let dir = std::env::temp_dir().join(format!("edgeterm-cwd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create dir");
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(&dir)
            .spawn()
            .expect("spawn sleep");
        let cwd = process_cwd(child.id());
        let _ = child.kill();
        let _ = child.wait();
        let expected = dir.canonicalize().expect("canonicalize");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(cwd.expect("cwd"), expected.to_string_lossy());
        assert!(process_cwd(u32::MAX - 1).is_err());
    }
}
