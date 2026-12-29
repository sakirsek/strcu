//! Names and positions of the clickable elements on the screen, from what the programs say for screen readers (a11y.rs).

use anyhow::Result;

use super::a11y::{Asked, Into, Node, Place, role, state};
use super::{eyes, panel, window};
use crate::sys::Rect;
use crate::sys::uia::{Element, clean_name};

/// The elements the panel lists: what can be clicked.
fn kind_of(n: &Node) -> Option<&'static str> {
    Some(match n.role {
        43 | 62 | 129 => "button",
        8 | 33 | 35 | 45 => "menu item",
        37 => "tab",
        // Also the icons of a desktop or a folder
        role::LIST_ITEM | role::CANVAS | 13 | 26 => "list item",
        88 => "link",
        role::ENTRY | 40 | 52 => "text field",
        role::TEXT if n.has(state::EDITABLE) => "text field",
        role::CHECK_BOX | 130 => "checkbox",
        44 => "radio button",
        role::COMBO_BOX => "dropdown",
        91 => "tree item",
        56 | 90 => "data item",
        _ => return None,
    })
}

/// Kind name shown in the panel for the element under the crosshair.
fn kind_name(n: &Node) -> &'static str {
    kind_of(n).unwrap_or(match n.role {
        34 | 41 => "menu",
        role::LIST | 98 => "list",
        82 | 92..=96 => "document",
        29 | role::TEXT | 73 | 83 | 116 => "text",
        27 => "image",
        63 => "toolbar",
        104 => "title bar",
        48 => "scrollbar",
        51 => "slider",
        16 | role::FRAME | 69 => "window",
        20 | 39 | 49 | 53 | 68 => "pane",
        99 => "group",
        _ => "element",
    })
}

/// StrCu is about to end: programs need not say what is in their windows any more.
pub fn rest() {
    eyes::rest();
}

fn name_of(n: &Node) -> String {
    // The places on KDE's desktop without an icon are there too, all called "undefined"
    if n.role == role::CANVAS && n.is_empty() { String::new() } else { clean_name(&n.name) }
}

pub struct Scanner;

impl Scanner {
    pub fn new() -> Result<Self> {
        Ok(Scanner)
    }

    /// The window's things, the panel's, or for 0 the desktop's; none if its program says nothing.
    fn things(&self, h: isize, into: Into) -> Result<Vec<Node>> {
        let what = match h {
            panel::NUMBER => Asked { place: Place::Panel(panel::find()?), into },
            0 => {
                let screens = super::kwin::get()?.screens().each();
                Asked { place: Place::Desktop { pid: panel::find()?.pid, screens }, into }
            }
            _ => Asked::window(&window::of(h)?, into),
        };
        Ok(eyes::look(what)?.unwrap_or_default())
    }

    /// The foreground window + the panel. With `all`, every visible app window.
    pub fn visible_elements(&self, all: bool) -> Result<Vec<Element>> {
        let mut roots: Vec<(isize, String)> = Vec::new();
        if all {
            roots.extend(window::list().into_iter().filter(|w| !w.minimized).map(|w| (w.hwnd, w.title)));
        } else if let Some(fg) = window::foreground() {
            roots.push((fg.hwnd, fg.title));
        } else {
            roots.push((0, "desktop".into()));
        }
        roots.push((panel::NUMBER, "taskbar".into()));
        let screen = super::screen::virtual_screen();
        let mut out: Vec<Element> = Vec::new();
        for (h, title) in roots {
            // One that does not say anything of itself does not take the others with it
            let Ok(things) = self.things(h, Into::Everything) else { continue };
            for n in things.iter().filter(|n| n.has(state::SHOWING)) {
                let (Some(kind), name) = (kind_of(n), name_of(n)) else { continue };
                let rect = n.rect;
                let (cx, cy) = rect.center();
                if name.is_empty() || rect.w < 4 || rect.h < 4 || !screen.contains(cx, cy) || window::root_at(cx, cy) != h {
                    continue;
                }
                // KDE's panel has a button inside a button for one and the same thing
                if out.last().is_some_and(|e| e.name == name && e.kind == kind && e.rect == rect) {
                    continue;
                }
                out.push(Element { id: out.len(), name, kind, rect, source: title.clone() });
            }
        }
        Ok(out)
    }

    /// Element at a point: itself or its nearest named ancestor. Tells the panel what is under the crosshair.
    pub fn element_at(&self, x: i32, y: i32) -> Result<Option<Element>> {
        let h = window::root_at(x, y);
        let things = self.things(h, Into::Point(x, y))?;
        let here = |n: &Node| n.has(state::SHOWING) && n.rect.contains(x, y);
        // The smallest: some lay an empty pane as big as the window over everything. Of two of one size the inner one,
        // then the later one, which is drawn on top
        let order = |&i: &usize| {
            let n = &things[i];
            (std::cmp::Reverse(n.rect.w as i64 * n.rect.h as i64), n.deep, i)
        };
        let mut cur = (0..things.len()).filter(|&i| here(&things[i])).max_by_key(order);
        for _ in 0..4 {
            let Some(n) = cur.map(|i| &things[i]) else { break };
            // Nobody means the desktop itself, whose name is one for programmers
            let name = if h == 0 && n.parent.is_none() { String::new() } else { name_of(n) };
            if !name.is_empty() {
                let source = match h {
                    panel::NUMBER => "taskbar".into(),
                    0 => "desktop".into(),
                    _ => window::info(h).title,
                };
                return Ok(Some(Element { id: 0, name, kind: kind_name(n), rect: n.rect, source }));
            }
            cur = n.parent;
        }
        Ok(None)
    }

    /// Elements of a window with this name, as `element_at` names them (any kind, not off screen), with
    /// their kind. Whether another window covers them is not checked.
    pub fn find_named(&self, h: isize, name: &str) -> Result<Vec<(&'static str, Rect)>> {
        let things = self.things(h, Into::Everything)?;
        let named = things.iter().filter(|n| n.has(state::SHOWING) && name_of(n) == name);
        Ok(named.map(|n| (kind_name(n), n.rect)).filter(|(_, r)| r.w > 0 && r.h > 0).collect())
    }
}
