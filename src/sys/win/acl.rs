//! Who a file or folder belongs to and who may open it: how the settings folder is closed (paths.rs).

use std::path::Path;

use anyhow::{Context, Result};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LUID, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, GetNamedSecurityInfoW,
    ProgressInvokeNever, SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW, TREE_SEC_INFO_RESET,
    TreeSetNamedSecurityInfoW,
};
use windows::Win32::Security::{
    ACL, AdjustTokenPrivileges, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, LUID_AND_ATTRIBUTES,
    LookupPrivilegeValueW, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SE_PRIVILEGE_ENABLED, SE_RESTORE_NAME, SE_TAKE_OWNERSHIP_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES,
    TOKEN_QUERY,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{HSTRING, PCWSTR};

/// The system and administrators may do anything, everyone else nothing; `P` keeps the parent's rule out.
pub const CLOSED: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

/// The same, readable by everybody who uses this computer (`BU`); `P` so the folder's rule is not inherited.
pub const READABLE: &str = "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FR;;;BU)";

/// One rule over a whole tree, with an owner unless `owner` is None: writing an owner needs a right even the
/// owner lacks, so None is how what we own is opened again.
pub fn tree(dir: &Path, owner: Option<&str>, sddl: &str) -> Result<()> {
    allow_taking_what_is_not_ours();
    let (path, sddl) = (HSTRING::from(dir.as_os_str()), HSTRING::from(sddl));
    let owner = owner.map(HSTRING::from);
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&sddl, SDDL_REVISION_1, &mut sd, None)?;
        let mut sid = PSID::default();
        let mut what = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
        let r = (|| {
            if let Some(owner) = &owner {
                ConvertStringSidToSidW(owner, &mut sid)?;
                what |= OWNER_SECURITY_INFORMATION;
            }
            let mut dacl: *mut ACL = std::ptr::null_mut();
            let mut present = Default::default();
            let mut defaulted = Default::default();
            GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted)?;
            TreeSetNamedSecurityInfoW(
                PCWSTR(path.as_ptr()),
                SE_FILE_OBJECT,
                what,
                (!sid.is_invalid()).then_some(sid),
                None,
                Some(dacl),
                None,
                // What the children had of their own goes; what they have afterwards comes from the folder
                TREE_SEC_INFO_RESET,
                None,
                ProgressInvokeNever,
                None,
            )
            .ok()
        })();
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        if !sid.is_invalid() {
            let _ = LocalFree(Some(HLOCAL(sid.0)));
        }
        r.with_context(|| format!("{}", dir.display()))?;
    }
    Ok(())
}

/// Turns on the rights to take somebody else's folder and write an owner that is not us. The computer has
/// both; a person has neither, and the taking fails where it should.
fn allow_taking_what_is_not_ours() {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token).is_err() {
            return;
        }
        for name in [SE_TAKE_OWNERSHIP_NAME, SE_RESTORE_NAME] {
            let mut luid = LUID::default();
            if LookupPrivilegeValueW(None, name, &mut luid).is_err() {
                continue;
            }
            let want = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }],
            };
            let _ = AdjustTokenPrivileges(token, false, Some(&want), 0, None, None);
        }
        let _ = CloseHandle(token);
    }
}

/// Who a file or folder belongs to, as an SID string ("S-1-5-18" for the computer itself).
pub fn owner_of(path: &Path) -> Result<String> {
    let name = HSTRING::from(path.as_os_str());
    unsafe {
        let mut owner = PSID::default();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        GetNamedSecurityInfoW(PCWSTR(name.as_ptr()), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION, Some(&mut owner), None, None, None, &mut sd)
            .ok()
            .with_context(|| format!("{}", path.display()))?;
        let who = super::token::sid_string(owner);
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        who.with_context(|| format!("who {} belongs to", path.display()))
    }
}

/// Replaces whatever a file or folder inherited from `%ProgramData%` with `sddl`.
pub fn set_rule(dir: &Path, sddl: &str) -> Result<()> {
    let sddl = HSTRING::from(sddl);
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let path = HSTRING::from(dir.as_os_str());
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&sddl, SDDL_REVISION_1, &mut sd, None)?;
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut present = Default::default();
        let mut defaulted = Default::default();
        let r = GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted)
            .and_then(|()| {
                SetNamedSecurityInfoW(
                    PCWSTR(path.as_ptr()),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    None,
                    None,
                    Some(dacl),
                    None,
                )
                .ok()
            });
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        r.with_context(|| format!("{}", dir.display()))?;
    }
    Ok(())
}

#[cfg(test)]
/// The rule on a file or folder now, as SDDL: "D:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)". Tests check this
/// rather than whether they can read the folder, which differs for an administrator (the build server).
pub fn rule_of(path: &Path) -> Result<String> {
    use windows::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
    };
    use windows::core::PWSTR;

    let name = HSTRING::from(path.as_os_str());
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        GetNamedSecurityInfoW(PCWSTR(name.as_ptr()), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, None, None, None, None, &mut sd)
            .ok()
            .with_context(|| format!("{}", path.display()))?;
        let mut text = PWSTR::null();
        let r = ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, SDDL_REVISION_1, DACL_SECURITY_INFORMATION, &mut text, None);
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        r?;
        let out = text.to_string()?;
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(out)
    }
}
