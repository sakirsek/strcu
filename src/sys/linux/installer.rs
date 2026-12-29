//! install.sh, the script that installs, updates and uninstalls StrCu, as StrCu itself starts it.

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

use anyhow::{Context, Result};

use super::{root, service};
use crate::i18n::{self, Msg};

fn key() -> String {
    crate::brand::KEY.to_lowercase()
}

/// The installer's half that needs root, run by root's own update (release.rs `run_update`). `script` runs from `dir`,
/// writes what it says to `said` and the shell's own errors to `errors`, both beside it.
pub fn run(dir: &Path, script: &str, said: &str, errors: &str) -> Result<Child> {
    let errors = std::fs::File::create(dir.join(errors)).context(Msg::new("err.update_start"))?;
    Command::new("/bin/bash")
        .arg(dir.join(script))
        .args(["--system", "--key", &key(), "--lang", i18n::term().code, "--from"])
        .arg(dir)
        .arg("--say-to")
        .arg(dir.join(said))
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(errors)
        .spawn()
        .context(Msg::new("err.update_start"))
}

/// Is that process still running?
pub fn alive(pid: u32) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}

/// Asks the service for the update to `version`; back once it has started.
pub fn start_update(version: &str) -> Result<()> {
    root::ask(root::Ask::Update(version.into()))
}

/// Is an update under way?
pub fn updating() -> bool {
    service::update_runs()
}

/// Takes the files of an update away once they have been read. They are root's.
pub fn clear(dir: &Path) {
    if dir.exists() && root::is_there() {
        let _ = root::ask(root::Ask::UpdateSeen);
    }
}

/// The copy of install.sh the installer keeps beside the program.
pub fn uninstaller() -> PathBuf {
    Path::new("/usr/local/lib").join(key()).join("install.sh")
}

/// The uninstaller to go on with once the window has closed (`after_window`).
static NEXT: Mutex<Option<PathBuf>> = Mutex::new(None);

/// It asks for the password in the terminal this window is in, so it starts when the window has let go of that.
pub fn start_uninstaller(script: &Path) -> bool {
    *NEXT.lock().unwrap() = Some(script.into());
    true
}

/// Called when the window has closed: goes on as the uninstaller, if that is what it closed for.
pub fn after_window() -> Result<()> {
    let Some(script) = NEXT.lock().unwrap().take() else { return Ok(()) };
    println!();
    let mut go_on = Command::new("/bin/bash");
    go_on.arg(script).args(["--uninstall", "--yes", "--pause", "--lang", i18n::term().code]);
    // Not from the program's folder, which it deletes
    go_on.env("STRCU_KEY", key()).current_dir("/");
    // Only an error comes back
    Err(go_on.exec()).context(Msg::new("set.uninstall_failed"))
}
