//! The computer's clock, as whoever sits at it reads it.

pub use super::os::clock::*;

/// A moment of local time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Local {
    pub y: i32,
    pub mo: u32,
    pub d: u32,
    pub h: u32,
    pub mi: u32,
    pub s: u32,
}
