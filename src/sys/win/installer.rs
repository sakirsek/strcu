//! install.ps1, the script that installs, updates and uninstalls StrCu, as StrCu itself starts it.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use anyhow::{Context, Result};
use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, w};

use crate::brand;
use crate::i18n::Msg;

/// The installer's administrator half, run as a program of its own: not tied to this StrCu (sys/proc.rs), which
/// it is about to stop. `script` runs from `dir`, writes what it says to `said` and PowerShell's own errors to
/// `errors`, both beside it. No window, as nothing with the computer's rights shows one (S7 in the plan).
pub fn run(dir: &Path, script: &str, said: &str, errors: &str) -> Result<Child> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let ps = Path::new(&windows).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let errors = std::fs::File::create(dir.join(errors)).context(Msg::new("err.update_start"))?;
    Command::new(ps)
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(dir.join(script))
        .arg("-SystemOnly")
        .arg("-From")
        .arg(dir)
        .arg("-LogTo")
        .arg(dir.join(said))
        // Not the program folder, which the installer replaces
        .current_dir(&windows)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(errors)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .context(Msg::new("err.update_start"))
}

/// Is that process still running?
pub fn alive(pid: u32) -> bool {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut code = 0u32;
        let running = GetExitCodeProcess(h, &mut code).is_ok() && code == STILL_ACTIVE.0 as u32;
        let _ = CloseHandle(h);
        running
    }
}

/// Takes the files of an update away once they have been read.
pub fn clear(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

/// The copy of install.ps1 the installer keeps beside the program; Uninstall in Installed apps runs it too.
pub fn uninstaller() -> PathBuf {
    let programs = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    PathBuf::from(programs).join(brand::KEY).join("install.ps1")
}

/// Windows PowerShell in a new console window. It waits for Enter at the end, so what it did can be read.
pub fn start_uninstaller(script: &Path) -> bool {
    let windir = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let ps = HSTRING::from(format!(r"{windir}\System32\WindowsPowerShell\v1.0\powershell.exe"));
    let args = HSTRING::from(format!(
        r#"-NoProfile -ExecutionPolicy Bypass -File "{}" -Uninstall -Yes -Pause"#,
        script.display()
    ));
    // Started in the Windows folder rather than the program folder, which the uninstaller deletes
    let r = unsafe { ShellExecuteW(None, w!("open"), &ps, &args, &HSTRING::from(windir), SW_SHOWNORMAL) };
    r.0 as isize > 32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_that_has_ended_is_not_alive() {
        assert!(alive(std::process::id()));
        let mut child = Command::new(r"C:\Windows\System32\hostname.exe").stdout(Stdio::null()).spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        drop(child);
        assert!(!alive(pid));
    }
}
