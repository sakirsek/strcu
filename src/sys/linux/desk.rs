//! What is in front: the desktop, or a screen the system keeps to itself. The compositor draws both and takes the
//! input for both, so no thread has to follow anything here.

pub fn follow() -> Option<String> {
    None
}

/// Whether the lock screen or the sign-in screen is in front.
pub fn secure_in_front() -> bool {
    super::power::lock_state() == crate::sys::power::LockState::Locked
}
