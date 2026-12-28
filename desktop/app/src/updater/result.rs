// SPDX-License-Identifier: GPL-3.0-or-later
// Additional permission: LICENSES/APP-STORE-EXCEPTION.md
//! How the last update went: `update-result.json` beside the program, where
//! only administrators can write. The update task writes it, and setup
//! (`nectarlink.nsi`, `UpdateResult`) once it has started. Settings and
//! problem reports show it, and the daily count has its [`Outcome`] and
//! nothing else of it.

use std::path::{Path, PathBuf};

use nectarlink_core::diag::health::{self, Code, Feature};
use serde::{Deserialize, Serialize};

use super::Stopped;
use crate::i18n::tr;

/// Beside the program. Setup writes it too.
const FILE: &str = "update-result.json";

/// How an update ended. The names are in the file, which another version may
/// have written: never change one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Setup runs, or was cut off.
    Installing,
    Worked,
    /// The feed couldn't be read.
    Check,
    /// The build found isn't one to install.
    Refused,
    /// No folder only administrators can change for the download.
    NoFolder,
    /// Not downloaded, or not the file the feed names.
    Download,
    /// Setup didn't start.
    NotStarted,
    NoSpace,
    /// Another program had one of the files open.
    InUse,
    /// Setup couldn't unpack its files.
    Unpack,
    /// Setup unpacks the new version beside the old one, or was cut off there.
    Unpacking,
    /// The new version is unpacked and waits to be tried (`trial.rs`), or was cut off there.
    Unpacked,
    /// The new version didn't run on this PC. Nothing was changed.
    Trial,
    /// Nobody tried it: no copy of the app was there to.
    NoAnswer,
    /// Setup stopped for a reason of its own, or a newer version wrote one this doesn't know.
    #[serde(other)]
    Other,
}

impl Outcome {
    /// What the daily count and the report's health lines say.
    fn code(self) -> Code {
        match self {
            Outcome::Unpacking | Outcome::Unpacked | Outcome::Installing => Code::Interrupted,
            Outcome::Worked => Code::Ok,
            Outcome::Check => Code::Unreachable,
            Outcome::Refused => Code::Rejected,
            Outcome::NoFolder => Code::NoFolder,
            Outcome::Download => Code::Download,
            Outcome::NotStarted => Code::NotStarted,
            Outcome::NoSpace => Code::NoSpace,
            Outcome::InUse => Code::InUse,
            Outcome::Unpack => Code::Unpack,
            Outcome::Trial => Code::Trial,
            Outcome::NoAnswer => Code::NoAnswer,
            Outcome::Other => Code::Other,
        }
    }

    /// Why it didn't install, for the user; empty when it did.
    pub(super) fn reason(self) -> String {
        match self {
            Outcome::Worked => String::new(),
            Outcome::Check => tr!("Updater", "NectarLink couldn't look for it online."),
            Outcome::Download => tr!("Updater", "It couldn't be downloaded."),
            Outcome::NoSpace => tr!("Updater", "There wasn't enough free space on your drive."),
            Outcome::InUse => tr!("Updater", "Another program was using NectarLink's files."),
            Outcome::Trial => tr!("Updater", "The new version didn't run on this PC."),
            Outcome::Installing
            | Outcome::Unpacking
            | Outcome::Unpacked
            | Outcome::NoAnswer
            | Outcome::Refused
            | Outcome::NoFolder
            | Outcome::NotStarted
            | Outcome::Unpack
            | Outcome::Other => tr!("Updater", "Setup couldn't finish."),
        }
    }

    /// For the notice right after it failed, where there's more to say than "try again".
    pub(super) fn stopped(self) -> Option<Stopped> {
        match self {
            Outcome::NoSpace => Some(Stopped::NoSpace),
            Outcome::InUse => Some(Stopped::InUse),
            Outcome::Trial => Some(Stopped::Trial),
            _ => None,
        }
    }
}

/// The last update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Last {
    /// The version it was to replace. Empty when that isn't known.
    #[serde(default)]
    pub from: String,
    /// The version it was to bring. Empty when none was found.
    #[serde(default)]
    pub to: String,
    pub outcome: Outcome,
    /// When, in Unix seconds: when the file was written.
    #[serde(skip)]
    pub at: u64,
}

fn file() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.with_file_name(FILE))
}

fn read_from(path: &Path) -> Option<Last> {
    let at = std::fs::metadata(path).and_then(|meta| meta.modified()).ok()?;
    let mut last: Last = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    // Shown to the user and in reports: versions only.
    for version in [&mut last.from, &mut last.to] {
        if crate::version::compare(version, "0.0.0").is_none() || version.len() > 64 {
            version.clear();
        }
    }
    last.at = at.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    Some(last)
}

/// The last update on this PC, `None` when there was none (or before 0.1.9).
pub fn last() -> Option<Last> {
    read_from(&file()?)
}

fn write_to(path: &Path, from: &str, to: &str, outcome: Outcome) -> std::io::Result<()> {
    let last = Last { from: from.into(), to: to.into(), outcome, at: 0 };
    nectarlink_core::state_file::write_json(path, &last)
}

/// Notes how the update to `to` went. Needs administrator rights.
pub(super) fn note(to: &str, outcome: Outcome) {
    // Elsewhere the program is in a folder of the system's, which gets no file of ours.
    if !cfg!(windows) {
        return;
    }
    let written = file()
        .ok_or_else(|| std::io::Error::other("no folder"))
        .and_then(|path| write_to(&path, env!("CARGO_PKG_VERSION"), to, outcome));
    if let Err(e) = written {
        tracing::warn!(error = %e, "couldn't note how the update went");
    }
}

/// Counts it for the daily count: `worked`, or the reason it didn't.
pub(super) fn count(outcome: Outcome) {
    health::count(Feature::AppUpdate, outcome.code());
}

/// The last update for Settings: the version, when, and why it didn't install (empty when it
/// did), as JSON. Empty when there was none, or there's no version to name.
pub fn last_update_json() -> String {
    let Some(last) = last().filter(|last| !last.to.is_empty()) else { return String::new() };
    serde_json::json!({ "version": last.to, "at": last.at, "why": last.outcome.reason() }).to_string()
}

/// One line for a problem report: `no_space (0.1.8 to 0.1.9, 3 days ago)`.
pub fn for_report(last: &Last, now: u64) -> String {
    let outcome = serde_json::to_value(last.outcome).ok();
    let outcome = outcome.as_ref().and_then(|name| name.as_str()).unwrap_or("other");
    let or_unknown = |version: &str| if version.is_empty() { "?".to_owned() } else { version.to_owned() };
    let days = now.saturating_sub(last.at) / 86_400;
    format!("{outcome} ({} to {}, {days} days ago)", or_unknown(&last.from), or_unknown(&last.to))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_is_read_back_with_the_time_it_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        assert_eq!(read_from(&path), None);
        write_to(&path, "0.1.8", "0.1.9", Outcome::NoSpace).unwrap();
        let last = read_from(&path).unwrap();
        assert_eq!((last.from.as_str(), last.to.as_str()), ("0.1.8", "0.1.9"));
        assert_eq!(last.outcome, Outcome::NoSpace);
        assert!(last.at > 1_700_000_000);
        assert_eq!(for_report(&last, last.at + 3 * 86_400), "no_space (0.1.8 to 0.1.9, 3 days ago)");
    }

    #[test]
    fn what_setup_writes_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        // `UpdateResult` in nectarlink.nsi. A first install has no version before it.
        std::fs::write(&path, r#"{"from":"","to":"0.1.9-nightly.3","outcome":"in_use"}"#).unwrap();
        let last = read_from(&path).unwrap();
        assert_eq!((last.from.as_str(), last.to.as_str()), ("", "0.1.9-nightly.3"));
        assert_eq!(last.outcome, Outcome::InUse);
        // From a version after this one: still a result, and nothing but versions is shown.
        std::fs::write(&path, r#"{"from":"<b>","to":"0.2.0","outcome":"moon_phase","more":1}"#).unwrap();
        let last = read_from(&path).unwrap();
        assert_eq!((last.from.as_str(), last.to.as_str(), last.outcome), ("", "0.2.0", Outcome::Other));
        assert!(for_report(&last, 0).starts_with("other (? to 0.2.0"));
        std::fs::write(&path, "{").unwrap();
        assert_eq!(read_from(&path), None);
    }

    #[test]
    fn only_a_version_that_stayed_has_no_reason() {
        for outcome in [Outcome::Installing, Outcome::Check, Outcome::Download, Outcome::Other] {
            assert!(!outcome.reason().is_empty() && outcome.code().is_failure(), "{outcome:?}");
        }
        assert!(Outcome::Worked.reason().is_empty());
        assert_eq!(Outcome::Worked.code(), Code::Ok);
    }
}
