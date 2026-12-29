//! Preventing sleep and session lock state. Locking and shutting down are not written for Linux yet.

use std::os::fd::OwnedFd;
use std::sync::Mutex;

use anyhow::Result;
use zbus::blocking::Connection;

use super::session;
use crate::sys::power::LockState;

/// KDE's kinds of request (PowerDevil's PolicyAgent): no going to sleep by itself, no turning the display off by itself.
const NO_SLEEP: u32 = 1;
const NO_DARK: u32 = 4;

/// The connection the request was made on: it counts for as long as that is open.
static AWAKE: Mutex<Option<Connection>> = Mutex::new(None);

/// While on, the system does not go to sleep by itself; somebody can still send it to sleep. If `display` is true the
/// display does not turn off either (matters where a dark screen leads to a lock); if false it may, and nothing is
/// drawn until it is on again (see `DisplayOn`).
pub fn keep_awake(on: bool, display: bool) {
    let mut awake = AWAKE.lock().unwrap_or_else(|e| e.into_inner());
    *awake = if on { ask_kde(if display { NO_SLEEP | NO_DARK } else { NO_SLEEP }).ok() } else { None };
}

fn ask_kde(what: u32) -> Result<Connection> {
    let conn = Connection::session()?;
    let name = "org.kde.Solid.PowerManagement.PolicyAgent";
    let body = (what, crate::brand::NAME, "the computer is used from the phone");
    conn.call_method(Some(name), "/org/kde/Solid/PowerManagement/PolicyAgent", Some(name), "AddInhibition", &body)?;
    Ok(conn)
}

/// While one of these is held the display does not turn off for want of input: with it off KWin draws nothing, and
/// there is no new picture of the screen. Asked of logind, whose requests KDE's power settings follow (they count a few
/// seconds later).
pub struct DisplayOn(#[allow(dead_code)] OwnedFd);

impl DisplayOn {
    pub fn hold() -> Result<DisplayOn> {
        let body = ("idle", crate::brand::NAME, "the live view is being watched", "block");
        let manager = Some("org.freedesktop.login1.Manager");
        let answer = session::system()?.call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            manager,
            "Inhibit",
            &body,
        )?;
        let held: zbus::zvariant::OwnedFd = answer.body().deserialize()?;
        Ok(DisplayOn(held.into()))
    }
}

/// The sign-in screen counts as locked: there is nobody's desktop to work on.
pub fn lock_state() -> LockState {
    match session::front() {
        Some(f) if f.locked || f.class == "greeter" => LockState::Locked,
        Some(_) => LockState::Unlocked,
        None => LockState::Unknown,
    }
}

pub fn is_remote_session() -> bool {
    false
}

pub fn lock() -> Result<()> {
    super::not_yet()
}

pub fn shutdown(_secs: u32) -> Result<()> {
    super::not_yet()
}

pub fn cancel_shutdown() -> Result<()> {
    super::not_yet()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether StrCu's request is among the ones logind knows of; None where there is no logind to ask.
    fn held() -> Option<bool> {
        let out = std::process::Command::new("systemd-inhibit").args(["--list", "--no-legend", "--no-pager"]).output().ok()?;
        let list = String::from_utf8_lossy(&out.stdout).into_owned();
        let me = std::process::id().to_string();
        out.status.success().then(|| list.lines().any(|l| l.contains("idle") && l.split_whitespace().any(|w| w == me)))
    }

    #[test]
    fn the_display_is_held_on_and_let_go() {
        if held() != Some(false) || std::env::var_os("XDG_SESSION_ID").is_none() {
            return;
        }
        let on = DisplayOn::hold().unwrap();
        assert_eq!(held(), Some(true));
        drop(on);
        // logind notices the closed file a moment later
        let gone = (0..50).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            held() == Some(false)
        });
        assert!(gone);
    }
}
