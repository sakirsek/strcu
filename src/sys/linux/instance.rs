//! One StrCu at a time: a second start brings the running one's window to the front instead.

use std::fs::{File, TryLockError};

/// Held until StrCu exits; the lock goes with the process, even after a crash.
#[must_use]
pub struct Instance(#[allow(dead_code)] Option<File>);

/// None if StrCu is already running in this session. If the check itself fails, running is allowed.
pub fn claim() -> Option<Instance> {
    let path = super::folders::runtime().join(format!("{}.lock", crate::brand::KEY.to_lowercase()));
    let Ok(file) = File::options().create(true).append(true).open(path) else { return Some(Instance(None)) };
    match file.try_lock() {
        Err(TryLockError::WouldBlock) => None,
        _ => Some(Instance(Some(file))),
    }
}
