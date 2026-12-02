#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(windows)]
use std::{
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Command,
    ptr,
};

#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Storage::FileSystem::{MoveFileExW, ReplaceFileW},
    System::Threading::{OpenProcess, WaitForSingleObject},
    UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK},
};
#[cfg(windows)]
const MOVEFILE_DELAY_UNTIL_REBOOT: u32 = 0x0000_0004;
#[cfg(windows)]
const PROCESS_SYNCHRONIZE: u32 = 0x0010_0000;

#[cfg(windows)]
fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(Some(0)).collect()
}

#[cfg(windows)]
fn show_error(message: &str) {
    let title = wide(OsStr::new("EdgeTerm Update"));
    let message = wide(OsStr::new(message));
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            message.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(windows)]
fn restore(target: &Path, backup: &Path) -> bool {
    if !backup.exists() {
        return false;
    }
    let target = wide(target.as_os_str());
    let backup = wide(backup.as_os_str());
    unsafe {
        ReplaceFileW(
            target.as_ptr(),
            backup.as_ptr(),
            ptr::null(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        ) != 0
    }
}

#[cfg(windows)]
fn replace(target: &Path, staged: &Path, backup: &Path) -> bool {
    let target = wide(target.as_os_str());
    let staged = wide(staged.as_os_str());
    let backup = wide(backup.as_os_str());
    unsafe {
        ReplaceFileW(
            target.as_ptr(),
            staged.as_ptr(),
            backup.as_ptr(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        ) != 0
    }
}

#[cfg(windows)]
fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 4 {
        return Err("Invalid update helper arguments.".into());
    }
    let pid: u32 = args[0]
        .to_string_lossy()
        .parse()
        .map_err(|_| "Invalid parent process ID.")?;
    let target = PathBuf::from(&args[1]);
    let staged = PathBuf::from(&args[2]);
    let staging_dir = PathBuf::from(&args[3]);
    let backup = staging_dir.join("EdgeTerm.exe.backup");
    let helper_path = std::env::current_exe().map_err(|error| error.to_string())?;

    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if process.is_null() {
        let _ = std::fs::remove_dir_all(&staging_dir);
        return Err("Could not wait for EdgeTerm to exit.".into());
    }
    let wait = unsafe { WaitForSingleObject(process, 60_000) };
    unsafe { CloseHandle(process) };
    if wait != WAIT_OBJECT_0 {
        let _ = std::fs::remove_dir_all(&staging_dir);
        return Err(if wait == WAIT_TIMEOUT {
            "Timed out waiting for EdgeTerm to exit."
        } else {
            "Could not wait for EdgeTerm to exit."
        }
        .into());
    }

    if !replace(&target, &staged, &backup) {
        let restored = restore(&target, &backup);
        let backup_remains = backup.exists();
        if restored || !backup_remains {
            let _ = std::fs::remove_dir_all(&staging_dir);
        }
        return Err(if restored {
            "Update failed; the previous version was restored.".into()
        } else if backup_remains {
            format!("Update failed and the previous version could not be restored. Recovery files remain in {}.", staging_dir.display())
        } else {
            "Update failed; the current executable was left unchanged.".into()
        });
    }

    match Command::new(&target)
        .env("EDGETERM_UPDATE_HELPER_PATH", &helper_path)
        .spawn()
    {
        Ok(_) => {
            let _ = std::fs::remove_dir_all(&staging_dir);
            Ok(())
        }
        Err(error) => {
            if restore(&target, &backup) {
                let _ = std::fs::remove_dir_all(&staging_dir);
                match Command::new(&target)
                    .env("EDGETERM_UPDATE_HELPER_PATH", &helper_path)
                    .spawn()
                {
                    Ok(_) => Err(format!("Could not start the update ({error}); the previous version was restored and restarted.")),
                    Err(restart_error) => Err(format!("Could not start the update ({error}); the previous version was restored, but restarting it failed: {restart_error}")),
                }
            } else {
                Err(format!("Could not start the update ({error}), and the previous version could not be restored. Recovery files remain in {}.", staging_dir.display()))
            }
        }
    }
}

#[cfg(windows)]
fn schedule_self_delete() -> Result<(), String> {
    let path = std::env::current_exe().map_err(|error| error.to_string())?;
    let path = wide(path.as_os_str());
    let scheduled = unsafe { MoveFileExW(path.as_ptr(), ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
    if scheduled == 0 {
        Err("Windows could not schedule the temporary update helper for deletion.".into())
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn main() {
    let result = run();
    let _ = schedule_self_delete();
    if let Err(message) = result {
        show_error(&message);
    }
}

#[cfg(not(windows))]
fn main() {}
