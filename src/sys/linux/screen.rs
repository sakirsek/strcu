//! Taking the picture of the screen: not written for Linux yet.

use anyhow::Result;

use crate::sys::Rect;

/// The rectangle covering all monitors.
pub fn virtual_screen() -> Rect {
    Rect { x: 0, y: 0, w: 0, h: 0 }
}

pub fn grab(_area: Rect, _cursor: bool) -> Result<Vec<u8>> {
    super::not_yet()
}

pub fn grab_into(_area: Rect, _cursor: bool, _buf: &mut Vec<u8>) -> Result<()> {
    super::not_yet()
}
