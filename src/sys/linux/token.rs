//! Who a process is. An account is its user number, written out ("0" for root).

use std::ffi::CStr;

use anyhow::{Context, Result};
use rustix::process::{geteuid, getuid};

/// The computer's own account.
pub const COMPUTER: &str = "0";
/// The accounts whose files and sockets may be StrCu's own: nobody else can give what they make to root.
pub const TRUSTED: &[&str] = &[COMPUTER];

/// Running as the computer (the service and its worker) rather than as the person who started StrCu.
pub fn as_computer() -> bool {
    geteuid().is_root()
}

/// This process's own account.
pub fn own_sid() -> Option<String> {
    Some(getuid().as_raw().to_string())
}

/// Whose session this is: the user's number, as one user has one session at the screen.
pub fn own_session() -> u32 {
    getuid().as_raw()
}

/// Is this process running as administrator?
pub fn elevated() -> bool {
    geteuid().is_root()
}

/// The account's name.
pub fn user_name() -> Result<String> {
    // SAFETY: `getpwuid_r` fills the structure and the buffer it is given, and what the structure points to is
    // copied before either goes
    unsafe {
        let mut entry: libc::passwd = std::mem::zeroed();
        let mut buf = vec![0; 16 << 10];
        let mut found = std::ptr::null_mut();
        libc::getpwuid_r(getuid().as_raw(), &mut entry, buf.as_mut_ptr(), buf.len(), &mut found);
        (!found.is_null()).then(|| CStr::from_ptr(entry.pw_name).to_string_lossy().into_owned())
    }
    .context("the account name")
}
