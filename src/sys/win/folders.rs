//! Where things are kept on Windows: the user's own folders, and StrCu's.

use std::fs::Metadata;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::Result;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Pictures, FOLDERID_Videos, KF_FLAG_DEFAULT,
    SHGetKnownFolderPath,
};

use crate::files::Root;

/// Where one of the user's own folders is (it may have been moved, to OneDrive say).
pub fn of(root: Root) -> Result<PathBuf> {
    let id = match root {
        Root::Desktop => &FOLDERID_Desktop,
        Root::Documents => &FOLDERID_Documents,
        Root::Downloads => &FOLDERID_Downloads,
        Root::Pictures => &FOLDERID_Pictures,
        Root::Videos => &FOLDERID_Videos,
    };
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)?;
        let s = p.to_string();
        CoTaskMemFree(Some(p.0 as _));
        Ok(PathBuf::from(s?))
    }
}

/// Is a file or folder one the system keeps out of sight?
pub fn hidden(_name: &str, m: &Metadata) -> bool {
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    m.file_attributes() & (HIDDEN | SYSTEM) != 0
}

/// Reads one of StrCu's own files. Nobody but the computer and the administrators can have put it there.
pub fn read(path: &Path) -> std::io::Result<String> {
    std::fs::read_to_string(path)
}

/// `%ProgramData%\StrCu`, where StrCu keeps its settings (paths.rs).
pub fn data(key: &str) -> PathBuf {
    PathBuf::from(std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into())).join(key)
}

/// Makes the folder StrCu keeps its settings in, unless it is there. The service closes it (paths.rs).
pub fn create(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// `%LOCALAPPDATA%\strcu`, where 1.x kept them.
pub fn old_data(key: &str) -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into())).join(key.to_lowercase()))
}

/// Where the service leaves its log: with everything else, in a folder only administrators may write to.
pub fn service_log(key: &str) -> PathBuf {
    data(key)
}
