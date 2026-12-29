//! Who a file or folder belongs to and who may open it: how the settings folder is closed (paths.rs). A rule is
//! the file mode, in octal.

use std::fs::Permissions;
use std::os::unix::fs::{MetadataExt, PermissionsExt, lchown};
use std::path::Path;

use anyhow::{Context, Result};

/// The owner may do anything, everyone else nothing.
pub const CLOSED: &str = "0700";

/// The same, readable by everybody who uses this computer.
pub const READABLE: &str = "0644";

fn mode(rule: &str) -> Result<u32> {
    u32::from_str_radix(rule, 8).with_context(|| format!("not a file mode: {rule}"))
}

/// Gives a folder and everything in it one owner (unless it is None) and one rule. Links are given away but not
/// followed: what they point to is not in the folder.
pub fn tree(dir: &Path, owner: Option<&str>, rule: &str) -> Result<()> {
    let owner = owner.map(str::parse::<u32>).transpose().context("the owner")?;
    one(dir, owner, mode(rule)?)
}

fn one(path: &Path, owner: Option<u32>, mode: u32) -> Result<()> {
    let shown = || format!("{}", path.display());
    let kind = std::fs::symlink_metadata(path).with_context(shown)?.file_type();
    if let Some(owner) = owner {
        lchown(path, Some(owner), None).with_context(shown)?;
    }
    if kind.is_symlink() {
        return Ok(());
    }
    // Running a file is not among the things the rule gives
    let mode = if kind.is_dir() { mode } else { mode & 0o666 };
    std::fs::set_permissions(path, Permissions::from_mode(mode)).with_context(shown)?;
    if kind.is_dir() {
        for e in std::fs::read_dir(path).with_context(shown)? {
            one(&e?.path(), owner, mode)?;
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
