//! The operating system layer on Linux: KDE Plasma on Wayland, systemd and PipeWire.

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
pub mod networks;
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
pub mod token;
pub mod uia;
pub mod window;

/// Called once at process start: nothing to set up here.
pub fn init() {}
