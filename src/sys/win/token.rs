//! Who a process is: this one's account and session, and whether a process runs as administrator. The pipe,
//! the settings folder, the agent and the window list all ask.

use anyhow::{Context, Result};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    GetTokenInformation, PSID, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcessToken};
use windows::Win32::System::WindowsProgramming::GetUserNameW;
use windows::core::PWSTR;

/// The system account, which is what StrCu runs as once it is a service.
pub const SYSTEM: &str = "S-1-5-18";
/// The administrators: what a service makes comes out owned by this group rather than by the system.
pub const ADMINS: &str = "S-1-5-32-544";

/// The account the settings folder is given to.
pub fn computer() -> String {
    SYSTEM.into()
}

/// The accounts whose files and pipes may be StrCu's own. A person's program cannot give what it makes to
/// either, so what belongs to them was made with the rights StrCu runs with.
pub fn trusted() -> Vec<String> {
    vec![SYSTEM.into(), ADMINS.into()]
}

/// Running as the computer (the service and its worker) rather than as the person who started StrCu.
pub fn as_computer() -> bool {
    own_sid().is_some_and(|sid| sid == SYSTEM)
}

/// The account's name, as Windows writes it.
pub fn user_name() -> Result<String> {
    let mut name = [0u16; 257];
    let mut len = name.len() as u32;
    unsafe { GetUserNameW(Some(PWSTR(name.as_mut_ptr())), &mut len) }.context("the account name")?;
    // The length counts the closing zero
    Ok(String::from_utf16_lossy(&name[..(len as usize).saturating_sub(1)]))
}

/// This process's own account, as an SID string ("S-1-5-18" for the system).
pub fn own_sid() -> Option<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut need = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut need);
        let mut buf = vec![0u8; need as usize];
        let read = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), need, &mut need);
        let _ = CloseHandle(token);
        read.ok()?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        sid_string(user.User.Sid)
    }
}

pub fn sid_string(sid: PSID) -> Option<String> {
    unsafe {
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(sid, &mut text).ok()?;
        let s = text.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        s
    }
}

/// This process's session.
pub fn own_session() -> u32 {
    let mut session = u32::MAX;
    unsafe {
        let _ = ProcessIdToSessionId(GetCurrentProcessId(), &mut session);
    }
    session
}

/// Is this process running as administrator?
pub fn elevated() -> bool {
    elevated_of(unsafe { GetCurrentProcess() }).unwrap_or(false)
}

/// Does a process run as administrator? None when its token cannot be read.
pub fn elevated_of(process: HANDLE) -> Option<bool> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let mut raised = TOKEN_ELEVATION::default();
        let mut size = 0u32;
        let read = GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut raised).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        );
        let _ = CloseHandle(token);
        read.is_ok().then_some(raised.TokenIsElevated != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_has_an_account_a_session_and_an_answer_about_administrator() {
        let sid = own_sid().expect("this process has an account");
        assert!(sid.starts_with("S-1-5-"), "{sid}");
        assert_ne!(own_session(), u32::MAX);
        assert_eq!(elevated_of(unsafe { GetCurrentProcess() }), Some(elevated()));
    }
}
