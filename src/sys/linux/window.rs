//! Top-level windows: not written for Linux yet.

use std::io::{IsTerminal, Write};

use anyhow::Result;

use crate::sys::Rect;
use crate::sys::window::WindowInfo;

/// Names the terminal window StrCu runs in.
pub fn set_console_title(title: &str) {
    let mut out = std::io::stdout();
    if out.is_terminal() {
        let _ = write!(out, "\x1b]0;{title}\x07");
        let _ = out.flush();
    }
}

pub fn list() -> Vec<WindowInfo> {
    Vec::new()
}

/// What is known of a window by its number (`WindowInfo::hwnd`).
pub fn info(h: isize) -> WindowInfo {
    WindowInfo {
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
    }
}

/// Apps have windows of their own here, with nothing between them and the desktop.
pub fn is_store_frame(_process: &str) -> bool {
    false
}

pub fn foreground() -> Option<WindowInfo> {
    None
}

pub fn taskbar() -> Option<WindowInfo> {
    None
}

pub fn root_at(_x: i32, _y: i32) -> isize {
    0
}

pub fn focus(_h: isize) -> Result<()> {
    super::not_yet()
}

pub fn maximize(_h: isize) {}

pub fn minimize(_h: isize) {}

pub fn close(_h: isize) -> Result<()> {
    super::not_yet()
}
