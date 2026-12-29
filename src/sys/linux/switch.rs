//! The session's switch for programs to say what is in their windows (a11y.rs). They only do so while somebody asks
//! for it, a screen reader or StrCu.
//!
//! It is a setting of the user's that stays, over restarts too, so StrCu puts it back when it has not looked for a
//! while. A small file says that it was StrCu who turned it on, for the case that it was stopped before that.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use anyhow::Result;
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedValue, Value};

/// It is put back when nothing was looked at for this long.
const REST: Duration = Duration::from_secs(5 * 60);
/// How long programs may take to start answering after it was turned on.
const START: Duration = Duration::from_secs(3);

struct On {
    since: Instant,
    used: Instant,
}

static ON: Mutex<Option<On>> = Mutex::new(None);

fn held() -> MutexGuard<'static, Option<On>> {
    ON.lock().unwrap_or_else(|e| e.into_inner())
}

const BUS: &str = "org.a11y.Bus";
const PATH: &str = "/org/a11y/bus";
const PROPERTIES: Option<&str> = Some("org.freedesktop.DBus.Properties");
const SWITCH: (&str, &str) = ("org.a11y.Status", "IsEnabled");

fn is_on(conn: &Connection) -> Result<bool> {
    let answer = conn.call_method(Some(BUS), PATH, PROPERTIES, "Get", &SWITCH)?;
    Ok(answer.body().deserialize::<OwnedValue>()?.try_into()?)
}

fn turn(conn: &Connection, on: bool) -> Result<()> {
    conn.call_method(Some(BUS), PATH, PROPERTIES, "Set", &(SWITCH.0, SWITCH.1, Value::from(on)))?;
    Ok(())
}

fn note() -> Option<PathBuf> {
    let state = env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let state = state.or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".local/state")))?;
    Some(state.join(crate::brand::KEY.to_lowercase()).join("programs-asked"))
}

/// Has programs say what is in their windows, from now until they are not asked for a while.
pub fn on() -> Result<()> {
    let mut on = held();
    let now = Instant::now();
    if let Some(on) = on.as_mut() {
        on.used = now;
        return Ok(());
    }
    let conn = Connection::session()?;
    let note = note();
    if is_on(&conn)? {
        // A screen reader's then, and not StrCu's to turn off, unless it was left on by one that was stopped
        if !note.is_some_and(|n| n.exists()) {
            return Ok(());
        }
    } else {
        if let Some(n) = &note {
            fs::create_dir_all(n.parent().expect("it is in a folder"))?;
            fs::write(n, "StrCu turned org.a11y.Status IsEnabled on and will turn it off\n")?;
        }
        turn(&conn, true)?;
    }
    *on = Some(On { since: now, used: now });
    thread::Builder::new().name("switch".into()).spawn(|| {
        loop {
            // Let go of before the sleep: whoever looks at a window needs it
            let used = held().as_ref().map(|on| on.used);
            let Some(used) = used else { return };
            match REST.checked_sub(used.elapsed()) {
                Some(left) => thread::sleep(left + Duration::from_millis(100)),
                None => off(),
            }
        }
    })?;
    Ok(())
}

/// Puts it back, if it was StrCu who turned it on.
pub fn off() {
    let mut on = held();
    if on.take().is_some() && Connection::session().map_err(Into::into).and_then(|c| turn(&c, false)).is_ok() {
        let _ = note().map(fs::remove_file);
    }
}

/// The same, and also when it was a StrCu that was stopped before it could: only for one who knows that no other StrCu
/// is looking at windows now.
pub fn put_back() {
    off();
    let Some(left) = note().filter(|n| n.exists()) else { return };
    if Connection::session().map_err(Into::into).and_then(|c| turn(&c, false)).is_ok() {
        let _ = fs::remove_file(left);
    }
}

/// Whether it was turned on just now, so that a program which says nothing may still be about to.
pub fn is_fresh() -> bool {
    held().as_ref().is_some_and(|on| on.since.elapsed() < START)
}
