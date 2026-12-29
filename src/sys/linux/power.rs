//! Preventing sleep, session lock state, locking, shutting down: not written for Linux yet.

use anyhow::Result;

use crate::sys::power::LockState;

pub fn keep_awake(_on: bool, _display: bool) {}

/// Keeps the display on while it is held.
pub struct DisplayOn;

impl DisplayOn {
    pub fn hold() -> Result<DisplayOn> {
        super::not_yet()
    }
}

pub fn lock_state() -> LockState {
    LockState::Unknown
}

pub fn is_remote_session() -> bool {
    false
}

pub fn lock() -> Result<()> {
    super::not_yet()
}

pub fn shutdown(_secs: u32) -> Result<()> {
    super::not_yet()
}

pub fn cancel_shutdown() -> Result<()> {
    super::not_yet()
}
