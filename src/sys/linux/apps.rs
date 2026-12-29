//! The apps the desktop has: not written for Linux yet.

use anyhow::Result;

use crate::i18n::Msg;
use crate::sys::apps::App;

pub fn list() -> Result<Vec<App>> {
    super::not_yet()
}

pub fn start(_app: &App) -> Result<()> {
    super::not_yet()
}

pub fn open_url(_url: &str) -> Result<()> {
    super::not_yet()
}

pub fn open(_path: &str) -> Result<()> {
    super::not_yet()
}

pub fn check_open(_path: &str) -> std::result::Result<(), Msg> {
    Err(Msg::new("err.not_on_linux"))
}
