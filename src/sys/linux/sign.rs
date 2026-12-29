//! Who signed a program. Programs are not signed here: a package's are vouched for by the system that installed it.

use std::path::Path;

use anyhow::Result;

pub fn signer(_path: &Path) -> Result<String> {
    super::not_yet()
}
