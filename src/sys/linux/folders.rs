//! Where things are kept on Linux: the user's own folders, and StrCu's.

use std::fs::Metadata;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::files::Root;

fn home() -> Option<PathBuf> {
    std::env::home_dir().filter(|h| h.is_absolute())
}

/// A folder the desktop names in a variable, or the usual place under the home folder.
fn xdg(var: &str, usual: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).or_else(|| Some(home()?.join(usual)))
}

/// Where one of the user's own folders is: they are named in the user's language and may have been moved.
pub fn of(root: Root) -> Result<PathBuf> {
    let (name, usual) = match root {
        Root::Desktop => ("DESKTOP", "Desktop"),
        Root::Documents => ("DOCUMENTS", "Documents"),
        Root::Downloads => ("DOWNLOAD", "Downloads"),
        Root::Pictures => ("PICTURES", "Pictures"),
        Root::Videos => ("VIDEOS", "Videos"),
    };
    let home = home().context("the home folder")?;
    let written = xdg("XDG_CONFIG_HOME", ".config").and_then(|c| std::fs::read_to_string(c.join("user-dirs.dirs")).ok());
    let dir = written.and_then(|text| user_dir(&text, name, &home)).unwrap_or_else(|| home.join(usual));
    // Files from the phone go in here, and nothing makes it before the first program that saves something does
    if matches!(root, Root::Downloads) && home.is_dir() {
        let _ = std::fs::create_dir_all(&dir);
    }
    Ok(dir)
}

/// One folder out of `user-dirs.dirs`: lines like `XDG_DOWNLOAD_DIR="$HOME/Downloads"`, the last one counting.
fn user_dir(text: &str, name: &str, home: &Path) -> Option<PathBuf> {
    let key = format!("XDG_{name}_DIR=");
    let value = text.lines().rev().find_map(|l| l.trim().strip_prefix(&key))?;
    let value = value.trim().trim_matches('"').replace("\\", "");
    let dir = match value.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(value),
    };
    dir.is_absolute().then_some(dir)
}

/// Is a file or folder one the system keeps out of sight?
pub fn hidden(name: &str, _m: &Metadata) -> bool {
    name.starts_with('.')
}

/// Where StrCu keeps its settings (paths.rs): the computer's own place for the service, and for a StrCu started
/// by hand where that person's programs keep theirs.
pub fn data(key: &str) -> PathBuf {
    let key = key.to_lowercase();
    if super::token::as_computer() || super::service::installed() {
        return Path::new("/var/lib").join(key);
    }
    xdg("XDG_DATA_HOME", ".local/share").unwrap_or_else(|| PathBuf::from(".")).join(key)
}

/// Makes the folder StrCu keeps its settings in, unless it is there: for its owner alone, as the password's hash
/// and the phones are in it. A folder made here is otherwise open for everybody to read.
pub fn create(dir: &Path) -> std::io::Result<()> {
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        done => done,
    }
}

/// Reads one of StrCu's own files. Root reads the panel's settings as well, and there only a plain file of a sensible size:
/// a link could lead it anywhere, and a pipe would keep it waiting for good.
pub fn read(path: &Path) -> std::io::Result<String> {
    if super::token::elevated() { plain(path) } else { std::fs::read_to_string(path) }
}

fn plain(path: &Path) -> std::io::Result<String> {
    use std::io::{Error, Read};
    let flags = (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits();
    let file = std::fs::File::options().read(true).custom_flags(flags as i32).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(Error::other("not a plain file"));
    }
    let mut text = String::new();
    file.take(LARGEST).read_to_string(&mut text)?;
    Ok(text)
}

/// Far more than any settings come to.
const LARGEST: u64 = 16 << 20;

/// Where the service leaves its log. It is root, and does not write where the panel's account may: a link put there
/// would lead it anywhere.
pub fn service_log(key: &str) -> PathBuf {
    match super::service::installed() {
        true => Path::new("/var/log").join(key.to_lowercase()),
        false => data(key),
    }
}

/// Where 1.x kept them: it never ran here.
pub fn old_data(_key: &str) -> Option<PathBuf> {
    None
}

/// A folder for what lasts as long as the session: sockets and locks.
pub fn runtime() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(std::env::temp_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_reads_a_plain_file_and_nothing_else() {
        let dir = std::env::temp_dir().join(format!("strcu-test-plain-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (file, link, pipe) = (dir.join("config.json"), dir.join("link"), dir.join("pipe"));
        std::fs::write(&file, "{}").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        assert_eq!(plain(&file).unwrap(), "{}");
        assert!(plain(&link).is_err() && plain(&pipe).is_err() && plain(&dir).is_err());
        assert_eq!(plain(&dir.join("absent")).unwrap_err().kind(), std::io::ErrorKind::NotFound);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_settings_are_for_their_owner_alone() {
        let above = std::env::temp_dir().join(format!("strcu-test-private-{}", std::process::id()));
        let dir = above.join("strcu");
        create(&dir).unwrap();
        create(&dir).unwrap();
        assert_eq!(crate::sys::acl::rule_of(&dir).unwrap(), "0700");
        std::fs::remove_dir_all(&above).unwrap();
    }

    #[test]
    fn the_folders_as_the_desktop_writes_them_down() {
        let text = "# a comment\nXDG_DOWNLOAD_DIR=\"$HOME/\u{130}ndirilenler\"\nXDG_VIDEOS_DIR=\"/mnt/disk/Videos\"\n\
                    XDG_DESKTOP_DIR=\"$HOME\"\nXDG_PICTURES_DIR=\"nowhere\"\n";
        let dir = |name| user_dir(text, name, Path::new("/home/someone"));
        assert_eq!(dir("DOWNLOAD"), Some("/home/someone/\u{130}ndirilenler".into()));
        assert_eq!(dir("VIDEOS"), Some("/mnt/disk/Videos".into()));
        // A folder nobody wanted is the home folder itself
        assert_eq!(dir("DESKTOP"), Some("/home/someone/".into()));
        // Neither under the home folder nor a whole path, or not there at all: the usual place is used
        assert_eq!(dir("PICTURES"), None);
        assert_eq!(dir("DOCUMENTS"), None);
    }
}
