//! Installing, updating and uninstalling StrCu: not written for Linux yet.

use std::path::{Path, PathBuf};
use std::process::Child;

use anyhow::Result;

pub fn run(_dir: &Path, _script: &str, _said: &str, _errors: &str) -> Result<Child> {
    super::not_yet()
}

/// Is that process still running?
pub fn alive(pid: u32) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}

/// What uninstalls StrCu.
pub fn uninstaller() -> PathBuf {
    Path::new("/usr/local/lib").join(crate::brand::KEY.to_lowercase()).join("uninstall")
}

pub fn start_uninstaller(_script: &Path) -> bool {
    false
}
