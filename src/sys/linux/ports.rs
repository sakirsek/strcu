//! StrCu's two fixed ports. Nothing takes a port ahead of time here, so there is nothing to set aside.

use anyhow::Result;

use crate::sys::ports::Kept;

pub fn keep(_port: u16) -> Result<Kept> {
    Ok(Kept::Already)
}

pub fn give_back(_port: u16) -> Result<()> {
    Ok(())
}
