//! The operating system layer on Linux.
//!
//! What still says `not_yet` is on its way: StrCu builds, starts and is tested here before it can do everything
//! it does on Windows.

mod a11y;
pub mod acl;
pub mod agent;
pub mod apps;
pub mod clipboard;
pub mod clock;
pub mod desk;
pub mod discover;
pub mod explorer;
pub mod eyes;
mod fds;
pub mod firewall;
pub mod folders;
pub mod icons;
pub mod input;
pub mod installer;
pub mod instance;
mod keymap;
mod kwin;
pub mod net;
mod panel;
mod switch;
pub mod pipe;
pub mod ports;
pub mod power;
pub mod proc;
pub mod screen;
pub mod service;
mod root;
mod session;
pub mod sign;
pub mod token;
pub mod uia;
pub mod window;

use anyhow::Result;

use crate::i18n::Msg;

/// Called once at process start: nothing to set up here.
pub fn init() {}

/// The answer of a part that is not written for Linux yet.
fn not_yet<T>() -> Result<T> {
    Err(Msg::new("err.not_on_linux").into())
}
