// SPDX-License-Identifier: GPL-3.0-or-later
// Additional permission: LICENSES/APP-STORE-EXCEPTION.md
//! Installing the latest release, with administrator rights: what the update task runs as SYSTEM,
//! and what the administrator prompt runs where there's no task.
//!
//! It takes nothing from the user: it reads the signed feed itself, installs only an official
//! build that's newer than the installed one and matches its SHA-256, and runs a copy of the
//! installer that only administrators can change. What it did goes to `update.log` and
//! `update-result.json` in the install folder.

use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};

use crate::{
    download::download_verified,
    feed, installed,
    offer::{self, Update},
    result::{self, Outcome},
    shared,
    version::{self, Channel},
    win::{http, registry},
};

/// What the task runs.
pub const SERVICE_ARG: &str = "--service";
/// What the administrator prompt runs: `--elevated <channel>`.
pub const ELEVATED_ARG: &str = "--elevated";
/// How the folders this downloads into start.
const SERVICE_DIR_PREFIX: &str = "nectarlink-update-";
/// How long to wait for the app's answer: the trial, and copying the data for it.
const ANSWER_WITHIN: Duration = Duration::from_secs(180);
/// What setup says when it can't unpack beside the version that runs (`nectarlink.nsi`): the folder
/// has to be made new first, which ends the app.
const NO_ROOM_FOR_A_TRIAL: i32 = 4;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The task's job.
pub fn run_task() -> ExitCode {
    let Some(install) = Install::here() else { return ExitCode::FAILURE };
    if let Some(why) = shared::machine_auto().refusal() {
        install.log(why);
        // The app that asked waits to hear.
        install.note("", Outcome::Refused);
        return ExitCode::SUCCESS;
    }
    install.latest(shared::read_service_channel())
}

/// The same after the administrator prompt, on the channel the user follows.
pub fn run_elevated(channel: &str) -> ExitCode {
    Install::here().map_or(ExitCode::FAILURE, |install| install.latest(Channel::parse(channel)))
}

/// The installation this program belongs to.
struct Install {
    dir: PathBuf,
    /// The version that's installed.
    version: String,
}

impl Install {
    fn here() -> Option<Install> {
        let install = Install { dir: installed::own_folder()?, version: registry::installed_version()? };
        http::name_as(&install.version);
        Some(install)
    }

    fn log(&self, message: &str) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let line = format!("[{}] {message}\n", now.map_or(0, |d| d.as_secs()));
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("update.log"))
            .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
    }

    fn note(&self, to: &str, outcome: Outcome) {
        if let Err(e) = result::note(&self.dir, &self.version, to, outcome) {
            self.log(&format!("couldn't note the result: {e}"));
        }
    }

    /// It stops here, with the version that's installed as it was.
    fn stopped(&self, to: &str, outcome: Outcome, why: &str) -> ExitCode {
        self.log(&if to.is_empty() { why.to_owned() } else { format!("{to} not installed: {why}") });
        self.note(to, outcome);
        ExitCode::FAILURE
    }

    fn latest(&self, channel: Option<Channel>) -> ExitCode {
        let channel = channel.unwrap_or_else(|| version::channel_of(&self.version));
        let fetch = |channel| feed::fetch(channel, None, &http::get_fresh);
        let update = match offer::latest_for(channel, &self.version, offer::install_suffixes(), fetch) {
            Ok(Some(update)) => update,
            Ok(None) => {
                self.log("up to date");
                self.note("", Outcome::Refused);
                return ExitCode::SUCCESS;
            }
            Err(e) => return self.stopped("", Outcome::Check, &format!("couldn't check: {e}")),
        };
        let to = &update.version;
        if let Err(why) =
            offer::service_accepts_for(&update, channel, &self.version, offer::install_suffixes())
        {
            return self.stopped(to, Outcome::Refused, why);
        }
        let dir = match service_dir() {
            Ok(dir) => dir,
            Err(e) => {
                return self.stopped(to, Outcome::NoFolder, &format!("no folder for the download: {e}"));
            }
        };
        let installed = self.install(&update, &dir);
        let _ = std::fs::remove_dir_all(&dir);
        installed
    }

    fn install(&self, update: &Update, dir: &Path) -> ExitCode {
        let to = &update.version;
        // Held until setup is done with it, so what was checked is what runs, both times.
        let verified = match download_verified(update, dir) {
            Ok(verified) => verified,
            Err(e) => return self.stopped(to, Outcome::Download, &e),
        };
        if let Err(stopped) = self.unpack_and_try(&verified.path, to) {
            return stopped;
        }
        self.log(&format!("installing {to}"));
        self.note(to, Outcome::Installing);
        match setup(&verified.path, None) {
            // It wrote that it's finished.
            Ok(Some(0)) => ExitCode::SUCCESS,
            Ok(code) => self.setup_failed(to, code),
            Err(e) => self.stopped(to, Outcome::NotStarted, &format!("couldn't start the installer: {e}")),
        }
    }

    /// Setup stopped. It wrote why, unless something ended it.
    fn setup_failed(&self, to: &str, code: Option<i32>) -> ExitCode {
        let wrote = result::last(&self.dir).map(|last| last.outcome).filter(|outcome| outcome.is_final());
        self.stopped(to, wrote.unwrap_or(Outcome::Other), &format!("setup ended with {code:?}"))
    }

    /// Has the checked installer unpack beside the version that runs, and waits until the app tried
    /// that. On an error it's as if there had been no update.
    fn unpack_and_try(&self, installer: &Path, to: &str) -> Result<(), ExitCode> {
        self.note(to, Outcome::Unpacking);
        match setup(installer, Some("/UNPACK")) {
            Ok(Some(0)) => {}
            Ok(Some(NO_ROOM_FOR_A_TRIAL)) => {
                self.log("installing without a trial");
                return Ok(());
            }
            Ok(code) => return Err(self.setup_failed(to, code)),
            Err(e) => {
                let why = format!("couldn't start the installer: {e}");
                return Err(self.stopped(to, Outcome::NotStarted, &why));
            }
        }
        self.log(&format!("unpacked {to}; waiting for its trial"));
        self.ask_for_a_trial(to).map_err(|outcome| {
            // The room it takes, and what a setup run by hand would go on with.
            if let Err(e) = setup(installer, Some("/DISCARD")) {
                self.log(&format!("couldn't remove what was unpacked: {e}"));
            }
            let why = if outcome == Outcome::Trial { "it doesn't run here" } else { "nobody tried it" };
            self.stopped(to, outcome, why)
        })
    }

    /// Says that `to` is unpacked and waits for the app's answer (its `updater/trial.rs`).
    fn ask_for_a_trial(&self, to: &str) -> Result<(), Outcome> {
        let file = shared::trial_file();
        // One from before isn't about this one, even for the same version.
        if file.symlink_metadata().is_ok() {
            std::fs::remove_file(&file).map_err(|_| Outcome::NoAnswer)?;
        }
        self.note(to, Outcome::Unpacked);
        let asked = Instant::now();
        while asked.elapsed() < ANSWER_WITHIN {
            std::thread::sleep(Duration::from_millis(500));
            match shared::read_small_file(&file).and_then(|answer| shared::read_trial_answer(&answer, to)) {
                Some(true) => return Ok(()),
                Some(false) => return Err(Outcome::Trial),
                None => {}
            }
        }
        Err(Outcome::NoAnswer)
    }
}

/// Runs setup silently and waits for its exit code. Not from the install folder: setup can't put a
/// new folder in place of one something runs in.
fn setup(installer: &Path, argument: Option<&str>) -> std::io::Result<Option<i32>> {
    let mut cmd = std::process::Command::new(installer);
    cmd.arg("/S").args(argument).creation_flags(CREATE_NO_WINDOW);
    if let Some(folder) = installer.parent() {
        cmd.current_dir(folder);
    }
    cmd.status().map(|status| status.code())
}

/// Removes the folders earlier runs downloaded into: only ours, never through
/// a link. On Windows only folders that only administrators can change, the
/// way [`service_dir`] makes them: users may add folders to Windows' `Temp`,
/// and theirs are left alone.
fn remove_old_service_dirs(parent: &Path) {
    let Ok(entries) = std::fs::read_dir(parent) else { return };
    for entry in entries.flatten() {
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir() && !t.is_symlink());
        if is_dir
            && entry.file_name().to_string_lossy().starts_with(SERVICE_DIR_PREFIX)
            && made_by_service(&entry.path())
        {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Made by [`service_dir`]: only administrators can change it.
fn made_by_service(dir: &Path) -> bool {
    crate::win::admin_folder::is_admin_only(dir)
}

/// A name for a new download folder nobody can guess.
fn new_service_dir_name() -> std::io::Result<String> {
    let mut random = [0u8; 8];
    if !crate::win::secure_random(&mut random) {
        return Err(std::io::Error::other("no secure random source"));
    }
    Ok(format!("{SERVICE_DIR_PREFIX}{}", random.iter().map(|b| format!("{b:02x}")).collect::<String>()))
}

/// Where [`service_dir`] may make its folder, best first: Windows' own
/// `SystemTemp` (Windows 11, and Windows 10 updated since 2023), then
/// Windows' `Temp`, where users may add things but can't change or remove
/// what others made there. Both under the Windows folder as Windows reports
/// it. Never the user's temp folder, which they can change, nor anywhere the
/// environment points.
fn service_parents(windows: &Path) -> [PathBuf; 2] {
    [windows.join("SystemTemp"), windows.join("Temp")]
}

/// A new, empty folder for the download that only SYSTEM and administrators
/// can change, in the first of [`service_parents`] that only they can
/// change too. None at all: the update isn't installed. Earlier runs' folders
/// there are removed first.
fn service_dir() -> std::io::Result<PathBuf> {
    use crate::win::admin_folder;
    let windows =
        admin_folder::windows_dir().ok_or_else(|| std::io::Error::other("Windows didn't say where it is"))?;
    let name = new_service_dir_name()?;
    let mut tried = Vec::new();
    for parent in service_parents(&windows) {
        if !admin_folder::is_admin_only(&parent) {
            tried.push(format!("{}: missing, or others can change it", parent.display()));
            continue;
        }
        remove_old_service_dirs(&parent);
        match admin_folder::create(&parent, &name) {
            Ok(dir) => return Ok(dir),
            Err(e) => tried.push(e.to_string()),
        }
    }
    Err(std::io::Error::other(tried.join("; ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_service_folder_is_under_the_windows_folder_and_never_the_users_temp() {
        let parents = service_parents(Path::new(r"C:\Windows"));
        assert_eq!(parents, [PathBuf::from(r"C:\Windows\SystemTemp"), PathBuf::from(r"C:\Windows\Temp")]);
        let windows = crate::win::admin_folder::windows_dir().unwrap();
        let user_temp = std::env::temp_dir();
        for parent in service_parents(&windows) {
            assert!(parent.starts_with(&windows), "{}", parent.display());
            assert!(!parent.starts_with(&user_temp), "{}", parent.display());
        }
    }

    #[test]
    fn download_folders_someone_else_made_are_left_alone() {
        let parent = tempfile::tempdir().unwrap();
        let theirs = parent.path().join(format!("{SERVICE_DIR_PREFIX}0011223344556677"));
        std::fs::create_dir(&theirs).unwrap();
        std::fs::write(theirs.join("keep.txt"), "mine").unwrap();
        remove_old_service_dirs(parent.path());
        assert!(theirs.join("keep.txt").is_file());
    }

    #[test]
    fn download_folder_names_are_new_each_time() {
        let a = new_service_dir_name().unwrap();
        let b = new_service_dir_name().unwrap();
        assert!(a.starts_with(SERVICE_DIR_PREFIX) && a.len() == SERVICE_DIR_PREFIX.len() + 16, "{a}");
        assert_ne!(a, b);
    }
}
