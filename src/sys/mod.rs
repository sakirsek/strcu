//! Operating system layer. Everything works in physical pixel coordinates.
//!
//! What is the same everywhere is in this folder; `os` is the part for the system StrCu is built for (`win/` or
//! `linux/`), and both offer the same functions under the same names.

#[cfg(windows)]
#[path = "win/mod.rs"]
mod os;
#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
mod os;

pub mod apps;
pub mod clock;
pub mod discover;
pub mod input;
pub mod instance;
pub mod net;
pub mod ports;
pub mod power;
pub mod screen;
pub mod service;
pub mod uia;
pub mod window;

#[cfg(target_os = "linux")]
pub use os::{eyes, networks};
pub use os::{
    acl, agent, clipboard, desk, explorer, firewall, folders, icons, init, installer, pipe, proc, token,
};
/// Who signed a program. Programs are not signed on Linux: the package that brings one vouches for it.
#[cfg(windows)]
pub use os::sign;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn from_ltrb(l: i32, t: i32, r: i32, b: i32) -> Self {
        Rect { x: l, y: t, w: r - l, h: b - t }
    }

    pub fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    /// Overlapping area; None if they do not intersect.
    pub fn intersect(&self, o: &Rect) -> Option<Rect> {
        let (l, t) = (self.x.max(o.x), self.y.max(o.y));
        let (r, b) = ((self.x + self.w).min(o.x + o.w), (self.y + self.h).min(o.y + o.h));
        (r > l && b > t).then(|| Rect::from_ltrb(l, t, r, b))
    }
}
