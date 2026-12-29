//! Preventing sleep, session lock state, locking, shutting down.

use std::os::fd::OwnedFd;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use zbus::blocking::Connection;
use zbus::zvariant::OwnedValue;

use super::root::{self, Ask};
use super::{eyes, session};
use crate::i18n::Msg;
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
    if root::is_there() {
        return eyes::keep_awake();
    }
    let mut awake = AWAKE.lock().unwrap_or_else(|e| e.into_inner());
    // Asked again and again where the session may still be coming up
    if on && !display && awake.as_ref().is_some_and(|c| !c.is_closed()) {
        return;
    }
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
        let answer = logind("Inhibit", &("idle", crate::brand::NAME, "the live view is being watched", "block"))?;
        let held: zbus::zvariant::OwnedFd = answer.body().deserialize()?;
        Ok(DisplayOn(held.into()))
    }
}

/// The sign-in screen counts as locked: there is nobody's desktop to work on.
pub fn lock_state() -> LockState {
    match session::front() {
        Some(f) if f.locked || !f.is_users() => LockState::Locked,
        Some(_) => LockState::Unlocked,
        None => LockState::Unknown,
    }
}

pub fn is_remote_session() -> bool {
    false
}

pub fn lock() -> Result<()> {
    if root::is_there() { root::ask(Ask::Lock) } else { session::lock() }
}

/// Asks logind, which looks after the computer as a whole.
fn logind<B: serde::Serialize + zbus::zvariant::DynamicType>(what: &str, with: &B) -> Result<zbus::Message> {
    let (name, path) = ("org.freedesktop.login1", "/org/freedesktop/login1");
    Ok(session::system()?.call_method(Some(name), path, Some("org.freedesktop.login1.Manager"), what, with)?)
}

/// Whether a shutdown is waiting for its time.
fn shutdown_waits() -> Result<bool> {
    let ask = ("org.freedesktop.login1.Manager", "ScheduledShutdown");
    let (name, path) = ("org.freedesktop.login1", "/org/freedesktop/login1");
    let answer = session::system()?.call_method(Some(name), path, Some("org.freedesktop.DBus.Properties"), "Get", &ask)?;
    let (kind, _): (String, u64) = answer.body().deserialize::<OwnedValue>()?.try_into()?;
    Ok(!kind.is_empty())
}

/// Shuts the computer down after `secs` seconds; `cancel_shutdown` can undo it within that time.
/// Open apps are closed without saving: with a polite shutdown an app asking "Save changes?" could stop it,
/// while strcu would already be gone and the computer would stay on without being visible remotely.
pub fn shutdown(secs: u32) -> Result<()> {
    if root::is_there() {
        return root::ask(Ask::Shutdown { secs });
    }
    if shutdown_waits()? {
        bail!(Msg::new("err.shutdown_pending"));
    }
    let at = SystemTime::now().duration_since(UNIX_EPOCH)? + Duration::from_secs(secs.into());
    logind("ScheduleShutdown", &("poweroff", at.as_micros() as u64))?;
    Ok(())
}

pub fn cancel_shutdown() -> Result<()> {
    if root::is_there() {
        return root::ask(Ask::CancelShutdown);
    }
    let was_one: bool = logind("CancelScheduledShutdown", &())?.body().deserialize()?;
    if !was_one {
        bail!(Msg::new("err.no_shutdown"));
    }
    Ok(())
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
