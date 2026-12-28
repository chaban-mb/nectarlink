// SPDX-License-Identifier: GPL-3.0-or-later
// Additional permission: LICENSES/APP-STORE-EXCEPTION.md
//! Opening the app again after an update, as the user: the app starts this and quits, and setup
//! doesn't know which accounts had it open.

use std::{
    path::Path,
    process::{Command, ExitCode},
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::CloseHandle,
    System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
};

use crate::{installed, result, swap::APP_EXE};

/// `--open <process ID of the app> [--shown]`.
pub const OPEN_ARG: &str = "--open";
/// Opens its window, as the user asked for the update, rather than start in the tray.
pub const SHOWN_ARG: &str = "--shown";
/// What the new version gets, so it says that it was updated.
pub const UPDATED_ARG: &str = "--updated";

/// Whatever became of the update by then: the app comes back.
const LONGEST: Duration = Duration::from_secs(15 * 60);
/// The app saves and closes its connections, for up to 10 seconds.
const QUITS_WITHIN: u32 = 30_000;

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn run(app: u32, shown: bool) -> ExitCode {
    let Some(dir) = installed::own_folder() else { return ExitCode::FAILURE };
    wait_for_the_update(&dir);
    wait_for_the_app(app);
    match app_in(&dir, shown).spawn() {
        Ok(_) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// Until the updater or setup says how it ended.
fn wait_for_the_update(dir: &Path) {
    let (started, now) = (Instant::now(), unix_now());
    while started.elapsed() < LONGEST {
        if result::last(dir).is_some_and(|last| last.at >= now && last.outcome.is_final()) {
            return;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Until the copy that started this has quit: any sooner, the new one would find it still there
/// and leave it to that.
#[allow(unsafe_code)]
fn wait_for_the_app(pid: u32) {
    // SAFETY: plain call. It fails when the process is gone, as it should be.
    let Ok(process) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else { return };
    // SAFETY: a live handle, closed once.
    unsafe {
        WaitForSingleObject(process, QUITS_WITHIN);
        let _ = CloseHandle(process);
    }
}

/// The app in `dir`, to be started.
fn app_in(dir: &Path, shown: bool) -> Command {
    let mut cmd = Command::new(dir.join(APP_EXE));
    if !shown {
        cmd.arg("--minimized");
    }
    cmd.arg(UPDATED_ARG).current_dir(dir);
    cmd
}
