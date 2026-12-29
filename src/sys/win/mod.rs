//! The operating system layer on Windows.

pub mod acl;
pub mod agent;
pub mod apps;
pub mod clipboard;
pub mod clock;
pub mod desk;
pub mod discover;
pub mod explorer;
pub mod firewall;
pub mod folders;
pub mod icons;
pub mod input;
pub mod installer;
pub mod instance;
pub mod net;
pub mod pipe;
pub mod ports;
pub mod power;
pub mod proc;
pub mod screen;
pub mod service;
pub mod sign;
pub mod token;
pub mod uia;
pub mod window;

use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};

/// Called once at process start. Without it, on a display scaled to 125% Windows shows us a virtual world
/// (e.g. 2048x1152 instead of 2560x1440) and screenshot and click coordinates no longer match.
pub fn init() {
    // Returns an error if a manifest or an earlier call already set it; that is fine.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub(crate) fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}
