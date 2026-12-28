// SPDX-License-Identifier: GPL-3.0-or-later
// Additional permission: LICENSES/APP-STORE-EXCEPTION.md
//! Puts the files of one version in the place of another's, by renaming, so no file is ever half
//! written. Cut off anywhere (a power cut, a shutdown), calling it again goes on from there.
//!
//! What's replaced goes to a folder of its own beside it, so a swap can be undone: right away
//! when a file is held, or later, to go back to the version before.

use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// The app. It goes last: it knows its version, so while the old one is there the update is
/// offered again.
pub const APP_EXE: &str = "nectarlink-desktop.exe";
/// In the install folder: the version that's put in its place.
pub const NEW: &str = "new";
/// In the install folder: what was replaced.
pub const PREVIOUS: &str = "previous";
/// In the install folder: a version that didn't run, taken out for the one before.
pub const UNDONE: &str = "undone";
/// In the install folder: the names of what [`NEW`] added, one a line. Going back takes them out:
/// Qt loads every plugin it finds.
pub const ADDED: &str = "previous.added";
/// What older versions had and newer ones don't. Qt loads every plugin it finds.
const NO_LONGER: [&str; 3] = ["tls", "networkinformation", "Qt6Svg.dll"];
/// How long to wait in all for whatever has a file open, such as a virus scanner. A DLL a program
/// has loaded can be renamed, but not a file that's held open, nor a folder with one in it.
const WAIT: Duration = Duration::from_secs(20);

/// How a swap ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Swapped {
    /// All of it is in place.
    Done,
    /// A file was held: everything is as it was.
    Undone,
    /// A file was held on the way back too. Calling it again goes on with it.
    Stuck,
}

/// Puts the version in [`NEW`] in the place of the one in `live`, which goes to [`PREVIOUS`].
/// Call [`note_added`] first.
pub fn forward(live: &Path) -> io::Result<Swapped> {
    let gone = NO_LONGER.map(str::to_owned);
    put_in_place(live, &live.join(NEW), &live.join(PREVIOUS), &gone, WAIT)
}

/// Puts the version in [`PREVIOUS`] back. The one in `live` goes to [`UNDONE`].
pub fn back(live: &Path) -> io::Result<Swapped> {
    let added = std::fs::read_to_string(live.join(ADDED)).unwrap_or_default();
    let added: Vec<String> = added.lines().filter(|name| is_plain(name)).map(str::to_owned).collect();
    put_in_place(live, &live.join(PREVIOUS), &live.join(UNDONE), &added, WAIT)
}

/// A name in the folder itself, never a path out of it.
fn is_plain(name: &str) -> bool {
    !name.is_empty() && !matches!(name, "." | "..") && !name.contains(['/', '\\', ':'])
}

/// Notes which names in [`NEW`] aren't in `live` yet. Before the first file moves.
pub fn note_added(live: &Path) -> io::Result<()> {
    let mut added = Vec::new();
    for entry in std::fs::read_dir(live.join(NEW))? {
        let name = entry?.file_name();
        if !exists(&live.join(&name)) {
            added.push(name.to_string_lossy().into_owned());
        }
    }
    added.sort();
    std::fs::write(live.join(ADDED), added.join("\n"))
}

/// Puts everything in `from` in its place in `live`, and what was there in `aside`, with what's
/// `gone` in this version.
fn put_in_place(
    live: &Path,
    from: &Path,
    aside: &Path,
    gone: &[String],
    wait: Duration,
) -> io::Result<Swapped> {
    let mut names = match std::fs::read_dir(from) {
        Ok(entries) => entries.map(|e| e.map(|e| e.file_name())).collect::<io::Result<Vec<_>>>()?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Swapped::Done),
        Err(e) => return Err(e),
    };
    std::fs::create_dir_all(aside)?;
    names.sort_by_key(|name| (name.eq_ignore_ascii_case(APP_EXE), name.clone()));
    let mut waiter = Waiter { left: wait };
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut step = |from: PathBuf, to: PathBuf, moved: &mut Vec<(PathBuf, PathBuf)>| {
        waiter.rename(&from, &to).map(|()| moved.push((from, to)))
    };
    let done = (|| {
        for name in gone {
            if exists(&live.join(name)) && !exists(&from.join(name)) && !exists(&aside.join(name)) {
                step(live.join(name), aside.join(name), &mut moved)?;
            }
        }
        for name in &names {
            // Not there: cut off between the two last time.
            if exists(&live.join(name)) {
                step(live.join(name), free_name(&aside.join(name)), &mut moved)?;
            }
            step(from.join(name), live.join(name), &mut moved)?;
        }
        Ok::<(), io::Error>(())
    })();
    let Err(e) = done else {
        // Empty by now.
        let _ = std::fs::remove_dir(from);
        return Ok(Swapped::Done);
    };
    tracing::warn!(error = %e, "a file is held; putting the old ones back");
    let mut waiter = Waiter { left: wait };
    let mut result = Swapped::Undone;
    for (from, to) in moved.into_iter().rev() {
        if waiter.rename(&to, &from).is_err() {
            result = Swapped::Stuck;
        }
    }
    if result == Swapped::Undone {
        let _ = std::fs::remove_dir(aside);
    }
    Ok(result)
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// `path`, or with a number after it when something has that name.
fn free_name(path: &Path) -> PathBuf {
    let numbered = (1..).map(|n| {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".{n}"));
        PathBuf::from(name)
    });
    std::iter::once(path.to_owned()).chain(numbered).find(|path| !exists(path)).unwrap_or_default()
}

/// Renames, waiting while a file is held, for so long in all.
struct Waiter {
    left: Duration,
}

impl Waiter {
    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        #[cfg(feature = "test-feed")]
        crate::test_feed::maybe_stop();
        loop {
            match std::fs::rename(from, to) {
                Err(e) if e.kind() != io::ErrorKind::NotFound && !self.left.is_zero() => {
                    let since = Instant::now();
                    std::thread::sleep(Duration::from_millis(500).min(self.left));
                    self.left = self.left.saturating_sub(since.elapsed());
                }
                done => return done,
            }
        }
    }
}

/// Removes the folder `dir` in `live`. A file Windows still has loaded (the camera service keeps
/// the old webcam DLL) can't go: it's moved out, to `<name>.<n>.old` in `live`, and handed to
/// `later`, which has it deleted at the next restart. So the folder's name is free again.
pub fn clear(live: &Path, dir: &str, later: impl Fn(&Path)) -> io::Result<()> {
    let dir = live.join(dir);
    if std::fs::remove_dir_all(&dir).is_ok() || !exists(&dir) {
        return Ok(());
    }
    for entry in std::fs::read_dir(&dir)?.flatten() {
        let path = entry.path();
        let gone = if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        if gone.is_err() {
            let mut name = entry.file_name();
            name.push(".1.old");
            let mut to = live.join(&name);
            for n in 2.. {
                if !exists(&to) {
                    break;
                }
                let mut name = entry.file_name();
                name.push(format!(".{n}.old"));
                to = live.join(name);
            }
            std::fs::rename(&path, &to)?;
            later(&to);
        }
    }
    std::fs::remove_dir_all(&dir)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// Every file below `dir`, with what's in it.
    fn files(dir: &Path) -> BTreeMap<String, String> {
        fn walk(dir: &Path, below: &str, found: &mut BTreeMap<String, String>) {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = format!("{below}{}", entry.file_name().to_string_lossy());
                if entry.path().is_dir() {
                    walk(&entry.path(), &format!("{name}/"), found);
                } else {
                    found.insert(name, std::fs::read_to_string(entry.path()).unwrap());
                }
            }
        }
        let mut found = BTreeMap::new();
        walk(dir, "", &mut found);
        found
    }

    fn write(dir: &Path, files: &[(&str, &str)]) {
        for (name, text) in files {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }

    const OLD: &[(&str, &str)] =
        &[(APP_EXE, "old"), ("Qt6Core.dll", "old"), ("platforms/qwindows.dll", "old"), ("tls/a.dll", "old")];
    const NEWER: &[(&str, &str)] =
        &[(APP_EXE, "new"), ("Qt6Core.dll", "new"), ("platforms/qwindows.dll", "new"), ("Qt6New.dll", "new")];

    fn installed() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), OLD);
        write(dir.path(), &[("update.log", "kept")]);
        write(&dir.path().join(NEW), NEWER);
        let (new, previous) = (dir.path().join(NEW), dir.path().join(PREVIOUS));
        (dir, new, previous)
    }

    fn as_map(files: &[(&str, &str)]) -> BTreeMap<String, String> {
        files.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
    }

    fn forward_now(dir: &Path) -> Swapped {
        note_added(dir).unwrap();
        forward(dir).unwrap()
    }

    fn check_new(dir: &Path) {
        let mut all = files(dir);
        assert_eq!(all.remove(ADDED).as_deref(), Some("Qt6New.dll"));
        all.retain(|name, _| !name.starts_with("previous/"));
        assert_eq!(all.remove("update.log").as_deref(), Some("kept"));
        assert_eq!(all, as_map(NEWER));
        assert_eq!(files(&dir.join(PREVIOUS)), as_map(OLD));
        assert!(!dir.join(NEW).exists());
    }

    #[test]
    fn the_new_version_takes_the_place_of_the_old_one_which_is_kept() {
        let (dir, _, _) = installed();
        assert_eq!(forward_now(dir.path()), Swapped::Done);
        check_new(dir.path());
        // Nothing left to do.
        assert_eq!(forward(dir.path()).unwrap(), Swapped::Done);
        check_new(dir.path());
    }

    /// Back at the old version, with nothing of the new one but what's in [`UNDONE`].
    fn check_old(dir: &Path) {
        let mut all = files(dir);
        assert_eq!(all.remove("update.log").as_deref(), Some("kept"));
        all.remove(ADDED);
        all.retain(|name, _| !name.starts_with("undone/"));
        assert_eq!(all, as_map(OLD));
        assert_eq!(files(&dir.join(UNDONE)), as_map(NEWER));
        assert!(!dir.join(PREVIOUS).exists());
    }

    #[test]
    fn going_back_leaves_exactly_the_old_version() {
        let (dir, _, _) = installed();
        forward_now(dir.path());
        assert_eq!(back(dir.path()).unwrap(), Swapped::Done);
        check_old(dir.path());
        assert_eq!(back(dir.path()).unwrap(), Swapped::Done);
        check_old(dir.path());
    }

    #[test]
    fn going_back_can_be_cut_off_after_any_step() {
        let steps = [
            ("Qt6New.dll", "undone/Qt6New.dll"),
            ("Qt6Core.dll", "undone/Qt6Core.dll"),
            ("previous/Qt6Core.dll", "Qt6Core.dll"),
            ("platforms", "undone/platforms"),
            ("previous/platforms", "platforms"),
            ("previous/tls", "tls"),
            (APP_EXE, "undone/nectarlink-desktop.exe"),
            ("previous/nectarlink-desktop.exe", APP_EXE),
        ];
        for done in 0..=steps.len() {
            let (dir, _, _) = installed();
            forward_now(dir.path());
            std::fs::create_dir(dir.path().join(UNDONE)).unwrap();
            for (from, to) in &steps[..done] {
                std::fs::rename(dir.path().join(from), dir.path().join(to)).unwrap();
            }
            assert_eq!(back(dir.path()).unwrap(), Swapped::Done, "after {done}");
            check_old(dir.path());
        }
    }

    #[test]
    fn a_list_of_what_was_added_reaches_nothing_outside_the_folder() {
        for name in ["", ".", "..", "../x", r"..\x", "C:x", "/etc"] {
            assert!(!is_plain(name), "{name}");
        }
        assert!(is_plain("Qt6New.dll"));
    }

    /// The renames a whole swap makes, in order.
    fn renames() -> Vec<(PathBuf, PathBuf)> {
        let mut all = vec![("tls".into(), "previous/tls".into())];
        for name in ["Qt6Core.dll", "Qt6New.dll", "platforms", APP_EXE] {
            if name != "Qt6New.dll" {
                all.push((PathBuf::from(name), Path::new(PREVIOUS).join(name)));
            }
            all.push((Path::new(NEW).join(name), PathBuf::from(name)));
        }
        all
    }

    #[test]
    fn cut_off_after_any_step_it_goes_on_from_there() {
        for done in 0..=renames().len() {
            let (dir, _, previous) = installed();
            note_added(dir.path()).unwrap();
            std::fs::create_dir(&previous).unwrap();
            for (from, to) in &renames()[..done] {
                std::fs::rename(dir.path().join(from), dir.path().join(to)).unwrap();
            }
            assert_eq!(forward(dir.path()).unwrap(), Swapped::Done, "after {done}");
            check_new(dir.path());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_held_file_puts_everything_back() {
        use std::os::unix::fs::PermissionsExt;
        let lock = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let (dir, new, previous) = installed();
        let before = files(dir.path());
        // A folder that can't be written can't be moved to another one: its `..` would change.
        lock(&dir.path().join("platforms"), 0o555);
        if std::fs::write(dir.path().join("platforms/x"), "").is_ok() {
            return; // Root may do anything.
        }
        let swapped = put_in_place(dir.path(), &new, &previous, &[], Duration::from_millis(20)).unwrap();
        lock(&dir.path().join("platforms"), 0o755);
        assert_eq!(swapped, Swapped::Undone);
        assert_eq!(files(dir.path()), before);
        assert!(!previous.exists());
    }

    #[test]
    fn a_folder_is_cleared_for_the_next_one() {
        let (dir, _, previous) = installed();
        forward_now(dir.path());
        clear(dir.path(), PREVIOUS, |_| panic!("nothing is held")).unwrap();
        assert!(!previous.exists());
        clear(dir.path(), PREVIOUS, |_| ()).unwrap();
        assert_eq!(files(dir.path()).get(APP_EXE).map(String::as_str), Some("new"));
    }
}
