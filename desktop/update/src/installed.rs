// SPDX-License-Identifier: GPL-3.0-or-later
// Additional permission: LICENSES/APP-STORE-EXCEPTION.md
//! What setup has the updater do in the install folder, with administrator rights: swap the
//! files, finish a swap that was cut off, and register the tasks.
//!
//! Should setup be ended while files are swapped (a shutdown, a power cut), the app may not
//! start any more. So before the first file moves, `HKLM\Software\Nectarlink` says that it's
//! under way, and a task ([`tasks::FINISH`]) runs this program as SYSTEM at the next start or
//! sign-in. Only where nobody but administrators can change the folder; elsewhere running setup
//! again finishes it.

use std::{
    fs::File,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::ExitCode,
};

use windows::{
    Win32::{
        Foundation::GENERIC_WRITE,
        Storage::FileSystem::{FILE_FLAG_DELETE_ON_CLOSE, MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW},
    },
    core::{HSTRING, PCWSTR},
};

use crate::{
    swap::{self, NEW, PREVIOUS, Swapped},
    tasks,
    win::{
        registry::{self, KEY, UNINSTALL_KEY},
        update_off,
    },
};

/// `--swap --dir <folder> --to <version> --admin-only <0|1>`: setup's step once `new` is whole.
pub const SWAP_ARG: &str = "--swap";
/// `--finish [--dir <folder>]`: goes on with a swap that was cut off.
pub const FINISH_ARG: &str = "--finish";
/// `--register --dir <folder> --admin-only <0|1>`: setup's step at its end.
pub const REGISTER_ARG: &str = "--register";

/// A file was held, and every file is as it was.
const UNDONE: u8 = 3;
/// A file was held, and not everything could be put back. It's finished at the next start.
const STUCK: u8 = 4;
const FAILED: u8 = 1;

/// Files are being swapped (1), and the version that's put in place.
const UPDATING: &str = "Updating";
const UPDATING_TO: &str = "UpdatingTo";
/// The updater in use: the app and the task start this one.
pub const UPDATER: &str = "Updater";

/// The install folder this program is in: `<folder>\updater\nectarlink-updater-<n>.exe`.
pub fn own_folder() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let updater = exe.parent()?;
    updater.file_name()?.eq_ignore_ascii_case("updater").then(|| updater.parent().map(Path::to_owned))?
}

/// Held while files are swapped, so nothing else goes on with it meanwhile. It goes by itself.
fn take_turn(dir: &Path) -> std::io::Result<File> {
    std::fs::OpenOptions::new()
        .access_mode(GENERIC_WRITE.0)
        .write(true)
        .create(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
        .open(dir.join("update.busy"))
}

/// Has the drive of `dir` write what it still only has in memory: after a power cut a file
/// renamed into place could otherwise be there and empty.
fn flush_drive(dir: &Path) {
    use std::path::{Component, Prefix};
    if let Some(Component::Prefix(prefix)) = dir.components().next()
        && let Prefix::Disk(letter) = prefix.kind()
        && let Ok(drive) =
            std::fs::OpenOptions::new().write(true).open(format!(r"\\.\{}:", char::from(letter)))
    {
        let _ = drive.sync_all();
    }
}

/// Deletes a file that's still in use at the next restart.
#[allow(unsafe_code)]
pub fn delete_at_restart(path: &Path) {
    // SAFETY: a valid string; without a new name the file is deleted.
    let _ =
        unsafe { MoveFileExW(&HSTRING::from(path.as_os_str()), PCWSTR::null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
}

fn code(result: Result<Swapped, String>) -> ExitCode {
    match result {
        Ok(Swapped::Done) => ExitCode::SUCCESS,
        Ok(Swapped::Undone) => ExitCode::from(UNDONE),
        Ok(Swapped::Stuck) => ExitCode::from(STUCK),
        Err(_) => ExitCode::from(FAILED),
    }
}

/// Puts `new` in the place of what's in `dir`. The app isn't running any more.
pub fn swap(dir: &Path, version: &str, admin_only: bool) -> ExitCode {
    code(try_swap(dir, version, admin_only))
}

fn try_swap(dir: &Path, version: &str, admin_only: bool) -> Result<Swapped, String> {
    let _turn = take_turn(dir).map_err(|e| e.to_string())?;
    swap::clear(dir, PREVIOUS, delete_at_restart).map_err(|e| format!("the version before last: {e}"))?;
    registry::set_text(KEY, UPDATING_TO, version)?;
    registry::set_number(KEY, UPDATING, 1)?;
    if admin_only && let Some(updater) = updaters(dir).into_iter().next_back() {
        tasks::register(tasks::FINISH, &updater, FINISH_ARG);
    }
    registry::flush();
    flush_drive(dir);
    let swapped = go_on(dir)?;
    if swapped != Swapped::Stuck {
        done(dir);
    }
    Ok(swapped)
}

fn go_on(dir: &Path) -> Result<Swapped, String> {
    swap::put_in_place(dir, &dir.join(NEW), &dir.join(PREVIOUS)).map_err(|e| e.to_string())
}

/// Every file is in its place, old or new.
fn done(dir: &Path) {
    flush_drive(dir);
    let _ = swap::clear(dir, PREVIOUS, delete_at_restart);
    registry::remove(KEY, UPDATING);
    registry::remove(KEY, UPDATING_TO);
    tasks::remove(tasks::FINISH);
}

/// [`finish`] for the task, in the folder this program is in.
pub fn finish_here() -> ExitCode {
    own_folder().map_or(ExitCode::from(FAILED), |dir| finish(&dir))
}

/// Goes on with a swap that was cut off in `dir`, if one was.
pub fn finish(dir: &Path) -> ExitCode {
    // Setup is still at it.
    let Ok(_turn) = take_turn(dir) else { return ExitCode::from(FAILED) };
    if registry::number(KEY, UPDATING) != Some(1) {
        tasks::remove(tasks::FINISH);
        return ExitCode::SUCCESS;
    }
    let result = go_on(dir);
    // Undone counts as not finished: the task stays, and tries again at the next start.
    if result == Ok(Swapped::Done) {
        if let Some(version) = registry::text(KEY, UPDATING_TO) {
            let _ = registry::set_text(UNINSTALL_KEY, "DisplayVersion", &version);
        }
        done(dir);
    }
    code(result)
}

/// The updaters in `dir`, the one that came last at the end.
fn updaters(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir.join("updater"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|file| {
            let name = file.file_name();
            let name = name.to_string_lossy();
            name.starts_with("nectarlink-updater") && name.ends_with(".exe")
        })
        .filter_map(|file| Some((file.metadata().ok()?.created().ok()?, file.path())))
        .collect();
    found.sort();
    found.into_iter().map(|(_, path)| path).collect()
}

/// Setup's last step: the updater that came with it is the one in use from now on. In a folder
/// only administrators can change there's a task for it, and a place where each account can turn
/// updates off (`update_off`); elsewhere updates ask for an administrator.
pub fn register(dir: &Path, admin_only: bool) -> ExitCode {
    let all = updaters(dir);
    let Some((newest, others)) = all.split_last() else { return ExitCode::from(FAILED) };
    if registry::set_text(KEY, UPDATER, &newest.to_string_lossy()).is_err() {
        return ExitCode::from(FAILED);
    }
    let made = if admin_only {
        // Without the place for their choices the task installs nothing.
        let _ = update_off::set_up();
        tasks::register(tasks::UPDATE, newest, crate::service::SERVICE_ARG)
    } else {
        tasks::remove(tasks::UPDATE);
        true
    };
    if made {
        for old in others {
            // One that runs now, waiting for setup, goes with the next update.
            let _ = std::fs::remove_file(old);
        }
    }
    if made { ExitCode::SUCCESS } else { ExitCode::from(FAILED) }
}
