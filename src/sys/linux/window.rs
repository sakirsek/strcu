//! Top-level windows: listing, bringing to front, closing. KWin tells which there are and does what is asked (kwin.rs);
//! what runs in them comes from /proc and from the apps' own files.

use std::collections::HashMap;
use std::io::{IsTerminal, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use std::{fs, thread};

use anyhow::{Result, bail};

use super::kwin::{self, ACTIVE, MAXIMIZED, MINIMIZED, Window};
use super::apps;
use crate::i18n::Msg;
use crate::sys::Rect;
use crate::sys::window::{CONSOLE_TITLE, WindowInfo};

/// Names the terminal window StrCu runs in.
pub fn set_console_title(title: &str) {
    let mut out = std::io::stdout();
    if out.is_terminal() {
        let _ = write!(out, "\x1b]0;{title}\x07");
        let _ = out.flush();
    }
}

/// The processes StrCu was started from, the nearest first: its own terminal is one of them.
fn started_from() -> &'static [u32] {
    static UP: OnceLock<Vec<u32>> = OnceLock::new();
    UP.get_or_init(|| {
        let parent = |pid: u32| -> Option<u32> {
            // "pid (name) state parent ...", and the name may hold anything, brackets too
            let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok().filter(|&p| p > 1)
        };
        std::iter::successors(parent(std::process::id()), |&p| parent(p)).collect()
    })
}

/// The program a process runs: its path, and whether it has the computer's rights. The path of another account's
/// process is not told; its short name is.
fn program(pid: u32) -> (String, String, Option<bool>) {
    let dir = format!("/proc/{pid}");
    let root = fs::metadata(&dir).ok().map(|m| m.uid() == 0);
    let path = fs::read_link(format!("{dir}/exe")).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    // An app updated while it runs
    let path = path.strip_suffix(" (deleted)").unwrap_or(&path).to_string();
    let name = match Path::new(&path).file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => fs::read_to_string(format!("{dir}/comm")).unwrap_or_default().trim().to_string(),
    };
    (path, name, root)
}

fn info_of(n: isize, w: &Window, rect: Rect, own: Option<u32>) -> WindowInfo {
    let (path, process, elevated) = if w.pid == 0 { Default::default() } else { program(w.pid) };
    WindowInfo {
        hwnd: n,
        title: w.title.clone(),
        class: w.app_id.clone(),
        pid: w.pid,
        process,
        app: String::new(),
        path,
        rect,
        minimized: w.state & MINIMIZED != 0,
        maximized: w.state & MAXIMIZED != 0,
        foreground: w.state & ACTIVE != 0,
        elevated,
        own: own.is_some_and(|p| p == w.pid) || w.title == CONSOLE_TITLE,
    }
}

/// All windows, front to back, and with each whether a taskbar shows it.
fn all() -> Vec<(bool, WindowInfo)> {
    let Ok(k) = kwin::get() else { return Vec::new() };
    let all = k.windows();
    let own = started_from().iter().copied().find(|p| all.iter().any(|(_, w, _)| w.pid == *p));
    all.iter().map(|(n, w, rect)| (w.listed(), info_of(*n, w, *rect, own))).collect()
}

fn app_name(w: &WindowInfo) -> String {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    let name = cache.entry(w.class.clone()).or_insert_with(|| apps::name_of(&w.class)).clone();
    name.unwrap_or_else(|| w.process.clone())
}

/// Windows the user would see, sorted top to bottom (z-order).
pub fn list() -> Vec<WindowInfo> {
    all()
        .into_iter()
        .filter(|(listed, w)| *listed && !w.title.is_empty())
        .map(|(_, mut w)| {
            w.app = app_name(&w);
            w
        })
        .collect()
}

/// What is known of a window by its number (`WindowInfo::hwnd`).
pub fn info(h: isize) -> WindowInfo {
    all().into_iter().map(|(_, w)| w).find(|w| w.hwnd == h).unwrap_or(WindowInfo {
        hwnd: h,
        title: String::new(),
        class: String::new(),
        pid: 0,
        process: String::new(),
        app: String::new(),
        path: String::new(),
        rect: Rect { x: 0, y: 0, w: 0, h: 0 },
        minimized: false,
        maximized: false,
        foreground: false,
        elevated: None,
        own: false,
    })
}

/// Apps have windows of their own here, with nothing between them and the desktop.
pub fn is_store_frame(_process: &str) -> bool {
    false
}

pub fn foreground() -> Option<WindowInfo> {
    all().into_iter().map(|(_, w)| w).find(|w| w.foreground)
}

/// Not known yet: KWin does not list KDE's panel among the windows.
pub fn taskbar() -> Option<WindowInfo> {
    None
}

/// The top-level window at a point of the screen; 0 if there is none.
pub fn root_at(x: i32, y: i32) -> isize {
    all().into_iter().map(|(_, w)| w).find(|w| !w.minimized && w.rect.contains(x, y)).map_or(0, |w| w.hwnd)
}

pub fn focus(h: isize) -> Result<()> {
    let k = kwin::get()?;
    k.set(h, MINIMIZED, false)?;
    k.set(h, ACTIVE, true)?;
    if !k.becomes(h, ACTIVE, Duration::from_secs(1)) {
        bail!(Msg::new("err.focus_failed"));
    }
    // Until it is drawn there
    thread::sleep(Duration::from_millis(150));
    Ok(())
}

pub fn maximize(h: isize) {
    let _ = kwin::get().and_then(|k| k.set(h, MAXIMIZED, true));
}

pub fn minimize(h: isize) {
    let _ = kwin::get().and_then(|k| k.set(h, MINIMIZED, true));
}

pub fn close(h: isize) -> Result<()> {
    kwin::get()?.close(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_and_where_it_came_from() {
        let (path, name, root) = program(std::process::id());
        assert_eq!(Path::new(&path), std::env::current_exe().unwrap());
        assert!(path.ends_with(&name) && !name.is_empty());
        assert_eq!(root, Some(super::super::token::as_computer()));
        assert_eq!(started_from().first(), Some(&std::os::unix::process::parent_id()));
        assert_eq!(program(u32::MAX), (String::new(), String::new(), None));
    }
}
