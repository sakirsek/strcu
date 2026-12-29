//! Whose session is in front, and whether its screen is locked, as logind (systemd's sign-in service) has it.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::thread;

use anyhow::{Context, Result};
use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::{MatchRule, message::Type};

const LOGIND: &str = "org.freedesktop.login1";
const SEAT: &str = "/org/freedesktop/login1/seat/seat0";
const SEAT_KIND: &str = "org.freedesktop.login1.Seat";
const SESSION_KIND: &str = "org.freedesktop.login1.Session";

#[derive(Clone, Debug)]
pub struct Front {
    /// Whose it is, by user number
    pub user: u32,
    /// "user", or "greeter" for the sign-in screen
    pub class: String,
    pub locked: bool,
}

impl Front {
    /// Somebody's own session, rather than the sign-in screen.
    pub fn is_users(&self) -> bool {
        self.class != "greeter"
    }
}

/// What is in front as of the last change; None while nobody is watching for one.
static NOW: Mutex<Option<Option<Front>>> = Mutex::new(None);

fn now() -> MutexGuard<'static, Option<Option<Front>>> {
    NOW.lock().unwrap_or_else(|e| e.into_inner())
}

/// The connection to the computer's own bus.
pub fn system() -> Result<Connection> {
    static CONN: Mutex<Option<Connection>> = Mutex::new(None);
    let mut conn = CONN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = conn.as_ref().filter(|c| !c.is_closed()) {
        return Ok(c.clone());
    }
    let c = Connection::system().context("the system bus")?;
    *conn = Some(c.clone());
    Ok(c)
}

/// Where logind has the session on the computer's own screen.
fn in_front(conn: &Connection) -> Result<OwnedObjectPath> {
    let ask = (SEAT_KIND, "ActiveSession");
    let answer = conn.call_method(Some(LOGIND), SEAT, Some("org.freedesktop.DBus.Properties"), "Get", &ask)?;
    let (_, session): (String, OwnedObjectPath) = answer.body().deserialize::<OwnedValue>()?.try_into()?;
    anyhow::ensure!(session.as_str() != "/", "no session in front");
    Ok(session)
}

/// Locks the session in front, as its own lock button does.
pub fn lock() -> Result<()> {
    let conn = system()?;
    conn.call_method(Some(LOGIND), in_front(&conn)?.as_str(), Some(SESSION_KIND), "Lock", &())?;
    Ok(())
}

/// The session on the computer's own screen; None if there is none, or logind cannot be asked. Asked for all the time,
/// so it is kept and only read again when logind says that something changed.
pub fn front() -> Option<Front> {
    let mut now = now();
    if let Some(known) = now.as_ref() {
        return known.clone();
    }
    let conn = system().ok()?;
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(LOGIND)
        .and_then(|r| r.path_namespace("/org/freedesktop/login1"))
        .and_then(|r| r.interface("org.freedesktop.DBus.Properties"))
        .and_then(|r| r.member("PropertiesChanged"))
        .ok()?
        .build();
    // Listening before reading, so nothing falls between the two
    let changes = MessageIterator::for_match_rule(rule, &conn, None).ok()?;
    let found = read(&conn).ok();
    thread::Builder::new().name("strcu-session".into()).spawn(move || watch(conn, changes)).ok()?;
    *now = Some(found.clone());
    found
}

fn watch(conn: Connection, changes: MessageIterator) {
    for change in changes {
        if change.is_err() {
            break;
        }
        let found = read(&conn).ok();
        *now() = Some(found);
    }
    *now() = None;
}

/// What is in front right now, asked anew.
pub fn look() -> Result<Front> {
    read(&system()?)
}

fn read(conn: &Connection) -> Result<Front> {
    let session = in_front(conn)?;
    let all = conn.call_method(Some(LOGIND), session.as_str(), Some("org.freedesktop.DBus.Properties"), "GetAll", &SESSION_KIND)?;
    let mut s: HashMap<String, OwnedValue> = all.body().deserialize()?;
    let (user, _): (u32, OwnedObjectPath) = s.remove("User").context("a session without a user")?.try_into()?;
    Ok(Front {
        user,
        class: s.remove("Class").context("a session without a class")?.try_into()?,
        locked: s.remove("LockedHint").context("a session without a lock")?.try_into()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_agrees_with_loginctl() {
        // A computer without a seat of its own (a build server) has nothing to compare
        let out = std::process::Command::new("loginctl").args(["show-seat", "seat0", "-p", "ActiveSession", "--value"]).output();
        let Some(id) = out.ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|id| !id.is_empty()) else {
            return;
        };
        let show = |what: &str| {
            let out = std::process::Command::new("loginctl").args(["show-session", &id, "-p", what, "--value"]).output();
            String::from_utf8_lossy(&out.unwrap().stdout).trim().to_string()
        };
        let f = front().expect("logind answers");
        assert_eq!((f.user.to_string(), f.is_users()), (show("User"), show("Class") != "greeter"));
        assert_eq!((f.class, f.locked), (show("Class"), show("LockedHint") == "yes"));
    }
}
