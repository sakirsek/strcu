//! Preventing sleep, session lock state, locking, shutting down.

use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, PowerClearRequest, PowerCreateRequest,
    PowerRequestDisplayRequired, PowerSetRequest, SetThreadExecutionState,
};
use windows::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTS_SESSIONSTATE_UNLOCK, WTSFreeMemory,
    WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx,
};
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
use windows::core::PWSTR;

use crate::i18n::Msg;

/// While on, the system does not go to sleep. If `display` is true the screen does not turn off either
/// (matters where a dark screen leads to a lock); if false the screen may turn off: the session goes on, but
/// apps may stop drawing until it is on again (see `DisplayOn`).
pub fn keep_awake(on: bool, display: bool) {
    let mut flags = ES_CONTINUOUS;
    if on {
        flags |= ES_SYSTEM_REQUIRED;
        if display {
            flags |= ES_DISPLAY_REQUIRED;
        }
    }
    unsafe {
        SetThreadExecutionState(flags);
    }
}

/// While one of these is held the display does not turn off for want of input. With the display off Windows
/// lets the taskbar and the apps stop drawing, and a picture of the screen is then an old one, however often it
/// is taken. Belongs to no thread, unlike `keep_awake`, and shows in `powercfg /requests`.
pub struct DisplayOn(OwnedHandle);

impl DisplayOn {
    pub fn hold() -> Result<DisplayOn> {
        let mut why: Vec<u16> = "StrCu: the live view is being watched\0".encode_utf16().collect();
        let context = REASON_CONTEXT {
            Version: 0, // POWER_REQUEST_CONTEXT_VERSION
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 { SimpleReasonString: PWSTR(why.as_mut_ptr()) },
        };
        unsafe {
            let request = OwnedHandle::from_raw_handle(PowerCreateRequest(&context)?.0);
            PowerSetRequest(HANDLE(request.as_raw_handle()), PowerRequestDisplayRequired)?;
            Ok(DisplayOn(request))
        }
    }
}

impl Drop for DisplayOn {
    fn drop(&mut self) {
        let _ = unsafe { PowerClearRequest(HANDLE(self.0.as_raw_handle()), PowerRequestDisplayRequired) };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LockState {
    Locked,
    Unlocked,
    Unknown,
}

pub fn lock_state() -> LockState {
    unsafe {
        let mut buf = PWSTR::null();
        let mut bytes = 0u32;
        if WTSQuerySessionInformationW(
            Some(WTS_CURRENT_SERVER_HANDLE),
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buf,
            &mut bytes,
        )
        .is_err()
            || buf.is_null()
        {
            return LockState::Unknown;
        }
        let info = &*(buf.0 as *const WTSINFOEXW);
        let flags = if info.Level == 1 { info.Data.WTSInfoExLevel1.SessionFlags } else { -1 };
        WTSFreeMemory(buf.0 as *mut c_void);
        match flags {
            f if f == WTS_SESSIONSTATE_LOCK as i32 => LockState::Locked,
            f if f == WTS_SESSIONSTATE_UNLOCK as i32 => LockState::Unlocked,
            _ => LockState::Unknown,
        }
    }
}

pub fn is_remote_session() -> bool {
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

pub fn lock() -> Result<()> {
    unsafe { LockWorkStation()? };
    Ok(())
}

/// How long a shutdown from the panel or a macro waits, so it can still be cancelled.
pub const SHUTDOWN_SECS: u32 = 15;

/// Shuts the computer down after `secs` seconds; `cancel_shutdown` can undo it within that time.
/// Open apps are closed without saving: with a polite shutdown an app asking "Save changes?" could stop it,
/// while strcu would already be gone and the computer would stay on without being visible remotely.
pub fn shutdown(secs: u32) -> Result<()> {
    shutdown_exe(&["/s", "/f", "/t", &secs.to_string(), "/c", "strcu: remote shutdown"])
}

pub fn cancel_shutdown() -> Result<()> {
    shutdown_exe(&["/a"])
}

fn shutdown_exe(args: &[&str]) -> Result<()> {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    let out = Command::new(format!(r"{windir}\System32\shutdown.exe"))
        .args(args)
        .output()
        .context("could not run shutdown.exe")?;
    // The output depends on the language and code page; the exit code is enough
    match out.status.code() {
        Some(0) => Ok(()),
        Some(1190) => bail!(Msg::new("err.shutdown_pending")),
        Some(1116) => bail!(Msg::new("err.no_shutdown")),
        Some(c) => bail!("shutdown.exe exit code {c}"),
        None => bail!("shutdown.exe was interrupted"),
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Power::{CallNtPowerInformation, SystemExecutionState};

    use super::*;

    /// Whether anything on this computer keeps the display on just now.
    fn display_held() -> bool {
        let mut flags = 0u32;
        let out = Some(&mut flags as *mut u32 as *mut c_void);
        let r = unsafe { CallNtPowerInformation(SystemExecutionState, None, 0, out, size_of::<u32>() as u32) };
        assert!(r.is_ok(), "{r:?}");
        flags & ES_DISPLAY_REQUIRED.0 != 0
    }

    #[test]
    fn the_display_is_held_on_and_let_go() {
        // Something else here may be holding it too (a video playing): then letting go cannot be seen
        let before = display_held();
        let on = DisplayOn::hold().unwrap();
        assert!(display_held());
        drop(on);
        assert!(before || !display_held());
    }
}
