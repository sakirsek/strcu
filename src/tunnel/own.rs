//! The cloudflared StrCu keeps for itself, on Windows.
//!
//! It runs with the computer's rights, so it lives beside the program, where only administrators may write, and
//! it is one exact file, checked whole before every start: the version pinned here, or a newer one taken from
//! Cloudflare's releases (update.rs: signed by Cloudflare and written down by size and SHA-256 when it came).
//! Setting up takes the newest release; the pinned one when that cannot be taken. One that is missing or does
//! not pass is fetched again the same way.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::update;
pub use super::update::Updater;
use crate::download::Progress;
use crate::i18n::{self, Msg};
use crate::log::ActionLog;
use crate::{config, download, sys};

/// The cloudflared version StrCu is tested with: always allowed to run, and downloaded when the newest release
/// cannot be taken (GitHub not answering, a release without its SHA-256, a file not signed by Cloudflare).
pub(super) const CLOUDFLARED_TAG: &str = "2026.9.3";
/// `cloudflared-windows-amd64.exe` of that release; size and SHA-256 as GitHub and the release notes give them.
const CLOUDFLARED_SIZE: u64 = 55_366_080;
const CLOUDFLARED_SHA256: &str = "f096265ec2fcbe9bb6e2d64268db167ced3fcbb83d894bdb9e2fcdb26f2ea7e2";
pub(super) const ASSET: &str = "cloudflared-windows-amd64.exe";
pub(super) const EXE: &str = "cloudflared.exe";

/// A cloudflared that may run: its version, and the size and SHA-256 of its file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Known {
    pub version: String,
    pub size: u64,
    pub sha256: String,
}

fn pinned() -> Known {
    Known { version: CLOUDFLARED_TAG.into(), size: CLOUDFLARED_SIZE, sha256: CLOUDFLARED_SHA256.into() }
}

/// What may run: the versions the update took, if any, and the pinned one.
pub(super) fn accepted() -> Vec<Known> {
    update::taken().into_iter().chain(Some(pinned())).collect()
}

/// Beside the program (for a build run by hand, beside that one, which is that person's own anyway).
pub(super) fn dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default().join("cloudflared")
}

fn exe() -> PathBuf {
    dir().join(EXE)
}

/// Where 2.0.0 to 2.0.3 kept it: in the settings folder, which was the wrong place for a program.
fn old_dir() -> PathBuf {
    config::data_dir().join("cloudflared")
}

/// Opens cloudflared so nothing can change or replace it while open, and reads it whole: it has to be one of
/// `known`, which is returned with it. Kept open while it starts, so what runs is what was read.
pub(super) fn verify(path: &Path, known: &[Known]) -> Result<(std::fs::File, Known)> {
    let not_it = || anyhow::Error::new(Msg::new("err.cloudflared_check").with("path", path.display().to_string()));
    let mut file = sys::proc::open_held(path).map_err(|_| Msg::new("err.cloudflared_missing"))?;
    let size = file.metadata()?.len();
    if !known.iter().any(|k| k.size == size) {
        return Err(not_it());
    }
    let sha = download::sha256_of(&mut file)?;
    let k = known.iter().find(|k| k.size == size && k.sha256 == sha).cloned().ok_or_else(not_it)?;
    Ok((file, k))
}

fn verified(path: &Path) -> Result<(std::fs::File, Known)> {
    verify(path, &accepted())
}

/// The program to start, and what holds it as it was checked until it has started: nothing can change the file
/// between the reading and the running.
pub(super) fn open() -> Result<(std::fs::File, PathBuf)> {
    let exe = exe();
    Ok((verified(&exe)?.0, exe))
}

/// The file that passed last, by size and time, and its version, so the window's once-a-second ask does not
/// read 55 MB. A start always reads it whole.
static PASSED: Mutex<Option<(u64, SystemTime, String)>> = Mutex::new(None);

/// The version beside the program if it is one that may run; anything else counts as not installed.
pub fn installed_version() -> Option<String> {
    let (len, time) = std::fs::metadata(exe()).ok().and_then(|m| Some((m.len(), m.modified().ok()?)))?;
    if let Some((l, t, v)) = &*PASSED.lock().unwrap()
        && (*l, *t) == (len, time)
    {
        return Some(v.clone());
    }
    let (_, k) = verified(&exe()).ok()?;
    *PASSED.lock().unwrap() = Some((len, time, k.version.clone()));
    Some(k.version)
}

/// Makes sure a cloudflared that may run is beside the program: taken over from the settings folder after an
/// update from 2.0.3 or older if it passes, downloaded otherwise.
pub async fn ensure(log: &ActionLog) -> Result<()> {
    if installed_version().is_some() {
        return Ok(());
    }
    if adopt(&old_dir(), &dir(), &pinned())? {
        log.add(Msg::new("ev.cloudflared_moved"), true);
        return Ok(());
    }
    install(&|_| {}, log).await
}

/// Takes cloudflared over from `old` if it is the pinned one: copied, so it takes the new folder's rules, and
/// checked again there. The old folder goes either way.
fn adopt(old: &Path, new: &Path, pin: &Known) -> Result<bool> {
    let from = old.join(EXE);
    if old == new || !from.exists() {
        return Ok(false);
    }
    let passes = verify(&from, std::slice::from_ref(pin)).is_ok();
    if passes {
        std::fs::create_dir_all(new)?;
        std::fs::copy(&from, new.join(EXE)).with_context(|| format!("{} -> {}", from.display(), new.display()))?;
        verify(&new.join(EXE), std::slice::from_ref(pin))?;
    }
    let _ = std::fs::remove_dir_all(old);
    Ok(passes)
}

/// Downloads cloudflared unless one that may run is there: Cloudflare's newest release, checked as an update is
/// (update.rs), or else the pinned version, checked against what is pinned here and not what the download says.
/// The log hears which came, and why it is not the newest release when it could not be.
pub async fn install(report: download::Report<'_>, log: &ActionLog) -> Result<()> {
    if installed_version().is_some() {
        return Ok(());
    }
    let fetched = |version: &str| log.add(Msg::new("ev.cloudflared_fetched").with("version", version), true);
    let newest_failed = match update::install_newest(report).await {
        Ok(Some(k)) => {
            fetched(&k.version);
            return Ok(());
        }
        Ok(None) => None,
        Err(e) => {
            let why = Msg::new("dl.newest_failed").with("reason", i18n::from_error(&e)).with("version", CLOUDFLARED_TAG);
            report(Progress::Note(why.clone()));
            Some(why)
        }
    };
    let remote = download::Remote {
        url: format!("https://github.com/cloudflare/cloudflared/releases/download/{CLOUDFLARED_TAG}/{ASSET}"),
        size: CLOUDFLARED_SIZE,
        sha256: Some(CLOUDFLARED_SHA256.to_string()),
    };
    // What is there did not pass; a file of the right size would otherwise be taken as already downloaded
    let _ = std::fs::remove_file(exe());
    download::fetch(&remote, &exe(), ASSET, report).await?;
    if let Some(why) = newest_failed {
        log.add(why, false);
    }
    fetched(CLOUDFLARED_TAG);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("strcu-tunnel-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A file with these bytes, and what it has to be to pass.
    fn file_of(dir: &Path, name: &str, bytes: &[u8]) -> (PathBuf, u64, String) {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        (p, bytes.len() as u64, download::sha256_of(&mut &bytes[..]).unwrap())
    }

    fn code(r: Result<(std::fs::File, Known)>) -> &'static str {
        crate::i18n::from_error(&r.expect_err("it must not pass")).code
    }

    fn known(version: &str, size: u64, sha256: &str) -> Known {
        Known { version: version.into(), size, sha256: sha256.into() }
    }

    #[test]
    fn the_pinned_cloudflared_is_written_down_whole() {
        assert_eq!(CLOUDFLARED_SHA256.len(), 64);
        assert!(CLOUDFLARED_SHA256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "lower-case hex");
        // About the size cloudflared is; a slip of a digit would not be
        assert!((40 << 20..80 << 20).contains(&CLOUDFLARED_SIZE), "{CLOUDFLARED_SIZE}");
        // The program sits beside StrCu and nowhere near the settings
        assert!(exe().ends_with(r"cloudflared\cloudflared.exe"));
        assert!(!exe().starts_with(config::data_dir()));
    }

    #[test]
    fn only_the_file_written_down_passes() {
        let dir = temp("pass");
        let (p, size, sha) = file_of(&dir, EXE, b"the real one");
        let (_, other_size, other_sha) = file_of(&dir, "other.exe", b"a newer one, taken by the update");
        let both = [known("2026.10.7", other_size, &other_sha), known("2026.9.3", size, &sha)];
        // Whichever of those it is, it passes as that version
        assert_eq!(verify(&p, &both).unwrap().1.version, "2026.9.3");
        assert_eq!(verify(&dir.join("other.exe"), &both).unwrap().1.version, "2026.10.7");
        // One byte more, or the same length with other bytes, or nothing there at all
        assert_eq!(code(verify(&p, &[known("x", size + 1, &sha)])), "err.cloudflared_check");
        std::fs::write(&p, b"the fake one").unwrap();
        assert_eq!(code(verify(&p, &both)), "err.cloudflared_check");
        assert_eq!(code(verify(&dir.join("absent.exe"), &both)), "err.cloudflared_missing");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_passed_cannot_be_changed_while_it_starts() {
        // A real program, copied to a folder of the test's own, standing in for cloudflared
        let dir = temp("held");
        let program = dir.join("hostname.exe");
        std::fs::copy(r"C:\Windows\System32\hostname.exe", &program).unwrap();
        let bytes = std::fs::read(&program).unwrap();
        let sha = download::sha256_of(&mut &bytes[..]).unwrap();

        let held = verify(&program, &[known("x", bytes.len() as u64, &sha)]).unwrap();
        // While it is held nothing may write it, and nothing may put another file in its place
        assert!(std::fs::OpenOptions::new().write(true).open(&program).is_err(), "written while held");
        assert!(std::fs::rename(&program, dir.join("other.exe")).is_err(), "moved while held");
        assert!(std::fs::remove_file(&program).is_err(), "deleted while held");
        // And it still starts
        let out = Command::new(&program).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        drop(held);

        // Let go, it is an ordinary file again
        assert!(std::fs::OpenOptions::new().write(true).open(&program).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_older_copy_is_taken_over_only_when_it_passes() {
        let (old, new) = (temp("old"), temp("new").join("cloudflared"));
        let (_, size, sha) = file_of(&old, EXE, b"the one written down");
        let pin = known("2026.9.3", size, &sha);
        assert!(adopt(&old, &new, &pin).unwrap(), "taken over");
        assert_eq!(std::fs::read(new.join(EXE)).unwrap(), b"the one written down");
        assert!(!old.exists(), "and the settings folder no longer holds a program");

        // Something else left where an older StrCu kept it: not taken, and not kept either
        let (old, other) = (temp("old2"), temp("new2").join("cloudflared"));
        file_of(&old, EXE, b"something else");
        assert!(!adopt(&old, &other, &pin).unwrap());
        assert!(!other.join(EXE).exists());
        assert!(!old.exists(), "a cloudflared that does not pass is not kept for anything to start");

        // Nothing there at all is nothing to do
        assert!(!adopt(&temp("none").join("absent"), &other, &pin).unwrap());

        for d in ["new", "new2", "none"] {
            let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("strcu-tunnel-{d}-{}", std::process::id())));
        }
        std::fs::remove_dir_all(new.parent().unwrap()).ok();
    }
}
