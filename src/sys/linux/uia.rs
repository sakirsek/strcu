//! The elements on the screen: not written for Linux yet.

use anyhow::Result;

use crate::sys::Rect;
use crate::sys::uia::Element;

pub struct Scanner;

impl Scanner {
    pub fn new() -> Result<Self> {
        super::not_yet()
    }

    pub fn visible_elements(&self, _all: bool) -> Result<Vec<Element>> {
        super::not_yet()
    }

    pub fn element_at(&self, _x: i32, _y: i32) -> Result<Option<Element>> {
        super::not_yet()
    }

    pub fn find_named(&self, _h: isize, _name: &str) -> Result<Vec<(&'static str, Rect)>> {
        super::not_yet()
    }
}
