//! The cloudflared the system's packages brought, on Linux.
//!
//! Its updates come with the system's, so StrCu neither downloads nor replaces it. What it looks at is that only
//! root could have put the program there, and whether another version has taken its place since it was started:
//! then the tunnel is changed over to it once nobody has used it for five minutes.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};

use super::QUIET;
use crate::download;
use crate::i18n::Msg;
use crate::log::ActionLog;

/// Where packages put it, and where an administrator does by hand
const PLACES: [&str; 2] = ["/usr/bin/cloudflared", "/usr/local/bin/cloudflared"];

/// A cloudflared on this computer.
#[derive(Clone, Debug, PartialEq)]
struct Program {
    path: PathBuf,
    /// Its place on the disk, its size and its time: another file has others, even of the same name
    file: (u64, u64, i64),
    version: String,
}

/// The one looked at last, so its version is asked once and not every second the window is open.
static KNOWN: Mutex<Option<Program>> = Mutex::new(None);
/// The one the tunnel was started with.
static STARTED: Mutex<Option<Program>> = Mutex::new(None);

/// Is `path` root's, with everything on the way to it, and closed to everybody else's writing? Nothing has to be
/// held or read whole then: what could change the program could change StrCu too.
fn only_roots(path: &Path) -> bool {
    path.ancestors().all(|p| p.symlink_metadata().is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0))
}

fn look() -> Result<Program> {
    look_in(&PLACES, &KNOWN)
}

fn look_in(places: &[&str], known: &Mutex<Option<Program>>) -> Result<Program> {
    let missing = || Msg::new("err.cloudflared_missing");
    let path = places.iter().find_map(|p| Path::new(p).canonicalize().ok()).ok_or_else(missing)?;
    if !only_roots(&path) {
        bail!(Msg::new("err.cloudflared_check").with("path", path.display().to_string()));
    }
    let m = path.metadata()?;
    let file = (m.ino(), m.size(), m.mtime());
    let mut known = known.lock().unwrap();
    if let Some(k) = known.as_ref().filter(|k| k.path == path && k.file == file) {
        return Ok(k.clone());
    }
    let version = version_of(&path)?;
    Ok(known.insert(Program { path, file, version }).clone())
}

/// What the program says its version is ("2026.12.2").
fn version_of(program: &Path) -> Result<String> {
    let failed = || Msg::new("err.cloudflared_start");
    let out = Command::new(program).args(["version", "--short"]).stdin(Stdio::null()).output().context(failed())?;
    let said = String::from_utf8_lossy(&out.stdout);
    let version = said.split_whitespace().next().filter(|v| out.status.success() && v.len() <= 40);
    Ok(version.with_context(failed)?.to_string())
}

/// The version on this computer, if it is one that may run.
pub fn installed_version() -> Option<String> {
    look().ok().map(|p| p.version)
}

/// Makes sure there is a cloudflared that may run. Bringing one is for the packages.
pub async fn ensure(_log: &ActionLog) -> Result<()> {
    look().map(drop)
}

/// Setting up remote access: says what is missing, for the person at the window to install.
pub async fn install(_report: download::Report<'_>, log: &ActionLog) -> Result<()> {
    ensure(log).await
}

/// The program to start. There is nothing to hold: it is root's.
pub(super) fn open() -> Result<((), PathBuf)> {
    let program = look()?;
    let path = program.path.clone();
    *STARTED.lock().unwrap() = Some(program);
    Ok(((), path))
}

/// Lives in the loop that keeps cloudflared running (app.rs `keep_tunnel`): notices that the packages brought
/// another version, and says when the tunnel can be started again with it.
#[derive(Default)]
pub struct Updater {
    /// Another version has taken the place of the running one
    replaced: bool,
    /// The version that was connected last
    connected: Option<String>,
}

impl Updater {
    pub fn new() -> Updater {
        Updater::default()
    }

    /// Called every few seconds. One that was removed, or may not run, leaves the running one alone.
    pub fn tick(&mut self, _log: &ActionLog) {
        let started = STARTED.lock().unwrap().clone();
        self.replaced = matches!((started, look()), (Some(a), Ok(b)) if a != b);
    }

    /// Another version is there, the tunnel is up and nobody has used it for a while: time to change over.
    pub fn due(&self, up: bool) -> bool {
        self.replaced && up && crate::usage::tunnel_quiet() >= QUIET
    }

    /// The new one is in place already; the next start takes it.
    pub fn change_over(&mut self, _log: &ActionLog) {
        self.replaced = false;
    }

    /// cloudflared has connected.
    pub fn connected(&mut self, log: &ActionLog) {
        let now = STARTED.lock().unwrap().as_ref().map(|p| p.version.clone());
        if now != self.connected
            && let (Some(from), Some(to)) = (std::mem::replace(&mut self.connected, now.clone()), now)
        {
            log.add(Msg::new("ev.cloudflared_updated").with("from", from).with("to", to), true);
        }
    }

    /// A version the packages brought is not on trial: there is no other to go back to.
    pub fn on_trial(&self) -> bool {
        false
    }

    pub fn trial_over(&self) -> bool {
        false
    }

    pub fn go_back(&mut self, _log: &ActionLog) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_program_nobody_but_root_can_change_may_run() {
        let code = |places: &[&str]| crate::i18n::from_error(&look_in(places, &Mutex::new(None)).unwrap_err()).code;
        assert!(only_roots(&Path::new("/usr/bin/env").canonicalize().unwrap()));
        // In a folder anybody may write to, whoever it belongs to
        let dir = std::env::temp_dir().join(format!("strcu-package-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mine = dir.join("cloudflared");
        std::fs::copy("/usr/bin/env", &mine).unwrap();
        assert_eq!(code(&[mine.to_str().unwrap()]), "err.cloudflared_check");
        // A link among root's own does not hide where it leads
        assert_eq!(code(&["/no/such/cloudflared"]), "err.cloudflared_missing");
        std::os::unix::fs::symlink(&mine, dir.join("link")).unwrap();
        assert_eq!(code(&[dir.join("link").to_str().unwrap()]), "err.cloudflared_check");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_program_is_asked_its_version_once() {
        // Stands in for cloudflared: says what it is given, which is not a version but is what it said
        let known = Mutex::new(None);
        let first = look_in(&["/no/such/cloudflared", "/usr/bin/echo"], &known).unwrap();
        assert_eq!(first.version, "version");
        // The same file: what was found out is kept
        known.lock().unwrap().as_mut().unwrap().version = "2026.12.2".into();
        assert_eq!(look_in(&["/usr/bin/echo"], &known).unwrap().version, "2026.12.2");
        // Another file in its place is asked again
        known.lock().unwrap().as_mut().unwrap().file.0 += 1;
        assert_eq!(look_in(&["/usr/bin/echo"], &known).unwrap(), first);
        // One that does not answer is not a cloudflared that can be started
        assert!(look_in(&["/usr/bin/false"], &Mutex::new(None)).is_err());
    }
}
