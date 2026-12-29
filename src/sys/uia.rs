//! Names and positions of the clickable elements on the screen, from the system's accessibility data.

use serde::Serialize;

use super::Rect;
pub use super::os::uia::*;

#[derive(Debug, Clone, Serialize)]
pub struct Element {
    pub id: usize,
    pub name: String,
    pub kind: &'static str,
    pub rect: Rect,
    /// Title of the window the element belongs to, or "taskbar".
    pub source: String,
}

pub(super) fn clean_name(s: &str) -> String {
    s.replace('\u{200e}', "").lines().next().unwrap_or_default().trim().to_string()
}

/// Finds by name: exact match first, then containing (case-insensitive). Best candidates first.
pub fn find_by_name<'a>(elements: &'a [Element], query: &str) -> Vec<&'a Element> {
    let q = query.to_lowercase();
    let mut exact: Vec<&Element> = elements.iter().filter(|e| e.name.to_lowercase() == q).collect();
    if exact.is_empty() {
        exact = elements.iter().filter(|e| e.name.to_lowercase().contains(&q)).collect();
        exact.sort_by_key(|e| e.name.len());
    }
    exact
}
