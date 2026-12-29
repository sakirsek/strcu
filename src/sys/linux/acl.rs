//! Who a file or folder belongs to and who may open it: how the settings folder is closed (paths.rs). A rule is
//! the file mode, in octal.

use std::ffi::CStr;
use std::fs::Permissions;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use anyhow::{Context, Result};
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, Uid, chownat, fchmod, fchown, fstat, openat};
use rustix::io::Errno;

/// The owner may do anything, everyone else nothing.
pub const CLOSED: &str = "0700";

/// The same, readable by everybody who uses this computer.
pub const READABLE: &str = "0644";

fn mode(rule: &str) -> Result<u32> {
    u32::from_str_radix(rule, 8).with_context(|| format!("not a file mode: {rule}"))
}

/// Gives a folder and everything in it one owner (unless it is None) and one rule. Links are given away but not
/// followed: what they point to is not in the folder.
///
/// Root does this in a folder that somebody else can write to. So a thing is opened first, and what is open is changed:
/// a name could lead elsewhere from one step to the next.
pub fn tree(dir: &Path, owner: Option<&str>, rule: &str) -> Result<()> {
    let owner = owner.map(str::parse::<u32>).transpose().context("the owner")?.map(Uid::from_raw);
    let name = std::ffi::CString::new(dir.as_os_str().as_bytes())?;
    one(CWD, &name, owner, mode(rule)?).with_context(|| format!("{}", dir.display()))
}

fn one(place: BorrowedFd, name: &CStr, owner: Option<Uid>, mode: u32) -> Result<()> {
    let shown = || name.to_string_lossy().into_owned();
    let how = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let open = match openat(place, name, how, Mode::empty()) {
        // A link, or something else that is no file
        Err(Errno::LOOP | Errno::NXIO) => {
            return chownat(place, name, owner, None, AtFlags::SYMLINK_NOFOLLOW).with_context(shown);
        }
        open => open.with_context(shown)?,
    };
    let what = fstat(&open).with_context(shown)?;
    let is_dir = FileType::from_raw_mode(what.st_mode).is_dir();
    // A file that has a second name somewhere else is not only in this folder
    if !is_dir && what.st_nlink > 1 {
        return Ok(());
    }
    if owner.is_some() {
        fchown(&open, owner, None).with_context(shown)?;
    }
    // Running a file is not among the things the rule gives
    fchmod(&open, Mode::from_raw_mode(if is_dir { mode } else { mode & 0o666 })).with_context(shown)?;
    if is_dir {
        for e in Dir::read_from(&open).with_context(shown)? {
            let e = e.with_context(shown)?;
            if ![c".", c".."].contains(&e.file_name()) {
                one(open.as_fd(), e.file_name(), owner, mode).with_context(shown)?;
            }
        }
    }
    Ok(())
}

/// Who a file or folder belongs to, as a user number.
pub fn owner_of(path: &Path) -> Result<String> {
    let meta = std::fs::symlink_metadata(path).with_context(|| format!("{}", path.display()))?;
    Ok(meta.uid().to_string())
}

/// Puts one rule on one file or folder.
pub fn set_rule(path: &Path, rule: &str) -> Result<()> {
    std::fs::set_permissions(path, Permissions::from_mode(mode(rule)?)).with_context(|| format!("{}", path.display()))
}

/// The rule on a file or folder now.
#[cfg(test)]
pub fn rule_of(path: &Path) -> Result<String> {
    Ok(format!("{:04o}", std::fs::symlink_metadata(path)?.mode() & 0o7777))
}
