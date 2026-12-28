// SPDX-License-Identifier: GPL-3.0-or-later
// Additional permission: LICENSES/APP-STORE-EXCEPTION.md
//! Watching a new version until it ran properly once, and going back when it doesn't.
//!
//! The updater does it as the user, never as SYSTEM: it opens the app and holds its process.
//! *Ran properly* means that the app said its core started and its window or tray icon is there
//! ([`RAN_WELL_FILE`]), and that it was still there [`STAYS`] later. Ending badly before that, or
//! never getting there, [`MOST_STARTS`] times, means going back. Quitting, signing out and
//! shutting down count for nothing. After a sign-in a task goes on with it (`tasks::WATCH`).

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// In the app's data folder: the version whose core and window or tray icon were there, written
/// at each start and removed at the next. A later version is watched by an earlier one: never
/// change what it means.
pub const RAN_WELL_FILE: &str = "ran-well";
/// In the app's data folder: how the watching goes.
#[cfg(windows)]
const STATE_FILE: &str = "update-watch.json";
/// How long it has to stay after that.
pub const STAYS: Duration = Duration::from_secs(if cfg!(feature = "test-feed") { 6 } else { 120 });
/// How long it may take to get there. On a slow disk the first start takes long.
pub const READY_WITHIN: Duration = Duration::from_secs(if cfg!(feature = "test-feed") { 10 } else { 180 });
pub const MOST_STARTS: u32 = 3;
/// More than this between two looks: the PC slept, and so did the app.
const LONGEST_LOOK: Duration = Duration::from_secs(5);

/// How much of the time between two looks the app had.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn awake(between: Duration) -> Duration {
    between.min(LONGEST_LOOK)
}

/// What became of one start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    RanWell,
    /// The user quit it, or Windows ended it with the session.
    Ended,
    /// It crashed, stopped with an error, or never got ready.
    Failed,
}

/// What to do then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Nothing more to watch.
    Settled,
    /// Another time: it's opened by the user or at the next sign-in.
    Later,
    OpenAgain,
    GoBack,
}

/// What's kept between starts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub version: String,
    /// How often it failed.
    pub failed: u32,
    /// It failed too often, but there was no way back. The app says so once it runs.
    pub no_way_back: bool,
}

impl State {
    /// `self` for `version`, starting over for another one.
    pub fn of(self, version: &str) -> State {
        if self.version == version { self } else { State { version: version.into(), ..State::default() } }
    }

    pub fn after(&mut self, start: Start) -> Next {
        match start {
            Start::RanWell => Next::Settled,
            Start::Ended => Next::Later,
            Start::Failed => {
                self.failed += 1;
                if self.failed >= MOST_STARTS { Next::GoBack } else { Next::OpenAgain }
            }
        }
    }
}

/// One start, judged from what's seen of it every now and then.
#[derive(Debug, Default)]
pub struct Judge {
    ready_at: Option<Duration>,
}

impl Judge {
    /// `at`: since it was opened, without the time the PC slept. `ready`: the app said so. `ended`: its exit code, once it ended.
    /// `signing_out`: Windows ends the session. `None` while it's too early to say.
    pub fn look(
        &mut self,
        at: Duration,
        ready: bool,
        ended: Option<u32>,
        signing_out: bool,
    ) -> Option<Start> {
        if ready {
            self.ready_at.get_or_insert(at);
        }
        match ended {
            Some(0) => return Some(Start::Ended),
            Some(_) if signing_out => return Some(Start::Ended),
            // DBG_TERMINATE_PROCESS and STATUS_CONTROL_C_EXIT: Windows ended it with the session.
            Some(0x4001_0004 | 0xC000_013A) => return Some(Start::Ended),
            // What Task Manager gives a program it ends. Once the app is up it never ends with that
            // itself; before that it does, when it can't start.
            Some(1) if self.ready_at.is_some() => return Some(Start::Ended),
            Some(_) => return Some(Start::Failed),
            None => {}
        }
        match self.ready_at {
            Some(ready_at) if at.saturating_sub(ready_at) >= STAYS => Some(Start::RanWell),
            None if at >= READY_WITHIN => Some(Start::Failed),
            _ => None,
        }
    }
}

#[cfg(windows)]
pub use windows_side::*;

#[cfg(windows)]
mod windows_side {
    use std::{
        path::{Path, PathBuf},
        process::ExitCode,
        time::Instant,
    };

    use super::*;
    use crate::{
        installed, open,
        previous::{self, Why},
        result::{self, Outcome},
        shared::{self, Ask},
        swap::{APP_EXE, PREVIOUS},
        tasks,
        win::{elevated, process::Process, registry},
    };

    /// `--watch`: what the task runs at sign-in.
    pub const WATCH_ARG: &str = "--watch";
    /// How long after the sign-in the app may start by itself. If it doesn't, there's nothing to
    /// watch: the user doesn't start it with Windows.
    const STARTS_WITHIN: Duration = Duration::from_secs(5 * 60);
    /// How long going back may take.
    const BACK_WITHIN: Duration = Duration::from_secs(5 * 60);

    /// The app's data folder.
    pub fn data_dir() -> Option<PathBuf> {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).filter(|dir| dir.is_absolute())?;
        Some(local.join("Nectarlink"))
    }

    pub fn state(data: &Path) -> State {
        let text = std::fs::read(data.join(STATE_FILE)).ok();
        text.and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default()
    }

    pub fn save(data: &Path, state: &State) {
        if let Ok(text) = serde_json::to_vec(state) {
            let _ = std::fs::write(data.join(STATE_FILE), text);
        }
    }

    pub fn forget(data: &Path) {
        let _ = std::fs::remove_file(data.join(STATE_FILE));
    }

    /// The installed version, while it's to be watched: it replaced one that's kept, and never ran
    /// properly on this PC.
    fn watched() -> Option<String> {
        previous::read().filter(|previous| !previous.ran_well)?;
        registry::installed_version()
    }

    /// At sign-in: the app starts by itself, or not at all.
    pub fn run_at_sign_in() -> ExitCode {
        let (Some(dir), Some(data)) = (installed::own_folder(), data_dir()) else { return ExitCode::FAILURE };
        let Some(version) = watched() else { return ExitCode::SUCCESS };
        let since = Instant::now();
        while since.elapsed() < STARTS_WITHIN {
            if let Some(app) = Process::running_here(&dir.join(APP_EXE)) {
                go_on(&dir, &data, &version, app);
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        ExitCode::SUCCESS
    }

    /// Opens the app after an update and, when it's a new version, watches it. `shown`: with its
    /// window.
    pub fn open_and_watch(dir: &Path, shown: bool) -> ExitCode {
        let Ok(app) = open::app_in(dir, shown).spawn() else { return ExitCode::FAILURE };
        if let (Some(version), Some(data)) = (watched(), data_dir()) {
            go_on(dir, &data, &version, Process::of(app));
        }
        ExitCode::SUCCESS
    }

    /// Watches this start of the app and the ones after it.
    fn go_on(dir: &Path, data: &Path, version: &str, mut app: Process) {
        let mut state = state(data).of(version);
        loop {
            let next = state.after(watch_one(data, version, &app));
            save(data, &state);
            match next {
                Next::Settled => {
                    forget(data);
                    // Where there's no task, nobody needs to know.
                    if shared::ask(&Ask::RanWell(version.to_owned())).is_ok() {
                        tasks::start(tasks::UPDATE);
                    }
                    return;
                }
                Next::Later => return,
                Next::OpenAgain => {}
                Next::GoBack => {
                    if !go_back(dir) {
                        state.no_way_back = true;
                        save(data, &state);
                    }
                    // Whichever it is now. It says what happened.
                    let _ = open::app_in(dir, true).spawn();
                    return;
                }
            }
            match open::app_in(dir, false).spawn() {
                Ok(again) => app = Process::of(again),
                Err(_) => return,
            }
        }
    }

    fn watch_one(data: &Path, version: &str, app: &Process) -> Start {
        let (mut at, mut looked, mut judge) = (Duration::ZERO, Instant::now(), Judge::default());
        loop {
            let ready =
                shared::read_small_file(&data.join(RAN_WELL_FILE)).is_some_and(|v| v.trim() == version);
            let ended = app.exit_code(Duration::from_millis(500));
            at += awake(looked.elapsed());
            looked = Instant::now();
            if let Some(start) = judge.look(at, ready, ended, crate::win::process::signing_out()) {
                if start == Start::Failed && ended.is_none() {
                    app.end();
                }
                return start;
            }
        }
    }

    /// Whether the version that's kept can use the data as it is now, asked of itself. It changes
    /// nothing.
    pub fn can_use_the_data(dir: &Path) -> Option<bool> {
        let mut cmd = std::process::Command::new(dir.join(PREVIOUS).join(APP_EXE));
        cmd.arg("--can-use-data").current_dir(std::env::temp_dir());
        match Process::of(cmd.spawn().ok()?).exit_code(Duration::from_secs(60)) {
            Some(0) => Some(true),
            Some(10) => Some(false),
            _ => None,
        }
    }

    /// Goes back to the version that's kept, and waits until it's done. False when that can't be.
    fn go_back(dir: &Path) -> bool {
        let Some(previous) = previous::read() else { return false };
        if can_use_the_data(dir).is_none() {
            return false;
        }
        let asked = previous::unix_now();
        if !ask_to_go_back(dir, &previous.version, Why::ItFailed) {
            return false;
        }
        let since = Instant::now();
        while since.elapsed() < BACK_WITHIN {
            match result::last(dir).filter(|last| last.at >= asked && last.outcome.is_final()) {
                Some(last) => return last.outcome == Outcome::WentBack,
                None => std::thread::sleep(Duration::from_secs(1)),
            }
        }
        shared::withdraw_ask();
        false
    }

    /// Asks for the way back to `version`: the task, or an administrator where there's none.
    pub fn ask_to_go_back(dir: &Path, version: &str, why: Why) -> bool {
        let ask = Ask::GoBack(version.to_owned(), why);
        if tasks::exists(tasks::UPDATE) {
            let started = shared::ask(&ask).is_ok() && tasks::start(tasks::UPDATE);
            if !started {
                shared::withdraw_ask();
            }
            return started;
        }
        let Some(updater) = installed::updater(dir) else { return false };
        elevated::start(&updater, &format!("{} {ask}", crate::service::ELEVATED_ARG)).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: fn(u64) -> Duration = Duration::from_secs;

    #[test]
    fn a_version_ran_well_once_it_stayed_for_two_minutes() {
        let mut judge = Judge::default();
        assert_eq!(judge.look(S(5), false, None, false), None);
        assert_eq!(judge.look(S(20), true, None, false), None);
        assert_eq!(judge.look(S(139), true, None, false), None);
        assert_eq!(judge.look(S(140), true, None, false), Some(Start::RanWell));
    }

    #[test]
    fn a_crash_or_a_start_that_hangs_failed() {
        assert_eq!(Judge::default().look(S(1), false, Some(0xC000_0005), false), Some(Start::Failed));
        assert_eq!(Judge::default().look(S(1), false, Some(1), false), Some(Start::Failed));
        let mut judge = Judge::default();
        judge.look(S(20), true, None, false);
        assert_eq!(judge.look(S(60), true, Some(3), false), Some(Start::Failed), "soon after it was ready");
        assert_eq!(judge.look(S(60), true, Some(0xC000_0005), false), Some(Start::Failed));
        assert_eq!(Judge::default().look(S(179), false, None, false), None);
        assert_eq!(Judge::default().look(S(180), false, None, false), Some(Start::Failed));
    }

    #[test]
    fn ending_it_in_task_manager_is_the_users_own_choice() {
        let mut judge = Judge::default();
        judge.look(S(20), true, None, false);
        assert_eq!(judge.look(S(60), true, Some(1), false), Some(Start::Ended));
    }

    #[test]
    fn a_pc_that_slept_meanwhile_takes_nothing_off_the_apps_time() {
        let at = |looks: &[u64]| looks.iter().map(|secs| awake(S(*secs))).sum::<Duration>();
        assert_eq!(Judge::default().look(at(&[1, 1, 8 * 3600, 1]), false, None, false), None);
        assert_eq!(at(&[1; 180]), S(180));
    }

    #[test]
    fn quitting_signing_out_and_shutting_down_count_for_nothing() {
        for (code, signing_out) in [(0, false), (1, true), (0x4001_0004, false), (0xC000_013A, false)] {
            assert_eq!(Judge::default().look(S(1), false, Some(code), signing_out), Some(Start::Ended));
        }
        let mut state = State::default().of("0.2.0");
        for _ in 0..10 {
            assert_eq!(state.after(Start::Ended), Next::Later);
        }
        assert_eq!(state.failed, 0);
    }

    #[test]
    fn it_goes_back_after_three_failed_starts_also_over_several_sign_ins() {
        let mut state = State::default().of("0.2.0");
        assert_eq!(state.after(Start::Failed), Next::OpenAgain);
        assert_eq!(state.after(Start::Ended), Next::Later);
        let kept = serde_json::to_vec(&state).unwrap();
        let mut state = serde_json::from_slice::<State>(&kept).unwrap().of("0.2.0");
        assert_eq!(state.after(Start::Failed), Next::OpenAgain);
        assert_eq!(state.clone().after(Start::RanWell), Next::Settled);
        assert_eq!(state.after(Start::Failed), Next::GoBack);
        // The next version starts over.
        assert_eq!(state.of("0.2.1").failed, 0);
    }
}
