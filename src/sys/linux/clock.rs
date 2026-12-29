//! The computer's clock.

use crate::sys::clock::Local;

/// The local time now.
pub fn local() -> Local {
    // SAFETY: `time` takes a null pointer, and `localtime_r` fills the zeroed structure it is given
    let t = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut t: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut t);
        t
    };
    let n = |v: i32| u32::try_from(v).unwrap_or_default();
    // The month counts from 0; a leap second would be a 60
    Local { y: t.tm_year + 1900, mo: n(t.tm_mon) + 1, d: n(t.tm_mday), h: n(t.tm_hour), mi: n(t.tm_min), s: n(t.tm_sec).min(59) }
}
