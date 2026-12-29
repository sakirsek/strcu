//! StrCu's two fixed ports, the panel's and cloudflared's, set aside for it where the system may take them.

pub use super::os::ports::*;

/// What `keep` found.
#[derive(Debug, PartialEq)]
pub enum Kept {
    /// Excluded already: by an earlier start, or by an administrator
    Already,
    /// Excluded now; Linux does not hand out ports this low, so there is nothing to exclude there
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    Now,
}
