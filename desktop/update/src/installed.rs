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
    previous,
    result::{self, Outcome},
    swap::{self, APP_EXE, PREVIOUS, Swapped},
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

/// Files are being swapped (one of [`Under`]), and the version that's put in place.
const UPDATING: &str = "Updating";
const UPDATING_TO: &str = "UpdatingTo";
/// The updater in use: the app and the task start this one.
pub const UPDATER: &str = "Updater";

/// What an updater needs to know to watch and go back. One in use without it is replaced at once.
const UPDATER_LEVEL: &str = "UpdaterLevel";
const LEVEL: u32 = 2;

/// What's under way while files are swapped, as [`UPDATING`] has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Under {
    Update = 1,
    /// The new version never ran properly.
    WentBack = 2,
    /// The user asked for the version before.
    TakenBack = 3,
}

impl Under {
    fn way() -> Option<Under> {
        match registry::number(KEY, UPDATING)? {
            1 => Some(Under::Update),
            2 => Some(Under::WentBack),
            3 => Some(Under::TakenBack),
            _ => None,
        }
    }
}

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

/// Puts `new` in the place of what's in `dir`. The app isn't running any more. The version that
/// was there is kept, for a while.
pub fn swap(dir: &Path, version: &str, admin_only: bool) -> ExitCode {
    code(try_swap(dir, version, admin_only))
}

fn try_swap(dir: &Path, version: &str, admin_only: bool) -> Result<Swapped, String> {
    let _turn = take_turn(dir).map_err(|e| e.to_string())?;
    previous::forget();
    swap::clear(dir, PREVIOUS, delete_at_restart).map_err(|e| format!("the version before last: {e}"))?;
    swap::note_added(dir).map_err(|e| format!("what's new: {e}"))?;
    begin(dir, Under::Update, version, admin_only)?;
    go_on(dir, Under::Update)
}

/// Before the first file moves: what makes sure that it's finished.
fn begin(dir: &Path, under: Under, version: &str, admin_only: bool) -> Result<(), String> {
    registry::set_text(KEY, UPDATING_TO, version)?;
    registry::set_number(KEY, UPDATING, under as u32)?;
    if admin_only && let Some(updater) = updaters(dir).into_iter().next_back() {
        tasks::register(tasks::FINISH, &updater, FINISH_ARG);
    }
    registry::flush();
    flush_drive(dir);
    Ok(())
}

/// Swaps the files, also when that was cut off before, and then notes what's there now.
fn go_on(dir: &Path, under: Under) -> Result<Swapped, String> {
    let swapped = if under == Under::Update { swap::forward(dir) } else { swap::back(dir) };
    let swapped = swapped.map_err(|e| e.to_string())?;
    if swapped == Swapped::Stuck {
        return Ok(swapped);
    }
    flush_drive(dir);
    if swapped == Swapped::Done {
        match under {
            Under::Update => updated(dir),
            Under::WentBack => is_back(dir, Outcome::WentBack),
            Under::TakenBack => is_back(dir, Outcome::TakenBack),
        }
    }
    registry::remove(KEY, UPDATING);
    registry::remove(KEY, UPDATING_TO);
    tasks::remove(tasks::FINISH);
    Ok(swapped)
}

/// A new version is in place. What it replaced stays, to go back to, when it can be gone back to.
fn updated(dir: &Path) {
    let before = registry::installed_version().unwrap_or_default();
    let to = registry::text(KEY, UPDATING_TO).unwrap_or_default();
    previous::forgive(&to);
    // Not the same version over itself, a repair: that says nothing about whether it runs. Nor a
    // first install, which left nothing.
    let whole = dir.join(PREVIOUS).join(APP_EXE).is_file();
    if whole && before != to && previous::worth_keeping(&before) && previous::keep(&before).is_ok() {
        return;
    }
    forget_previous(dir);
}

/// The version that was kept goes.
///
/// The task that watches stays until the next time the update task runs ([`crate::service`]): it
/// may be what asked to go back, and has yet to open the app again. With nothing kept it finds
/// nothing to do.
pub fn forget_previous(dir: &Path) {
    previous::forget();
    let _ = swap::clear(dir, PREVIOUS, delete_at_restart);
    let _ = std::fs::remove_file(dir.join(swap::ADDED));
}

/// The version before is back in place: Windows' list names it again, and the one it replaced
/// isn't installed any more.
fn is_back(dir: &Path, outcome: Outcome) {
    let bad = registry::installed_version().unwrap_or_default();
    let version = registry::text(KEY, UPDATING_TO).unwrap_or_default();
    // Cut off right after this was done.
    if bad != version {
        let _ = registry::set_text(UNINSTALL_KEY, "DisplayVersion", &version);
        let _ = previous::set_bad_version(&bad);
        let _ = result::note(dir, &version, &bad, outcome);
    }
    let _ = swap::clear(dir, swap::UNDONE, delete_at_restart);
    forget_previous(dir);
}

/// Goes back to the version that's kept, `version`: whoever calls this checked that it may
/// ([`previous::may_go_back`]). The app is asked to quit first, in every account.
pub fn go_back(dir: &Path, version: &str, why: previous::Why) -> Result<Swapped, String> {
    let _turn = take_turn(dir).map_err(|e| e.to_string())?;
    if !dir.join(PREVIOUS).join(APP_EXE).is_file() {
        return Err("it isn't there any more".into());
    }
    let _ = swap::clear(dir, swap::UNDONE, delete_at_restart);
    crate::win::process::make_way(APP_EXE);
    let under = if why == previous::Why::Asked { Under::TakenBack } else { Under::WentBack };
    begin(dir, under, version, tasks::exists(tasks::UPDATE))?;
    go_on(dir, under)
}

/// [`finish`] for the task, in the folder this program is in.
pub fn finish_here() -> ExitCode {
    own_folder().map_or(ExitCode::from(FAILED), |dir| finish(&dir))
}

/// Goes on with a swap that was cut off in `dir`, if one was.
pub fn finish(dir: &Path) -> ExitCode {
    // Setup is still at it.
    let Ok(_turn) = take_turn(dir) else { return ExitCode::from(FAILED) };
    let Some(under) = Under::way() else {
        tasks::remove(tasks::FINISH);
        return ExitCode::SUCCESS;
    };
    let version = registry::text(KEY, UPDATING_TO);
    let result = go_on(dir, under);
    // Setup didn't get to write it.
    if result == Ok(Swapped::Done)
        && under == Under::Update
        && let Some(version) = version
    {
        let _ = registry::set_text(UNINSTALL_KEY, "DisplayVersion", &version);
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

/// Setup's last step. In a folder only administrators can change there's a task for updates, and a
/// place where each account can turn them off (`update_off`); elsewhere they ask for an
/// administrator.
///
/// While the version before is kept, the updater that knows it stays in use: the new one takes
/// over once the new version ran properly ([`take_over`]).
pub fn register(dir: &Path, admin_only: bool) -> ExitCode {
    let watching = previous::read().is_some();
    let in_use = registry::text(KEY, UPDATER).map(PathBuf::from).filter(|updater| updater.is_file());
    let keeps = admin_only
        && watching
        && registry::number(KEY, UPDATER_LEVEL).is_some_and(|level| level >= LEVEL)
        && tasks::exists(tasks::UPDATE);
    let done = match in_use {
        Some(_) if keeps => update_off::set_up().is_ok(),
        _ => take_over(dir, admin_only),
    };
    if admin_only
        && watching
        && let Some(updater) = registry::text(KEY, UPDATER)
    {
        tasks::register(tasks::WATCH, Path::new(&updater), crate::watch::WATCH_ARG);
    }
    if done { ExitCode::SUCCESS } else { ExitCode::from(FAILED) }
}

/// The newest updater in `dir` is the one in use from now on.
pub fn take_over(dir: &Path, admin_only: bool) -> bool {
    let all = updaters(dir);
    let Some((newest, others)) = all.split_last() else { return false };
    if registry::set_text(KEY, UPDATER, &newest.to_string_lossy()).is_err() {
        return false;
    }
    let _ = registry::set_number(KEY, UPDATER_LEVEL, LEVEL);
    if admin_only {
        // Without the place for their choices the task installs nothing.
        let _ = update_off::set_up();
        if !tasks::register(tasks::UPDATE, newest, crate::service::SERVICE_ARG) {
            return false;
        }
    } else {
        tasks::remove(tasks::UPDATE);
        tasks::remove(tasks::WATCH);
    }
    for old in others {
        // One that runs now goes with the next update.
        let _ = std::fs::remove_file(old);
    }
    true
}
