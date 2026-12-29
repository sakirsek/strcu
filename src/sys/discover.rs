//! System discovery: operating system, displays, hardware, language/keyboard, session state.

use serde::Serialize;

use super::Rect;
use super::power::LockState;
pub use super::os::discover::*;

#[derive(Debug, Clone, Serialize)]
pub struct SystemProfile {
    pub os: OsInfo,
    pub cpu: String,
    pub threads: usize,
    pub memory_gb: f64,
    pub monitors: Vec<Monitor>,
    pub virtual_screen: Rect,
    pub ui_language: String,
    pub locale: String,
    pub keyboard_layout: String,
    pub default_browser: Option<String>,
    pub session: Session,
}

#[derive(Debug, Clone, Serialize)]
pub struct OsInfo {
    pub name: String,
    pub version: String,
    pub build: String,
    pub arch: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct Monitor {
    pub device: String,
    pub primary: bool,
    /// Physical pixels
    pub rect: Rect,
    pub dpi: u32,
    pub scale_percent: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct Session {
    pub lock: LockState,
    pub remote: bool,
}
