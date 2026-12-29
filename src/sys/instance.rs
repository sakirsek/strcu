//! One StrCu at a time: a second start brings the running one's window to the front instead.

use super::window;

pub use super::os::instance::*;

/// Brings the running StrCu's window to the front, if it can be found by its title.
pub fn show_other() {
    if let Some(w) = window::list().into_iter().find(|w| w.title == window::CONSOLE_TITLE && !w.own) {
        let _ = window::focus(w.hwnd);
    }
}
