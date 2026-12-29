//! KDE's panel, the counterpart of the taskbar. KWin does not list it among the windows; the desktop itself (plasmashell)
//! says where it is.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use zbus::blocking::{Connection, connection, fdo::DBusProxy};

use super::{eyes, kwin};
use crate::sys::Rect;

/// The number it goes by among the windows, which count from 1.
pub const NUMBER: isize = -1;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Panel {
    pub pid: u32,
    told: Told,
}

/// The gap around a panel that floats; its window goes on to the edge of the screen all the same.
const GAP: f64 = 8.0;

impl Panel {
    /// Its place in the screen's pixels.
    pub fn real(&self) -> Result<Rect> {
        let t = &self.told;
        let whole = if t.upright() { t.screen.height } else { t.screen.width };
        // What it says of its length is only right when it does not fill the edge
        let long = if t.fill { whole } else { t.long };
        Ok(kwin::get()?.screens().real(t.place(long, t.thick + if t.floating { 2.0 * GAP } else { 0.0 })))
    }

    /// Its place in KWin's pixels, if this is the size of its window; None if a window of this size is not a panel's.
    pub fn place_of(&self, w: i32, h: i32) -> Option<Rect> {
        let (long, thick) = if self.told.upright() { (h, w) } else { (w, h) };
        let near = (thick as f64 - self.told.thick).abs() <= 4.0 * GAP;
        near.then(|| self.told.place(long.into(), thick.into()))
    }
}

/// What the script below prints for each panel.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Told {
    /// It has the list of open windows, as a taskbar does
    tasks: bool,
    /// Which edge of the screen it is on
    location: String,
    alignment: String,
    offset: f64,
    thick: f64,
    long: f64,
    /// As long as the edge it is on
    fill: bool,
    floating: bool,
    screen: Place,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Place {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

const SCRIPT: &str = "print(JSON.stringify(panels().map(function(p) { \
    var s = screenGeometry(p.screen); \
    return { tasks: p.widgets().some(function(w) { return /taskmanager|icontasks/.test(w.type) }), location: p.location, \
             alignment: p.alignment, offset: p.offset, thick: p.height, long: p.length, \
             fill: p.lengthMode === 'fill', floating: !!p.floating, \
             screen: { x: s.x, y: s.y, width: s.width, height: s.height } } })))";

impl Told {
    fn upright(&self) -> bool {
        matches!(self.location.as_str(), "left" | "right")
    }

    /// Where it is when it is this long and thick, in KWin's pixels.
    fn place(&self, long: f64, thick: f64) -> Rect {
        let s = &self.screen;
        let along = |start: f64, whole: f64| match self.alignment.as_str() {
            _ if long >= whole => start,
            "left" => start + self.offset,
            "right" => start + whole - long - self.offset,
            _ => start + (whole - long) / 2.0 + self.offset,
        };
        let (x, y, w, h) = match self.location.as_str() {
            "top" => (along(s.x, s.width), s.y, long, thick),
            "left" => (s.x, along(s.y, s.height), thick, long),
            "right" => (s.x + s.width - thick, along(s.y, s.height), thick, long),
            _ => (along(s.x, s.width), s.y + s.height - thick, long, thick),
        };
        Rect { x: x.round() as i32, y: y.round() as i32, w: w.round() as i32, h: h.round() as i32 }
    }
}

/// Asks the desktop, in the session it is in.
pub fn ask() -> Result<Panel> {
    static CONN: Mutex<Option<Connection>> = Mutex::new(None);
    let mut conn = CONN.lock().unwrap_or_else(|e| e.into_inner());
    if conn.as_ref().is_none_or(|c| c.is_closed()) {
        *conn = Some(connection::Builder::session()?.method_timeout(Duration::from_secs(2)).build()?);
    }
    let conn = conn.as_ref().expect("opened above");
    let name = "org.kde.plasmashell";
    let answer = conn.call_method(Some(name), "/PlasmaShell", Some("org.kde.PlasmaShell"), "evaluateScript", &SCRIPT)?;
    let mut told: Vec<Told> = serde_json::from_str(&answer.body().deserialize::<String>()?)?;
    let pid = DBusProxy::new(conn)?.get_connection_unix_process_id(name.try_into()?)?;
    anyhow::ensure!(!told.is_empty(), "the desktop has no panel");
    let one = told.iter().position(|t| t.tasks).unwrap_or(0);
    Ok(Panel { pid, told: told.swap_remove(one) })
}

/// The panel with the open windows on it, or the only one there is. Asked for with every element looked at, so what was
/// said is good for a moment.
pub fn find() -> Result<Panel> {
    static LAST: Mutex<Option<(Instant, Option<Panel>)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.as_ref().is_none_or(|(at, _)| at.elapsed() > Duration::from_secs(5)) {
        *last = Some((Instant::now(), eyes::ask_panel().ok()));
    }
    last.as_ref().and_then(|(_, p)| p.clone()).context("the desktop has no panel")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_a_panel_is() {
        let at = |location: &str, alignment: &str, offset: f64, long: f64| {
            let screen = Place { x: 100.0, y: 0.0, width: 1896.0, height: 1067.0 };
            let (location, alignment) = (location.into(), alignment.into());
            let t = Told { tasks: true, location, alignment, offset, thick: 46.0, long, fill: false, floating: false, screen };
            let r = t.place(long, 46.0);
            // The same from the size of its window, but not from that of the desktop or of an open menu
            let p = Panel { pid: 1, told: t };
            assert_eq!(p.place_of(r.w, r.h).map(|r| (r.x, r.y)), Some((r.x, r.y)));
            assert!(p.place_of(1896, 1067).is_none() && p.place_of(440, 440).is_none());
            (r.x, r.y, r.w, r.h)
        };
        assert_eq!(at("bottom", "center", 0.0, 1896.0), (100, 1021, 1896, 46));
        assert_eq!(at("top", "center", 0.0, 1000.0), (548, 0, 1000, 46));
        assert_eq!(at("bottom", "right", 10.0, 500.0), (1486, 1021, 500, 46));
        assert_eq!(at("left", "left", 20.0, 600.0), (100, 20, 46, 600));
        assert_eq!(at("right", "center", 0.0, 1067.0), (1950, 0, 46, 1067));
    }
}
