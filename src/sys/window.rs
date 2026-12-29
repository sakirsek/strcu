//! Top-level windows, as every system's part lists them.

use serde::Serialize;

use super::Rect;
pub use super::os::window::*;

#[derive(Debug, Clone, Serialize)]
pub struct WindowInfo {
    /// The window's number, which the panel and the macros hand back to name it
    pub hwnd: isize,
    pub title: String,
    pub class: String,
    pub pid: u32,
    pub process: String,
    /// The name the user knows: the exe's description ("Microsoft Excel"), the title for a Store app.
    /// Filled only by `list()`.
    pub app: String,
    /// The process's exe path (for the icon, which on Linux goes by the class); not sent to the panel.
    #[serde(skip)]
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub path: String,
    pub rect: Rect,
    pub minimized: bool,
    pub maximized: bool,
    pub foreground: bool,
    /// Whether the window runs as administrator. StrCu 2.0 can click and type into one all the same - it
    /// runs with the rights of the computer - but it is worth knowing which window that is.
    pub elevated: Option<bool>,
    /// strcu's own window: closing it also closes strcu and remote access.
    pub own: bool,
}

/// Title of the `strcu serve` console; also lets the panel recognise strcu's own window.
pub const CONSOLE_TITLE: &str = crate::brand::NAME;

/// First window whose title or process name contains the text (case-insensitive).
pub fn find(query: &str) -> Option<WindowInfo> {
    let q = query.to_lowercase();
    list()
        .into_iter()
        .find(|w| w.title.to_lowercase().contains(&q) || w.process.to_lowercase().contains(&q))
}
