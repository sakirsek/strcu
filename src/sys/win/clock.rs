//! The computer's clock.

use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::sys::clock::Local;

/// The local time now.
pub fn local() -> Local {
    let t = unsafe { GetLocalTime() };
    Local {
        y: t.wYear.into(),
        mo: t.wMonth.into(),
        d: t.wDay.into(),
        h: t.wHour.into(),
        mi: t.wMinute.into(),
        s: t.wSecond.into(),
    }
}
