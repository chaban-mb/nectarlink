// SPDX-License-Identifier: GPL-3.0-or-later
// Additional permission: LICENSES/APP-STORE-EXCEPTION.md
//! What the app makes of how the last update went ([`nectarlink_update::result`]): the words for
//! Settings and the notice, and the code for the daily count.

use nectarlink_core::diag::health::{self, Code, Feature};
pub use nectarlink_update::result::{Last, Outcome, for_report};

use super::Stopped;
use crate::i18n::tr;

/// The last update on this PC, `None` when there was none (or before 0.1.9).
pub fn last() -> Option<Last> {
    nectarlink_update::result::last(std::env::current_exe().ok()?.parent()?)
}

/// What the daily count and the report's health lines say.
fn code(outcome: Outcome) -> Code {
    match outcome {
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
        Outcome::WentBack => Code::WentBack,
        Outcome::TakenBack => Code::TakenBack,
        Outcome::Other => Code::Other,
    }
}

/// Why it didn't install, for the user; empty when it did.
pub(super) fn reason(outcome: Outcome) -> String {
    match outcome {
        Outcome::Worked => String::new(),
        Outcome::Check => tr!("Updater", "NectarLink couldn't look for it online."),
        Outcome::Download => tr!("Updater", "It couldn't be downloaded."),
        Outcome::NoSpace => tr!("Updater", "There wasn't enough free space on your drive."),
        Outcome::InUse => tr!("Updater", "Another program was using NectarLink's files."),
        Outcome::Trial => tr!("Updater", "The new version didn't run on this PC."),
        Outcome::WentBack => tr!("Updater", "It didn't start on this PC, so the version before is back."),
        Outcome::TakenBack => tr!("Updater", "You went back to the version before."),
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
pub(super) fn stopped(outcome: Outcome) -> Option<Stopped> {
    match outcome {
        Outcome::NoSpace => Some(Stopped::NoSpace),
        Outcome::InUse => Some(Stopped::InUse),
        Outcome::Trial => Some(Stopped::Trial),
        _ => None,
    }
}

/// Counts it for the daily count: `worked`, or the reason it didn't.
pub(super) fn count(outcome: Outcome) {
    health::count(Feature::AppUpdate, code(outcome));
}

/// The last update for Settings: the version, when, and why it didn't install (empty when it
/// did), as JSON. Empty when there was none, or there's no version to name.
pub fn last_update_json() -> String {
    let Some(last) = last().filter(|last| !last.to.is_empty()) else { return String::new() };
    serde_json::json!({ "version": last.to, "at": last.at, "why": reason(last.outcome) }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_version_that_stayed_has_no_reason() {
        for outcome in
            [Outcome::Installing, Outcome::Check, Outcome::Download, Outcome::Trial, Outcome::Other]
        {
            assert!(!reason(outcome).is_empty() && code(outcome).is_failure(), "{outcome:?}");
        }
        assert!(reason(Outcome::Worked).is_empty());
        assert_eq!(code(Outcome::Worked), Code::Ok);
    }
}
