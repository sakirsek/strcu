//! The clipboard: not written for Linux yet.

use anyhow::Result;

pub fn get() -> Result<Option<String>> {
    super::not_yet()
}

pub fn set(_text: &str) -> Result<()> {
    super::not_yet()
}

pub fn set_image(_png: &[u8]) -> Result<()> {
    super::not_yet()
}
