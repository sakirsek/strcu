//! What the programs say of their own windows for screen readers (AT-SPI): every button and field with its name and
//! place. uia.rs makes the panel's elements of it, explorer.rs finds the selected files in it.
//!
//! It has a message bus of its own. Each thing in a window is asked for separately, so many are asked at once.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Result;
use futures_util::{StreamExt, future::join_all, join, stream};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Type};
use zbus::{Connection, block_on, connection};

use super::kwin::{self, ACTIVE, Screens, Window};
use super::panel::Panel;
use super::switch;
use crate::sys::Rect;

/// A program that does not answer is given up on after this, and a whole window after `LOOK`.
const ANSWER: Duration = Duration::from_millis(1500);
const LOOK: Duration = Duration::from_secs(4);
/// How many things are asked about at once.
const AT_ONCE: usize = 64;
/// More than this is not looked at, in one window and in one list.
const MOST: usize = 6000;
const LONGEST: i32 = 1000;
/// Files in one folder: they are only asked for their state.
const MOST_ITEMS: usize = 20000;

/// What a thing is (`AtspiRole`), as far as StrCu cares.
pub mod role {
    pub const CANVAS: u32 = 6;
    pub const CHECK_BOX: u32 = 7;
    pub const COMBO_BOX: u32 = 11;
    pub const FRAME: u32 = 23;
    pub const LIST: u32 = 31;
    pub const LIST_ITEM: u32 = 32;
    pub const PANEL: u32 = 39;
    pub const TEXT: u32 = 61;
    pub const ENTRY: u32 = 79;
    pub const DOCUMENT_WEB: u32 = 95;
}

/// The states StrCu asks after, as bits (`AtspiStateType`).
pub mod state {
    pub const ACTIVE: u64 = 1 << 1;
    pub const EDITABLE: u64 = 1 << 7;
    pub const EXPANDED: u64 = 1 << 10;
    pub const FOCUSED: u64 = 1 << 12;
    pub const SELECTED: u64 = 1 << 23;
    pub const SHOWING: u64 = 1 << 25;
}

/// A thing's address: the program on the bus and the thing's path in it.
type Address = (String, OwnedObjectPath);

const THING: &str = "org.a11y.atspi.Accessible";
const PLACE: &str = "org.a11y.atspi.Component";
/// Places counted from the window's corner: on Wayland a program does not know where its window is.
const IN_WINDOW: u32 = 1;

/// One thing in a window.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Node {
    /// Only good on the bus it came from
    #[serde(skip)]
    address: Address,
    pub role: u32,
    pub name: String,
    pub state: u64,
    /// Where it is, in the screen's pixels
    pub rect: Rect,
    /// Where the program says it is
    raw: Rect,
    children: i32,
    pub parent: Option<usize>,
    pub deep: u32,
    /// In the part of a browser that counts in the screen's pixels while the rest of it does not
    in_page: bool,
}

impl Node {
    pub fn has(&self, state: u64) -> bool {
        self.state & state != 0
    }

    pub fn is_empty(&self) -> bool {
        self.children == 0
    }
}

/// One line of a list.
pub struct Item {
    address: Address,
    pub state: u64,
}

/// What to look at.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Asked {
    pub place: Place,
    pub into: Into,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Place {
    /// A window as KWin has it: its program, its title, whether it is in front, and the part the program draws
    Window { pid: u32, title: String, front: bool, client: Rect },
    /// KDE's panel
    Panel(Panel),
    /// The desktop, which belongs to the same program as the panel; one on each of these screens
    Desktop { pid: u32, screens: Vec<Rect> },
}

/// How far to look.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum Into {
    Everything,
    /// Only what is at this point of the screen
    Point(i32, i32),
    /// Everything but the insides of lists
    ButLists,
}

impl Asked {
    pub fn window(w: &Window, into: Into) -> Asked {
        let (pid, title, front) = (w.pid, w.title.clone(), w.state & ACTIVE != 0);
        Asked { place: Place::Window { pid, title, front, client: w.client() }, into }
    }
}

/// The part of the window a thing is in: the outermost thing around it, or itself. The things are in the order `look`
/// gives them, each after the one it is in.
pub fn part_of<'a>(nodes: &'a [Node], mut n: &'a Node) -> &'a Node {
    while let Some(p) = n.parent.map(|p| &nodes[p]).filter(|p| p.deep > 0) {
        n = p;
    }
    n
}

/// How a program's numbers become the screen's.
struct Fit {
    screens: Screens,
    /// Where the window's content starts, and its size, as KWin counts
    client: Rect,
    /// How many of KWin's pixels one of the program's is
    k: f64,
    /// The same in a page (see `Node::in_page`)
    page_k: f64,
    /// The program counts from its shadow's corner, which is this far outside
    shadow: (f64, f64),
}

impl Fit {
    /// `frame` is the size the program gives its whole window.
    fn new(screens: Screens, client: Rect, frame: Rect) -> Fit {
        let real = screens.real(client);
        let finer = client.w.max(1) as f64 / real.w.max(1) as f64;
        // Most count as KWin does; one drawn for the old window system (X11) counts in the screen's pixels
        let off = |k: f64| (frame.w as f64 * k - client.w as f64).abs();
        let k = if frame.w > 0 && off(finer) < off(1.0) { finer } else { 1.0 };
        let half = |whole: i32, own: i32| ((whole as f64 * k - own as f64) / 2.0).max(0.0);
        let shadow = if frame.w > 0 { (half(frame.w, client.w), half(frame.h, client.h)) } else { (0.0, 0.0) };
        // A shadow is a few dozen pixels: anything else is a window in the middle of changing its size
        let shadow = if shadow.0 > 60.0 || shadow.1 > 60.0 { (0.0, 0.0) } else { shadow };
        Fit { screens, client, k, page_k: finer, shadow }
    }

    /// Whether a thing covers this point of the screen, or does not say where it is.
    fn may_be_at(&self, n: &Node, x: i32, y: i32) -> bool {
        n.raw.w <= 0 || self.real(n.raw, n.in_page).contains(x, y)
    }

    fn real(&self, r: Rect, in_page: bool) -> Rect {
        let k = if in_page { self.page_k } else { self.k };
        let x = |v: i32| (self.client.x as f64 - self.shadow.0 + v as f64 * k).round() as i32;
        let y = |v: i32| (self.client.y as f64 - self.shadow.1 + v as f64 * k).round() as i32;
        self.screens.real(Rect::from_ltrb(x(r.x), y(r.y), x(r.x + r.w), y(r.y + r.h)))
    }
}

/// The way to the programs.
pub struct Bus {
    conn: Connection,
    /// Which process is behind a name on the bus: it stays the same for as long as the name is there
    pids: Mutex<HashMap<String, u32>>,
}

/// Which of a program's windows is meant, and where it is in KWin's pixels.
fn the_one(place: &Place, mut all: Vec<Node>) -> Option<(Rect, Node)> {
    let shell = |all: Vec<Node>, place: &dyn Fn(&Node) -> Option<Rect>| {
        let shown = all.into_iter().filter(|n| n.role == role::FRAME && n.has(state::SHOWING));
        shown.filter_map(|n| Some((place(&n)?, n))).next()
    };
    match place {
        Place::Window { title, front, client, .. } => {
            let off = |n: &Node| (n.raw.w - client.w).abs() + (n.raw.h - client.h).abs();
            all.retain(|n| n.name == *title || (n.has(state::SHOWING) && off(n) < 200));
            // Two windows may have the same title and the same size; only one is in front
            let far = |n: &Node| (n.name != *title, !n.has(state::SHOWING), n.has(state::ACTIVE) != *front, off(n));
            all.into_iter().min_by_key(far).map(|n| (*client, n))
        }
        Place::Panel(p) => shell(all, &|n| p.place_of(n.raw.w, n.raw.h)),
        Place::Desktop { screens, .. } => shell(all, &|n| {
            let same = screens.iter().filter(|r| (r.w, r.h) == (n.raw.w, n.raw.h));
            // Of two screens of one size the name says which it is
            same.max_by_key(|r| n.name.contains(&format!("QRect({},{} ", r.x, r.y))).copied()
        }),
    }
}

impl Bus {
    pub fn open() -> Result<Bus> {
        block_on(async {
            let session = Connection::session().await?;
            let name = "org.a11y.Bus";
            let answer = session.call_method(Some(name), "/org/a11y/bus", Some(name), "GetAddress", &()).await?;
            let address: String = answer.body().deserialize()?;
            let conn = connection::Builder::address(address.as_str())?.method_timeout(ANSWER).build().await?;
            Ok(Bus { conn, pids: Mutex::default() })
        })
    }

    pub fn is_over(&self) -> bool {
        self.conn.is_closed()
    }

    async fn ask<T, B>(&self, at: &Address, interface: &str, what: &str, with: &B) -> Result<T>
    where
        T: DeserializeOwned + Type,
        B: serde::Serialize + DynamicType,
    {
        let answer = self.conn.call_method(Some(at.0.as_str()), &at.1, Some(interface), what, with).await?;
        Ok(answer.body().deserialize()?)
    }

    async fn property<T>(&self, at: &Address, name: &str) -> Result<T>
    where
        T: TryFrom<OwnedValue>,
        T::Error: std::error::Error + Send + Sync + 'static,
    {
        let v: OwnedValue = self.ask(at, "org.freedesktop.DBus.Properties", "Get", &(THING, name)).await?;
        Ok(v.try_into()?)
    }

    /// One thing; None if it is gone or does not answer.
    async fn thing(&self, at: Address, parent: Option<usize>, deep: u32, in_page: bool) -> Option<Node> {
        let (role, name, state, raw, children) = join!(
            self.ask::<u32, _>(&at, THING, "GetRole", &()),
            self.property::<String>(&at, "Name"),
            self.state(&at),
            self.ask::<(i32, i32, i32, i32), _>(&at, PLACE, "GetExtents", &IN_WINDOW),
            self.property::<i32>(&at, "ChildCount"),
        );
        // Some things have no place of their own
        let (x, y, w, h) = raw.unwrap_or_default();
        let raw = Rect { x, y, w, h };
        let (role, name, state, children) = (role.ok()?, name.unwrap_or_default(), state?, children.unwrap_or(0));
        Some(Node { address: at, role, name, state, rect: raw, raw, children, parent, deep, in_page })
    }

    async fn children(&self, at: &Address) -> Vec<Address> {
        self.ask(at, THING, "GetChildren", &()).await.unwrap_or_default()
    }

    async fn pid(&self, name: &str) -> Option<u32> {
        if let Some(&pid) = self.pids.lock().unwrap().get(name) {
            return Some(pid);
        }
        let bus = ("org.freedesktop.DBus".to_string(), OwnedObjectPath::try_from("/org/freedesktop/DBus").ok()?);
        let pid = self.ask(&bus, "org.freedesktop.DBus", "GetConnectionUnixProcessID", &name).await.ok()?;
        self.pids.lock().unwrap().insert(name.to_string(), pid);
        Some(pid)
    }

    /// The windows of the program with this process id, as it has them.
    async fn windows_of(&self, pid: u32) -> Vec<Node> {
        let Ok(root) = OwnedObjectPath::try_from("/org/a11y/atspi/accessible/root") else { return Vec::new() };
        let programs = self.children(&("org.a11y.atspi.Registry".to_string(), root)).await;
        let pids = join_all(programs.iter().map(|p| self.pid(&p.0))).await;
        let mine = programs.into_iter().zip(pids).filter(|(_, p)| *p == Some(pid)).map(|(program, _)| program);
        let mut out = Vec::new();
        for program in mine {
            let windows = self.children(&program).await;
            out.extend(join_all(windows.into_iter().map(|w| self.thing(w, None, 0, false))).await.into_iter().flatten());
        }
        out
    }

    async fn state(&self, at: &Address) -> Option<u64> {
        let parts: Vec<u32> = self.ask(at, THING, "GetState", &()).await.ok()?;
        Some(parts.iter().rev().fold(0, |all, &part| all << 32 | part as u64))
    }

    /// What is on screen in the window `root`, as far as `into` goes.
    async fn walk(&self, root: Node, fit: Fit, into: Into) -> Vec<Node> {
        let goes = |n: &Node| match into {
            Into::Everything => true,
            Into::Point(x, y) => fit.may_be_at(n, x, y),
            Into::ButLists => n.role != role::LIST,
        };
        let until = Instant::now() + LOOK;
        let (mut nodes, mut level) = (vec![root], vec![0]);
        while !level.is_empty() && nodes.len() < MOST && Instant::now() < until {
            let open = level.iter().filter(|&&i| {
                let n: &Node = &nodes[i];
                // What is not shown has nothing shown in it; a list of a million rows would take a million questions
                let shown = n.has(state::SHOWING) || n.deep == 0;
                shown && (1..=LONGEST).contains(&n.children) && goes(n)
            });
            let asked: Vec<_> = open.map(|&i| (i, nodes[i].address.clone())).collect();
            let lists: Vec<_> = stream::iter(asked).map(|(i, a)| async move { (i, self.children(&a).await) }).buffered(AT_ONCE).collect().await;
            let new: Vec<_> = lists.into_iter().flat_map(|(i, list)| list.into_iter().map(move |a| (i, a))).collect();
            let whole = nodes[0].raw.w;
            let looks = new.into_iter().map(|(i, a)| {
                let (deep, in_page) = (nodes[i].deep + 1, nodes[i].in_page);
                async move {
                    let mut n = self.thing(a, Some(i), deep, in_page).await?;
                    // A page wider than its window is counted in other pixels than the window
                    n.in_page |= n.role == role::DOCUMENT_WEB && n.raw.w as f64 > whole as f64 * 1.02;
                    Some(n)
                }
            });
            let found: Vec<Option<Node>> = stream::iter(looks).buffered(AT_ONCE).collect().await;
            let first = nodes.len();
            nodes.extend(found.into_iter().flatten());
            level = (first..nodes.len()).collect();
        }
        for n in &mut nodes {
            n.rect = fit.real(n.raw, n.in_page);
        }
        in_order(nodes)
    }

    /// The things in a window, in the panel or on the desktop, each after the one it is in; None if the program says
    /// nothing of it.
    pub fn look(&self, what: &Asked) -> Result<Option<Vec<Node>>> {
        switch::on()?;
        block_on(async {
            let pid = match &what.place {
                Place::Window { pid, .. } | Place::Desktop { pid, .. } => *pid,
                Place::Panel(p) => p.pid,
            };
            let (place, root) = loop {
                let all = self.windows_of(pid).await;
                let said = !all.is_empty();
                if let Some(found) = the_one(&what.place, all) {
                    break found;
                }
                // Just told that somebody asks, a program takes a moment to start answering, and KDE to show its panel
                let is_window = matches!(what.place, Place::Window { .. });
                if (is_window && said) || !switch::is_fresh() {
                    return Ok(None);
                }
                async_io::Timer::after(Duration::from_millis(200)).await;
            };
            let fit = Fit::new(kwin::get()?.screens(), place, root.raw);
            Ok(Some(self.walk(root, fit, what.into).await))
        })
    }

    /// What a thing says of itself besides its name.
    pub fn description(&self, n: &Node) -> Result<String> {
        block_on(self.property(&n.address, "Description"))
    }

    /// Every item of a list with its state, those that are scrolled out of view as well.
    pub fn items(&self, list: &Node) -> Result<Vec<Item>> {
        block_on(async {
            let all = self.children(&list.address).await;
            anyhow::ensure!(all.len() <= MOST_ITEMS, "too many files in the folder");
            let states = stream::iter(&all).map(|a| self.state(a)).buffered(AT_ONCE).collect::<Vec<_>>().await;
            Ok(all.into_iter().zip(states).map(|(address, s)| Item { address, state: s.unwrap_or(0) }).collect())
        })
    }

    /// The names of items, in the same order; empty for one that does not answer.
    pub fn names<'a>(&self, items: impl IntoIterator<Item = &'a Item>) -> Vec<String> {
        block_on(async {
            let names = stream::iter(items).map(|i| self.property::<String>(&i.address, "Name"));
            names.buffered(AT_ONCE).map(|n| n.unwrap_or_default()).collect().await
        })
    }
}

/// They are found level by level; here each comes right after what it is in.
fn in_order(nodes: Vec<Node>) -> Vec<Node> {
    let mut inside: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    for (i, n) in nodes.iter().enumerate() {
        if let Some(p) = n.parent {
            inside[p].push(i);
        }
    }
    let (mut order, mut open) = (Vec::with_capacity(nodes.len()), vec![0]);
    while let Some(i) = open.pop() {
        order.push(i);
        open.extend(inside[i].iter().rev());
    }
    let mut now = vec![0; nodes.len()];
    for (new, &old) in order.iter().enumerate() {
        now[old] = new;
    }
    let mut nodes: Vec<_> = nodes.into_iter().map(Some).collect();
    let moved = order.iter().map(|&i| nodes[i].take().expect("each is there once"));
    moved.map(|n| Node { parent: n.parent.map(|p| now[p]), ..n }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, parent: Option<usize>, deep: u32) -> Node {
        Node {
            address: (String::new(), OwnedObjectPath::default()),
            role: 0,
            name: name.into(),
            state: 0,
            rect: Rect { x: 0, y: 0, w: 0, h: 0 },
            raw: Rect { x: 0, y: 0, w: 0, h: 0 },
            children: 0,
            parent,
            deep,
            in_page: false,
        }
    }

    #[test]
    fn each_comes_after_what_it_is_in() {
        let by_level = vec![node("window", None, 0), node("a", Some(0), 1), node("b", Some(0), 1), node("a1", Some(1), 2), node("b1", Some(2), 2)];
        let ordered = in_order(by_level);
        assert_eq!(ordered.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["window", "a", "a1", "b", "b1"]);
        assert_eq!(ordered.iter().map(|n| n.parent).collect::<Vec<_>>(), [None, Some(0), Some(1), Some(0), Some(3)]);
    }

    #[test]
    fn a_programs_pixels_become_the_screens() {
        let rect = |x, y, w, h| Rect { x, y, w, h };
        let screens = || Screens::one((1896, 1067), (2560, 1440));
        // Counted as KWin does: a window at 100, 50 (its title bar above that)
        let fit = Fit::new(screens(), rect(100, 50, 700, 420), rect(0, 0, 700, 420));
        assert_eq!(fit.real(rect(0, 0, 700, 420), false), screens().real(rect(100, 50, 700, 420)));
        // A page in it, counted in the screen's pixels
        assert_eq!(fit.real(rect(270, 135, 135, 27), true), screens().real(rect(300, 150, 100, 20)));
        // A program for X11 counts everything so
        let fit = Fit::new(screens(), rect(0, 0, 948, 500), rect(0, 0, 1280, 675));
        assert_eq!(fit.real(rect(640, 270, 128, 54), false), screens().real(rect(474, 200, 95, 40)));
        // One that draws its own shadow counts from the shadow's corner
        let fit = Fit::new(screens(), rect(100, 100, 600, 400), rect(0, 0, 652, 452));
        assert_eq!(fit.real(rect(26, 26, 600, 400), false), screens().real(rect(100, 100, 600, 400)));
    }
}
