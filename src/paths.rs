//! Where StrCu keeps settings, macros and the log, and how that folder is protected.
//!
//! StrCu runs as a service with the computer's rights, and its settings hold the password hash, the phones and
//! the tunnel token: a service that reads what a user may rewrite hands that user the computer. So the folder
//! is `%ProgramData%\StrCu`, writable by the system and administrators only. 1.x's folder
//! (`%LOCALAPPDATA%\strcu`) is copied over once.
//!
//! Only the computer closes it, every time the service starts. StrCu started by a person must go on writing
//! there, and is no danger: what reads the settings then runs as that same person.
//!
//! A rule is not enough: any user may create a folder in `%ProgramData%`, and its owner can always open it
//! again. So the computer also takes the folder and everything in it, and one it finds under somebody else's
//! name is moved out of the way rather than used.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result};

use crate::sys::acl::{CLOSED, READABLE, owner_of, set_rule, tree};
use crate::sys::folders;
use crate::sys::token::{computer, trusted};

/// The files 1.x kept, settings first, so a half-finished copy still lets people sign in. `cloudflared` and
/// `macro-shots` are folders.
const FROM_1X: [&str; 6] =
    ["config.json", "macros.json", "cloudflared-token.txt", "actions.log", "actions.old.log", "macro-shots"];

/// `%ProgramData%\StrCu` (or `StrCuDev` in a development build).
pub fn data_dir() -> PathBuf {
    folders::data(crate::brand::KEY)
}

/// What getting the folder ready came to, kept until the service has a log to write it in (svc.rs).
#[derive(Default, Debug)]
pub struct Prepared {
    /// What was taken over from a 1.x install
    pub copied: Vec<String>,
    /// A folder under somebody else's name, moved out of the way under this one
    pub moved_aside: Option<String>,
}

/// How the computer closes the folder: the owner, the rule and the owners it trusts, in one place so a test
/// can be the computer without being one.
#[derive(Clone, Copy)]
struct Closing<'a> {
    /// Who the folder and everything in it is given to
    owner: &'a str,
    /// The one rule the folder and everything in it gets
    rule: &'a str,
    /// Owners a folder that is already there is allowed to have
    trusted: &'a [&'a str],
}

static PREPARED: OnceLock<Prepared> = OnceLock::new();

/// Gets the folder ready (the service only): one somebody else owns is moved aside, it is closed before
/// anything goes in, and what 1.x left is copied over.
pub fn prepare() -> Result<&'static Prepared> {
    // What owns the folder already may be one of these only: an owner can open what they own whenever they like
    let (owner, trusted) = (computer(), trusted());
    let trusted: Vec<&str> = trusted.iter().map(String::as_str).collect();
    let how = crate::ipc::as_system().then_some(Closing { owner: &owner, rule: CLOSED, trusted: &trusted });
    let done = prepare_in(&data_dir(), crate::brand::old_data_dir().as_deref(), how)?;
    Ok(PREPARED.get_or_init(|| done))
}

/// What `prepare` came to, for the service to write in its log once it has one.
pub fn prepared() -> Option<&'static Prepared> {
    PREPARED.get()
}

/// The worker only makes sure the folder is there. Closing it again would take the reading off the one file
/// the control window may look at, the one that says why a worker would not start (log.rs).
pub fn ensure() -> Result<()> {
    let dir = data_dir();
    if dir.exists() {
        return Ok(());
    }
    folders::create(&dir).with_context(|| format!("{}", dir.display()))
}

/// `how` is for the computer alone: closed by a person, the folder would shut this program out of its own
/// settings. `old` is where 1.x kept things, where there was one.
fn prepare_in(dir: &Path, old: Option<&Path>, how: Option<Closing>) -> Result<Prepared> {
    let Some(how) = how else {
        // Closed to us: the service set it up, and this is the folder as a user's program sees it
        if dir.exists() && std::fs::read_dir(dir).is_err() {
            return Ok(Prepared::default());
        }
        folders::create(dir).with_context(|| format!("{}", dir.display()))?;
        return Ok(Prepared { copied: old.map_or(Ok(Vec::new()), |old| migrate(old, dir))?, moved_aside: None });
    };
    let moved_aside = take_over(dir, how)?;
    folders::create(dir).with_context(|| format!("{}", dir.display()))?;
    // Closed before anything is written: a new folder in `%ProgramData%` inherits a rule that lets any user
    // write, and the settings must not sit in it even while they are copied
    set_tree(dir, how)?;
    Ok(Prepared { copied: old.map_or(Ok(Vec::new()), |old| migrate(old, dir))?, moved_aside })
}

/// A folder already there: returns the name it was moved to, or None when it was ours. Taking it first is
/// what lets us move it, whatever rule its maker left on it.
fn take_over(dir: &Path, how: Closing) -> Result<Option<String>> {
    if !dir.exists() || owner_of(dir).is_ok_and(|sid| how.trusted.contains(&sid.as_str())) {
        return Ok(None);
    }
    set_tree(dir, how)?;
    let aside = free_name(dir);
    std::fs::rename(dir, &aside).with_context(|| format!("{} -> {}", dir.display(), aside.display()))?;
    Ok(aside.file_name().map(|n| n.to_string_lossy().into_owned()))
}

/// `StrCu.untrusted-20261022-134501` beside the folder, or the next free name. What was in it is kept: it is
/// not ours to throw away, and it shows what was found.
fn free_name(dir: &Path) -> PathBuf {
    let name = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let stamp = crate::log::local_time().replace(['-', ':'], "").replace(' ', "-");
    let parent = dir.parent().unwrap_or(Path::new("."));
    let base = format!("{name}.untrusted-{stamp}");
    let mut at = parent.join(&base);
    let mut n = 2;
    while at.exists() {
        at = parent.join(format!("{base}-{n}"));
        n += 1;
    }
    at
}

/// Lets anybody here read one file in the closed folder: the service's log handover (log.rs), the only place
/// the window can read why the worker never came up. Nothing in it is secret.
pub fn let_anyone_read(file: &Path) -> Result<()> {
    set_rule(file, READABLE)
}

/// Writes a file whole or not at all (a new file beside it, onto the disk, then renamed into place): the
/// worker is stopped without warning at every sign-out, and half a settings file reads as no settings.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".new");
    let new = path.with_file_name(name);
    let mut how = std::fs::File::options();
    if cfg!(windows) {
        how.write(true).create(true).truncate(true);
    } else {
        // Made anew, never opened: on Linux the folder is the panel's own, and root writing here (`sudo strcu passwd`)
        // must not follow a link left under this name
        let _ = std::fs::remove_file(&new);
        how.write(true).create_new(true);
    }
    let written = how.open(&new).and_then(|mut f| {
        f.write_all(bytes)?;
        f.sync_all()
    });
    let done = written.and_then(|()| std::fs::rename(&new, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    done
}

/// A text file without the byte-order mark some editors add, so a settings file saved in one still reads.
pub fn read_text(path: &Path) -> std::io::Result<String> {
    let text = folders::read(path)?;
    Ok(match text.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_string(),
        None => text,
    })
}

/// Gives a folder and everything in it one owner and one rule, dropping any rule of their own, then opens
/// the one file the control window may read again (log.rs). On Linux that file is not in here (folders.rs
/// `service_log`), and whatever has its name is the panel's: nothing for root to open to everybody.
fn set_tree(dir: &Path, how: Closing) -> Result<()> {
    tree(dir, Some(how.owner), how.rule)?;
    let note = dir.join(crate::log::HANDOVER);
    if cfg!(windows) && note.exists() {
        let_anyone_read(&note)?;
    }
    Ok(())
}

/// Copies what 1.x left in `old` into `new` without overwriting anything, so a second start changes nothing.
fn migrate(old: &Path, new: &Path) -> Result<Vec<String>> {
    if !old.exists() || new.join("config.json").exists() {
        return Ok(Vec::new());
    }
    let mut done = Vec::new();
    for name in FROM_1X {
        let (from, to) = (old.join(name), new.join(name));
        if !from.exists() || to.exists() {
            continue;
        }
        if from.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            copy_file(&from, &to)?;
        }
        done.push(name.to_string());
    }
    Ok(done)
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let (f, t) = (e.path(), to.join(e.file_name()));
        if f.is_dir() {
            copy_dir(&f, &t)?;
        } else if !t.exists() {
            copy_file(&f, &t)?;
        }
    }
    Ok(())
}

/// Both paths in the message: a copy can fail for the file it reads or for the one it writes.
fn copy_file(from: &Path, to: &Path) -> Result<()> {
    std::fs::copy(from, to).with_context(|| format!("{} -> {}", from.display(), to.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("strcu-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_file_is_written_whole_and_nothing_is_left_beside_it() {
        let dir = temp("whole");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.json");
        write_atomic(&file, b"first").unwrap();
        write_atomic(&file, b"second, and longer than the first").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"second, and longer than the first");
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["config.json"], "no half-written file beside it");
        // Where it cannot be written, the old file stays as it was and nothing new is left either
        assert!(write_atomic(&dir.join("absent").join("config.json"), b"x").is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"second, and longer than the first");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_saved_with_a_mark_in_front_reads_as_it_is() {
        let dir = temp("bom");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.json");
        std::fs::write(&file, "\u{feff}{\"lan\":true}").unwrap();
        assert_eq!(read_text(&file).unwrap(), "{\"lan\":true}");
        std::fs::write(&file, "{}").unwrap();
        assert_eq!(read_text(&file).unwrap(), "{}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_settings_folder_is_not_the_one_the_user_can_write() {
        let dir = data_dir();
        assert!(dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case(crate::brand::KEY)), "{}", dir.display());
        assert_ne!(Some(dir), crate::brand::old_data_dir());
    }

    #[test]
    fn a_1x_install_is_copied_over_once() {
        let (old, new) = (temp("old"), temp("new"));
        std::fs::create_dir_all(old.join("macro-shots")).unwrap();
        std::fs::write(old.join("config.json"), "{\"lan\":true}").unwrap();
        std::fs::write(old.join("macros.json"), "[]").unwrap();
        std::fs::write(old.join("macro-shots").join("1.jpg"), "x").unwrap();
        std::fs::write(old.join("cloudflared.log"), "not ours").unwrap();
        std::fs::create_dir_all(&new).unwrap();

        let done = migrate(&old, &new).unwrap();
        assert_eq!(done, ["config.json", "macros.json", "macro-shots"]);
        assert_eq!(std::fs::read_to_string(new.join("config.json")).unwrap(), "{\"lan\":true}");
        assert!(new.join("macro-shots").join("1.jpg").exists());
        // Only what 1.x kept: a log cloudflared writes itself is left behind
        assert!(!new.join("cloudflared.log").exists());

        // A second start leaves the settings alone, even when they have changed since
        std::fs::write(new.join("config.json"), "{\"lan\":false}").unwrap();
        assert!(migrate(&old, &new).unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(new.join("config.json")).unwrap(), "{\"lan\":false}");

        let _ = std::fs::remove_dir_all(&old);
        let _ = std::fs::remove_dir_all(&new);
    }

    #[test]
    fn nothing_to_copy_from_a_computer_that_never_had_1x() {
        let (old, new) = (temp("absent"), temp("empty"));
        std::fs::create_dir_all(&new).unwrap();
        assert!(migrate(&old, &new).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&new);
    }
}

/// The rules a closed folder ends up with, as Windows writes them.
#[cfg(all(test, windows))]
mod closed {
    use super::tests::temp;
    use super::*;
    use crate::sys::acl::rule_of;
    use crate::sys::token::{ADMINS, SYSTEM};

    /// The tests run as a person, who can neither give things to the computer nor turn on `set_tree`'s rights,
    /// so they are the computer with their own name in its place; B11 tries the real one on a service.
    fn as_me<'a>(trusted: &'a [&'a str]) -> Closing<'a> {
        Closing { owner: me(), rule: CLOSED, trusted }
    }

    /// This test's own account, which it may hand things to.
    fn me() -> &'static str {
        static ME: OnceLock<String> = OnceLock::new();
        ME.get_or_init(|| crate::sys::token::own_sid().expect("this process has an account"))
    }

    /// The rule with this account in it too, so the test may move the folder as the computer would.
    fn mine_too() -> &'static str {
        static RULE: OnceLock<String> = OnceLock::new();
        RULE.get_or_init(|| format!("{CLOSED}(A;OICI;FA;;;{})", me()))
    }

    /// Opens a folder closed to the test again, so it can clear up (the rule only; the owner is ours already).
    fn open_again(dir: &Path) {
        tree(dir, None, "D:P(A;OICI;FA;;;WD)").expect("what we own is ours to open again");
    }

    #[test]
    fn only_the_computer_closes_the_folder() {
        // As a person: the folder stays ours to write, or StrCu could not keep its own settings
        let (mine, nothing) = (temp("mine"), temp("no-1x"));
        assert!(prepare_in(&mine, Some(&nothing), None).unwrap().copied.is_empty());
        std::fs::write(mine.join("config.json"), "{}").unwrap();
        assert!(std::fs::read_dir(&mine).is_ok());
        std::fs::remove_dir_all(&mine).unwrap();

        // As the computer: the system and the administrators, and nobody else at all
        let theirs = temp("theirs");
        let done = prepare_in(&theirs, Some(&nothing), Some(as_me(&[]))).unwrap();
        assert_eq!(done.moved_aside, None, "there was no folder there to move");
        let rule = rule_of(&theirs).unwrap();
        assert!(rule.starts_with("D:P"), "what the parent folder allows must not reach in: {rule}");
        assert!(rule.contains("(A;OICI;FA;;;SY)"), "the system may do anything: {rule}");
        assert!(rule.contains("(A;OICI;FA;;;BA)"), "so may the administrators: {rule}");
        assert_eq!(rule.matches('(').count(), 2, "and there is nobody else in there: {rule}");
        assert_eq!(owner_of(&theirs).unwrap(), me(), "and it belongs to whoever closed it");
        open_again(&theirs);
        std::fs::remove_dir_all(&theirs).unwrap();
    }

    #[test]
    fn the_folder_is_taken_over_whole() {
        // A folder with something of its own in it: a file anybody may write, in a folder of its own
        let (dir, nothing) = (temp("tree"), temp("no-1x"));
        let (inside, file) = (dir.join("cloudflared"), dir.join("cloudflared").join("theirs.txt"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::write(&file, "x").unwrap();
        set_rule(&inside, "D:P(A;OICI;FA;;;WD)").unwrap();
        set_rule(&file, "D:P(A;;FA;;;WD)").unwrap();

        // Whoever Windows wrote down as its maker (this account here, the administrators on a build server),
        // so it counts as ours and is taken over where it is
        let owner = owner_of(&dir).unwrap();
        let ours: [&str; 1] = [&owner];
        let how = Closing { owner: me(), rule: mine_too(), trusted: &ours };
        prepare_in(&dir, Some(&nothing), Some(how)).unwrap();

        // Nothing inside keeps a rule of whoever left it there, all the way down
        for p in [&dir, &inside, &file] {
            let rule = rule_of(p).unwrap();
            assert!(!rule.contains(";WD)"), "{}: everybody is still in there: {rule}", p.display());
            assert!(rule.contains("FA;;;SY") && rule.contains("FA;;;BA"), "{}: {rule}", p.display());
            assert_eq!(owner_of(p).unwrap(), me(), "{} belongs to somebody else", p.display());
        }
        // And what was in it is still in it: this folder was ours, so nothing was moved out of the way
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "x");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_the_computer_itself_hands_the_folder_to() {
        // The tests above stand in their own name for the computer's, so the real one is pinned here
        assert_eq!(computer(), SYSTEM);
        assert_eq!(trusted(), [SYSTEM, ADMINS]);
        // Nobody but those two is in the rule, and it keeps the parent folder's own out
        assert!(CLOSED.starts_with("D:P"));
        assert_eq!(CLOSED.matches('(').count(), 2, "{CLOSED}");
    }

    #[test]
    fn a_folder_somebody_else_made_is_moved_out_of_the_way() {
        // Anybody may make a folder in %ProgramData% and own it; here that is this test, not a trusted owner
        let (dir, nothing) = (temp("squatted"), temp("no-1x"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("planted.txt"), "not ours").unwrap();

        let how = Closing { owner: me(), rule: mine_too(), trusted: &[] };
        let done = prepare_in(&dir, Some(&nothing), Some(how)).unwrap();

        let moved = done.moved_aside.expect("a folder we did not make is moved out of the way");
        assert!(moved.starts_with("strcu-test-squatted-"), "{moved}");
        assert!(moved.contains(".untrusted-"), "{moved}");
        let aside = dir.parent().unwrap().join(&moved);
        // What was in it is kept where it can be looked at, and none of it is in the new folder
        assert_eq!(std::fs::read_to_string(aside.join("planted.txt")).unwrap(), "not ours");
        assert!(!dir.join("planted.txt").exists(), "the new folder starts out empty");
        let rule = rule_of(&dir).unwrap();
        assert!(rule.starts_with("D:P") && rule.contains("FA;;;SY"), "and closed, like any other: {rule}");

        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&aside).unwrap();
    }

    #[test]
    fn one_file_in_the_closed_folder_is_left_open_to_read() {
        // The two files first, while the folder is still open, because closing it shuts this test out too
        let (dir, nothing) = (temp("open-one"), temp("no-1x"));
        prepare_in(&dir, Some(&nothing), None).unwrap();
        let (note, settings) = (dir.join("service.log"), dir.join("config.json"));
        let line = "a line the window has to be able to read";
        std::fs::write(&note, line).unwrap();
        std::fs::write(&settings, "{}").unwrap();

        // Then the computer takes the folder, which closes what is in it as well
        set_rule(&dir, CLOSED).unwrap();
        for f in [&note, &settings] {
            let rule = rule_of(f).unwrap();
            assert!(!rule.contains(";BU)"), "it starts out as closed as the folder: {rule}");
        }

        // The handover file alone is opened for reading, and the settings beside it are not
        let_anyone_read(&note).unwrap();
        let opened = rule_of(&note).unwrap();
        assert!(opened.contains("(A;;FR;;;BU)"), "everybody who uses this computer may read it: {opened}");
        assert!(!opened.contains("FA;;;BU"), "reading only: {opened}");
        assert!(opened.contains("(A;;FA;;;SY)") && opened.contains("(A;;FA;;;BA)"), "{opened}");
        assert!(!rule_of(&settings).unwrap().contains(";BU)"), "the settings are still the computer's own");
        // It is readable here as well, since this is the file the window has to be able to read
        assert_eq!(std::fs::read_to_string(&note).unwrap(), line);

        set_rule(&dir, "D:P(A;OICI;FA;;;WD)").unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The same on Linux, where a test can give things to nobody but itself: it stands in for the computer.
#[cfg(all(test, target_os = "linux"))]
mod closed {
    use super::tests::temp;
    use super::*;
    use crate::sys::acl::rule_of;
    use crate::sys::token::own_sid;

    #[test]
    fn the_folder_is_taken_over_whole() {
        let dir = temp("tree");
        let (inside, file, note) = (dir.join("inside"), dir.join("inside").join("theirs.txt"), dir.join(crate::log::HANDOVER));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::write(&file, "x").unwrap();
        // The service's log is not kept in here: a file of that name is the panel's, and may lead anywhere
        let outside = temp("the-service-log-leads-to");
        std::fs::write(&outside, "theirs").unwrap();
        set_rule(&outside, "0600").unwrap();
        std::os::unix::fs::symlink(&outside, &note).unwrap();
        for p in [&dir, &inside, &file] {
            set_rule(p, "0777").unwrap();
        }
        let me = own_sid().unwrap();
        let done = prepare_in(&dir, None, Some(Closing { owner: &me, rule: CLOSED, trusted: &[&me] })).unwrap();
        assert_eq!(done.moved_aside, None, "it was ours already");
        for (p, rule) in [(&dir, "0700"), (&inside, "0700"), (&file, "0600"), (&outside, "0600")] {
            assert_eq!(rule_of(p).unwrap(), rule, "{}", p.display());
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "x");
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_file(&outside).unwrap();
    }

    #[test]
    fn writing_the_settings_follows_no_link() {
        let (dir, outside) = (temp("planted"), temp("planted-leads-to"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&outside, "theirs").unwrap();
        let file = dir.join("config.json");
        std::os::unix::fs::symlink(&outside, dir.join("config.json.new")).unwrap();
        std::os::unix::fs::symlink(&outside, &file).unwrap();
        write_atomic(&file, b"ours").unwrap();
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "theirs");
        assert!(file.symlink_metadata().unwrap().is_file());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "ours");
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_file(&outside).unwrap();
    }

    #[test]
    fn a_folder_somebody_else_made_is_moved_out_of_the_way() {
        let dir = temp("squatted");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("planted.txt"), "not ours").unwrap();
        let me = own_sid().unwrap();
        let done = prepare_in(&dir, None, Some(Closing { owner: &me, rule: CLOSED, trusted: &[] })).unwrap();
        let aside = dir.with_file_name(done.moved_aside.expect("it is moved out of the way"));
        assert_eq!(std::fs::read_to_string(aside.join("planted.txt")).unwrap(), "not ours");
        assert!(!dir.join("planted.txt").exists(), "the new folder starts out empty");
        assert_eq!(rule_of(&dir).unwrap(), "0700");
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&aside).unwrap();
    }

    #[test]
    fn a_link_in_the_folder_changes_nothing_outside_it() {
        let (dir, outside) = (temp("linked"), temp("outside"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&outside, "theirs").unwrap();
        set_rule(&outside, "0640").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("link")).unwrap();
        // A second name for a file is no different from the first, so it cannot be told from one of ours but by the count
        std::fs::hard_link(&outside, dir.join("second name")).unwrap();
        tree(&dir, own_sid().as_deref(), CLOSED).unwrap();
        assert_eq!(rule_of(&outside).unwrap(), "0640");
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_file(&outside).unwrap();
    }
}
