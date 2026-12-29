//! Preventing sleep, session lock state, locking, shutting down.

use serde::Serialize;

pub use super::os::power::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LockState {
    Locked,
    Unlocked,
    Unknown,
}

/// How long a shutdown from the panel or a macro waits, so it can still be cancelled.
pub const SHUTDOWN_SECS: u32 = 15;
