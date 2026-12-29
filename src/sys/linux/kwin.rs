//! KWin, the part of KDE that draws the screens, keeps the windows and hands out the mouse and the keyboard. StrCu
//! has one connection to it: a thread of its own takes in what KWin tells (`Seen`), and any thread may ask for
//! something.
//!
//! KWin counts in logical pixels, which are larger than the real ones where the display is scaled (135% here, 100%
//! there); StrCu counts in real ones, as on Windows. `Screens` turns one into the other.

use std::collections::HashMap;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_callback, wl_keyboard, wl_output, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::ExtIdleNotifierV1,
};
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};

use crate::i18n::Msg;
use crate::sys::Rect;

/// KWin's own interfaces, made from kde.xml.
#[allow(clippy::all, dead_code, missing_docs, non_camel_case_types, non_upper_case_globals, unused_imports)]
mod kde {
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("src/sys/linux/kde.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("src/sys/linux/kde.xml");
}
pub use kde::org_kde_kwin_fake_input::OrgKdeKwinFakeInput;
pub use kde::zkde_screencast_stream_unstable_v1::ZkdeScreencastStreamUnstableV1;
use kde::{
    org_kde_plasma_stacking_order::{self, OrgKdePlasmaStackingOrder},
    org_kde_plasma_window::{self, OrgKdePlasmaWindow},
    org_kde_plasma_window_management::{self, OrgKdePlasmaWindowManagement},
    zkde_screencast_stream_unstable_v1,
    zkde_screencast_unstable_v1::ZkdeScreencastUnstableV1,
};

/// How long KWin may take to answer before StrCu gives up on it.
const ANSWER: Duration = Duration::from_secs(3);
/// KWin says that nobody touches anything after this long without input.
const STILL_MS: u32 = 100;
/// Where the stream leaves the mouse pointer: beside the picture (see cast.c).
const POINTER_BESIDE: u32 = 4;

// The states of a window, as bits (org_kde_plasma_window_management.state)
pub const ACTIVE: u32 = 1;
pub const MINIMIZED: u32 = 1 << 1;
pub const MAXIMIZED: u32 = 1 << 2;
pub const FULLSCREEN: u32 = 1 << 3;
const SKIP_TASKBAR: u32 = 1 << 12;

/// What KWin has told so far.
#[derive(Default)]
struct Seen {
    outputs: HashMap<u32, Output>,
    windows: HashMap<isize, Window>,
    /// The windows' own names (UUIDs) and the numbers they go by in StrCu
    numbers: HashMap<String, isize>,
    /// Back to front
    order: Vec<String>,
    streams: HashMap<u32, Stream>,
    /// The last question (`Kwin::settle`) KWin has answered
    answered: u32,
    /// When somebody last touched the mouse or the keyboard; None while they do
    touched: Option<Instant>,
    /// The keyboard layout, as xkb's text
    layout: Option<Arc<[u8]>>,
}

struct Output {
    proxy: wl_output::WlOutput,
    place: Option<ZxdgOutputV1>,
    pixels: (i32, i32),
    /// Turned on its side
    turned: bool,
    at: (i32, i32),
    size: (i32, i32),
}

#[derive(Clone)]
pub struct Window {
    proxy: OrgKdePlasmaWindow,
    pub title: String,
    pub app_id: String,
    pub pid: u32,
    pub state: u32,
    /// With its frame, in KWin's logical pixels
    frame: Rect,
    /// The same without the frame, which is what the program itself draws
    inside: Rect,
    /// KWin has said everything there is to say about it
    ready: bool,
}

impl Window {
    /// The part the program draws, in KWin's pixels.
    pub fn client(&self) -> Rect {
        if self.inside.w > 0 { self.inside } else { self.frame }
    }

    /// Whether a taskbar shows it.
    pub fn listed(&self) -> bool {
        self.state & SKIP_TASKBAR == 0
    }
}

/// How PipeWire knows a stream: by a number of its own, or by its node's where KWin does not tell that (before 6.7).
#[derive(Clone, Copy, Debug)]
pub enum Known {
    Serial(u64),
    Node(u32),
}

/// What became of a stream that was asked for.
#[derive(Clone)]
enum Stream {
    Asked,
    Is(Known),
    Over(String),
}

struct Shared {
    seen: Mutex<Seen>,
    told: Condvar,
    over: AtomicBool,
}

impl Shared {
    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn change(&self, f: impl FnOnce(&mut Seen)) {
        f(&mut self.seen());
        self.told.notify_all();
    }
}

pub struct Kwin {
    conn: Connection,
    qh: QueueHandle<Ear>,
    pub fake: OrgKdeKwinFakeInput,
    cast: ZkdeScreencastUnstableV1,
    shared: Arc<Shared>,
    asked: AtomicU32,
}

static NOW: Mutex<Option<Arc<Kwin>>> = Mutex::new(None);

/// The connection, made again if it was lost (KWin started again, somebody else signed in).
pub fn get() -> Result<Arc<Kwin>> {
    let mut now = NOW.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = now.as_ref().filter(|k| !k.is_over()) {
        return Ok(k.clone());
    }
    let k = Arc::new(Kwin::connect().map_err(|e| e.context(Msg::new("err.screen_unavailable")))?);
    *now = Some(k.clone());
    Ok(k)
}

impl Kwin {
    fn connect() -> Result<Kwin> {
        let conn = super::eyes::open_wayland()?;
        let (globals, mut queue) = registry_queue_init::<Ear>(&conn)?;
        let qh = queue.handle();
        let shared = Arc::new(Shared { seen: Mutex::default(), told: Condvar::new(), over: AtomicBool::new(false) });
        let mut ear = Ear { shared: shared.clone(), places: globals.bind(&qh, 1..=3, ())? };
        for g in globals.contents().clone_list().iter().filter(|g| g.interface == wl_output::WlOutput::interface().name) {
            ear.output(globals.registry(), g.name, g.version, &qh);
        }
        let windows: OrgKdePlasmaWindowManagement = globals.bind(&qh, 17..=18, ()).context("KWin's windows")?;
        // Their order is told when it changes; the one there is now has to be asked for
        windows.get_stacking_order(&qh, Mutex::default());
        let cast = globals.bind(&qh, 5..=6, ()).context("KWin's screencast")?;
        let fake: OrgKdeKwinFakeInput = globals.bind(&qh, 6..=6, ()).context("KWin's mouse and keyboard")?;
        fake.authenticate(crate::brand::NAME.into(), "the panel is used as the mouse and keyboard".into());
        let (seat, idle): (wl_seat::WlSeat, ExtIdleNotifierV1) = (globals.bind(&qh, 1..=1, ())?, globals.bind(&qh, 2..=2, ())?);
        // The one that is about input alone: the other stands still while the display is kept on (power.rs)
        idle.get_input_idle_notification(STILL_MS, &seat, &qh, ());
        // Once for the screens and the names of the windows, once for the windows themselves and their order
        queue.roundtrip(&mut ear)?;
        queue.roundtrip(&mut ear)?;
        thread::Builder::new().name("kwin".into()).spawn(move || listen(queue, ear))?;
        Ok(Kwin { conn, qh, fake, cast, shared, asked: AtomicU32::new(0) })
    }

    fn is_over(&self) -> bool {
        self.shared.over.load(SeqCst)
    }

    /// Sends what was asked for and waits until KWin has done it, and until what it told of it is known here.
    pub fn settle(&self) -> Result<()> {
        let n = self.asked.fetch_add(1, SeqCst) + 1;
        self.conn.display().sync(&self.qh, n);
        self.conn.flush()?;
        match self.wait(ANSWER, |s| (s.answered >= n).then_some(())) {
            Some(()) => Ok(()),
            None => bail!(Msg::new("err.screen_unavailable")),
        }
    }

    /// Waits until `f` finds what it looks for; None if it does not in time, or the connection is lost.
    fn wait<T>(&self, long: Duration, mut f: impl FnMut(&Seen) -> Option<T>) -> Option<T> {
        let until = Instant::now() + long;
        let mut seen = self.shared.seen();
        loop {
            if let Some(t) = f(&seen) {
                return Some(t);
            }
            let left = until.checked_duration_since(Instant::now()).filter(|_| !self.is_over())?;
            seen = self.shared.told.wait_timeout(seen, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    pub fn screens(&self) -> Screens {
        let seen = self.shared.seen();
        let mut all: Vec<_> = seen.outputs.iter().filter(|(_, o)| o.pixels.0 > 0 && o.size.0 > 0 && o.size.1 > 0).collect();
        all.sort_by_key(|(name, o)| (o.at, **name));
        Screens::new(all.into_iter().map(|(&name, o)| {
            let (w, h) = if o.turned { (o.pixels.1, o.pixels.0) } else { o.pixels };
            (name, Rect { x: o.at.0, y: o.at.1, w: o.size.0, h: o.size.1 }, (w, h))
        }))
    }

    /// Asks for the picture of a screen: the stream, and how PipeWire knows it.
    pub fn stream(&self, screen: u32) -> Result<(ZkdeScreencastStreamUnstableV1, Known)> {
        let output = self.shared.seen().outputs.get(&screen).map(|o| o.proxy.clone());
        let output = output.ok_or_else(|| Msg::new("err.screen_unavailable"))?;
        let stream = self.cast.stream_output(&output, POINTER_BESIDE, &self.qh, ());
        let id = stream.id().protocol_id();
        // The answer may be here already
        self.shared.seen().streams.entry(id).or_insert(Stream::Asked);
        self.conn.flush()?;
        let answer = self.wait(ANSWER, |s| s.streams.get(&id).filter(|s| !matches!(s, Stream::Asked)).cloned());
        match answer {
            Some(Stream::Is(known)) => Ok((stream, known)),
            other => {
                self.end_stream(&stream);
                let why = if let Some(Stream::Over(why)) = other { why } else { "no answer from KWin".into() };
                Err(anyhow::anyhow!(why).context(Msg::new("err.screen_unavailable")))
            }
        }
    }

    /// Whether KWin still sends this stream (it ends when its screen goes).
    pub fn streams(&self, stream: &ZkdeScreencastStreamUnstableV1) -> bool {
        !self.is_over() && matches!(self.shared.seen().streams.get(&stream.id().protocol_id()), Some(Stream::Is(_)))
    }

    pub fn end_stream(&self, stream: &ZkdeScreencastStreamUnstableV1) {
        self.shared.seen().streams.remove(&stream.id().protocol_id());
        stream.close();
        let _ = self.conn.flush();
    }

    /// The windows, front to back, with their numbers and their places in real pixels.
    pub fn windows(&self) -> Vec<(isize, Window, Rect)> {
        let screens = self.screens();
        let seen = self.shared.seen();
        let place = |uuid: &String| seen.order.iter().rposition(|o| o == uuid);
        let mut all: Vec<_> = seen
            .numbers
            .iter()
            .filter_map(|(uuid, &n)| Some((place(uuid), n, seen.windows.get(&n)?)))
            .filter(|(_, _, w)| w.ready)
            .collect();
        all.sort_by_key(|&(place, n, _)| std::cmp::Reverse((place, n)));
        all.into_iter().map(|(_, n, w)| (n, w.clone(), screens.real(w.frame))).collect()
    }

    fn window(&self, n: isize) -> Result<OrgKdePlasmaWindow> {
        let found = self.shared.seen().windows.get(&n).map(|w| w.proxy.clone());
        found.ok_or_else(|| Msg::new("err.window_gone").into())
    }

    /// Turns states of a window on or off.
    pub fn set(&self, n: isize, which: u32, on: bool) -> Result<()> {
        self.window(n)?.set_state(which, if on { which } else { 0 });
        self.settle()
    }

    pub fn close(&self, n: isize) -> Result<()> {
        self.window(n)?.close();
        self.settle()
    }

    /// Waits until the window is in this state.
    pub fn becomes(&self, n: isize, state: u32, long: Duration) -> bool {
        self.wait(long, |s| s.windows.get(&n).filter(|w| w.state & state == state).map(|_| ())).is_some()
    }

    /// The keyboard layout in use; None if the computer has no keyboard.
    pub fn layout(&self) -> Option<Arc<[u8]>> {
        self.shared.seen().layout.clone()
    }

    /// When somebody, or a program, last touched the mouse or the keyboard.
    pub fn touched(&self) -> Instant {
        self.shared.seen().touched.unwrap_or_else(Instant::now)
    }
}

fn listen(mut queue: EventQueue<Ear>, mut ear: Ear) {
    while queue.blocking_dispatch(&mut ear).is_ok() {}
    // KWin is gone, or somebody signed out: the next `get` connects anew
    ear.shared.over.store(true, SeqCst);
    ear.shared.told.notify_all();
}

/// The screens and how they lie, in KWin's logical pixels and in real ones.
///
/// Screens may be scaled differently, and then real pixels alone do not say how they lie beside each other. So all of
/// them are laid out at the largest scale there is: on a computer with one screen, or with all at the same scale,
/// those are the real pixels, and a screen with a smaller scale is shown larger than it is.
pub struct Screens {
    pub all: Vec<Screen>,
    scale: f64,
}

pub struct Screen {
    /// The number KWin knows it by
    pub name: u32,
    logical: Rect,
    pub real: Rect,
}

impl Screens {
    fn new(all: impl IntoIterator<Item = (u32, Rect, (i32, i32))>) -> Screens {
        let all: Vec<_> = all.into_iter().collect();
        let own = |l: &Rect, px: (i32, i32)| px.0 as f64 / l.w as f64;
        let scale = all.iter().map(|(_, l, px)| own(l, *px)).fold(1.0, f64::max);
        let far = |v: i32| (v as f64 * scale).round() as i32;
        let all = all
            .into_iter()
            .map(|(name, l, px)| {
                // KWin rounds the logical size: 2560 pixels at 135% are 1896, not 1896.3
                let same = (own(&l, px) - scale).abs() < 0.005 * scale;
                let (w, h) = if same { px } else { (far(l.w), far(l.h)) };
                Screen { name, logical: l, real: Rect { x: far(l.x), y: far(l.y), w, h } }
            })
            .collect();
        Screens { all, scale }
    }

    /// One screen of this size, for the tests.
    #[cfg(test)]
    pub fn one(logical: (i32, i32), px: (i32, i32)) -> Screens {
        Screens::new([(1, Rect { x: 0, y: 0, w: logical.0, h: logical.1 }, px)])
    }

    /// Where each of them is, in KWin's pixels.
    pub fn each(&self) -> Vec<Rect> {
        self.all.iter().map(|s| s.logical).collect()
    }

    /// The rectangle around all of them.
    pub fn whole(&self) -> Rect {
        let r = |f: fn(&Rect) -> i32| self.all.iter().map(move |s| f(&s.real));
        match (r(|r| r.x).min(), r(|r| r.y).min(), r(|r| r.x + r.w).max(), r(|r| r.y + r.h).max()) {
            (Some(l), Some(t), Some(r), Some(b)) => Rect::from_ltrb(l, t, r, b),
            _ => Rect { x: 0, y: 0, w: 0, h: 0 },
        }
    }

    /// The middle of a real pixel, as KWin counts.
    pub fn logical(&self, x: i32, y: i32) -> (f64, f64) {
        let Some(s) = self.all.iter().find(|s| s.real.contains(x, y)) else {
            return ((x as f64 + 0.5) / self.scale, (y as f64 + 0.5) / self.scale);
        };
        let (l, r) = (&s.logical, &s.real);
        let along = |v: i32, from: i32, long: i32, to: i32, l: i32| to as f64 + ((v - from) as f64 + 0.5) * l as f64 / long as f64;
        (along(x, r.x, r.w, l.x, l.w), along(y, r.y, r.h, l.y, l.h))
    }

    /// The real pixels of a rectangle KWin gave.
    pub fn real(&self, r: Rect) -> Rect {
        let (cx, cy) = r.center();
        let Some(s) = self.all.iter().find(|s| s.logical.contains(cx, cy)) else {
            let far = |v: i32| (v as f64 * self.scale).round() as i32;
            return Rect::from_ltrb(far(r.x), far(r.y), far(r.x + r.w), far(r.y + r.h));
        };
        let x = |v: i32| s.real.x + ((v - s.logical.x) as f64 * s.real.w as f64 / s.logical.w as f64).round() as i32;
        let y = |v: i32| s.real.y + ((v - s.logical.y) as f64 * s.real.h as f64 / s.logical.h as f64).round() as i32;
        Rect::from_ltrb(x(r.x), y(r.y), x(r.x + r.w), y(r.y + r.h))
    }
}

/// Takes in what KWin tells.
struct Ear {
    shared: Arc<Shared>,
    places: ZxdgOutputManagerV1,
}

impl Ear {
    /// A screen there is, or one just plugged in.
    fn output(&self, registry: &wl_registry::WlRegistry, name: u32, version: u32, qh: &QueueHandle<Ear>) {
        let proxy: wl_output::WlOutput = registry.bind(name, version.min(4), qh, name);
        let place = Some(self.places.get_xdg_output(&proxy, qh, name));
        let o = Output { proxy, place, pixels: (0, 0), turned: false, at: (0, 0), size: (0, 0) };
        self.shared.change(|s| {
            s.outputs.insert(name, o);
        });
    }

    fn change_output(&self, name: u32, f: impl FnOnce(&mut Output)) {
        self.shared.change(|s| {
            if let Some(o) = s.outputs.get_mut(&name) {
                f(o);
            }
        });
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Ear {
    fn event(
        ear: &mut Ear,
        registry: &wl_registry::WlRegistry,
        e: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        qh: &QueueHandle<Ear>,
    ) {
        match e {
            wl_registry::Event::Global { name, interface, version } if interface == wl_output::WlOutput::interface().name => {
                ear.output(registry, name, version, qh);
            }
            wl_registry::Event::GlobalRemove { name } => ear.shared.change(|s| {
                if let Some(o) = s.outputs.remove(&name) {
                    if let Some(p) = o.place {
                        p.destroy();
                    }
                    if o.proxy.version() >= 3 {
                        o.proxy.release();
                    }
                }
            }),
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for Ear {
    fn event(ear: &mut Ear, _: &wl_output::WlOutput, e: wl_output::Event, name: &u32, _: &Connection, _: &QueueHandle<Ear>) {
        use wl_output::Transform as T;
        match e {
            wl_output::Event::Mode { flags: WEnum::Value(f), width, height, .. } if f.contains(wl_output::Mode::Current) => {
                ear.change_output(*name, |o| o.pixels = (width, height));
            }
            wl_output::Event::Geometry { transform: WEnum::Value(t), .. } => {
                ear.change_output(*name, |o| o.turned = matches!(t, T::_90 | T::_270 | T::Flipped90 | T::Flipped270));
            }
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, u32> for Ear {
    fn event(ear: &mut Ear, _: &ZxdgOutputV1, e: zxdg_output_v1::Event, name: &u32, _: &Connection, _: &QueueHandle<Ear>) {
        match e {
            zxdg_output_v1::Event::LogicalPosition { x, y } => ear.change_output(*name, |o| o.at = (x, y)),
            zxdg_output_v1::Event::LogicalSize { width, height } => ear.change_output(*name, |o| o.size = (width, height)),
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, u32> for Ear {
    fn event(ear: &mut Ear, _: &wl_callback::WlCallback, _: wl_callback::Event, n: &u32, _: &Connection, _: &QueueHandle<Ear>) {
        ear.shared.change(|s| s.answered = s.answered.max(*n));
    }
}

impl Dispatch<ZkdeScreencastStreamUnstableV1, ()> for Ear {
    fn event(
        ear: &mut Ear,
        stream: &ZkdeScreencastStreamUnstableV1,
        e: zkde_screencast_stream_unstable_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Ear>,
    ) {
        use zkde_screencast_stream_unstable_v1::Event;
        let now = match e {
            Event::Serial { object_serial_hi: hi, object_serial_low: low } => {
                Stream::Is(Known::Serial((hi as u64) << 32 | low as u64))
            }
            Event::Created { node } if stream.version() < 6 => Stream::Is(Known::Node(node)),
            Event::Failed { error } => Stream::Over(error),
            Event::Closed => Stream::Over("KWin ended the stream".into()),
            Event::Created { .. } => return,
        };
        ear.shared.change(|s| {
            s.streams.insert(stream.id().protocol_id(), now);
        });
    }
}

impl Dispatch<OrgKdePlasmaWindowManagement, ()> for Ear {
    fn event(
        ear: &mut Ear,
        windows: &OrgKdePlasmaWindowManagement,
        e: org_kde_plasma_window_management::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Ear>,
    ) {
        use org_kde_plasma_window_management::Event;
        match e {
            Event::WindowWithUuid { uuid, .. } => ear.shared.change(|s| {
                let next = s.numbers.values().max().unwrap_or(&0) + 1;
                let n = *s.numbers.entry(uuid.clone()).or_insert(next);
                let w = Window {
                    proxy: windows.get_window_by_uuid(uuid, qh, n),
                    title: String::new(),
                    app_id: String::new(),
                    pid: 0,
                    state: 0,
                    frame: Rect { x: 0, y: 0, w: 0, h: 0 },
                    inside: Rect { x: 0, y: 0, w: 0, h: 0 },
                    ready: false,
                };
                s.windows.insert(n, w);
            }),
            Event::StackingOrderChanged2 => {
                windows.get_stacking_order(qh, Mutex::default());
            }
            _ => {}
        }
    }
}

impl Dispatch<OrgKdePlasmaWindow, isize> for Ear {
    fn event(
        ear: &mut Ear,
        proxy: &OrgKdePlasmaWindow,
        e: org_kde_plasma_window::Event,
        n: &isize,
        _: &Connection,
        _: &QueueHandle<Ear>,
    ) {
        use org_kde_plasma_window::Event;
        ear.shared.change(|s| {
            let Some(w) = s.windows.get_mut(n).filter(|w| w.proxy == *proxy) else { return };
            match e {
                Event::TitleChanged { title } => w.title = title,
                Event::AppIdChanged { app_id } => w.app_id = app_id,
                Event::PidChanged { pid } => w.pid = pid,
                Event::StateChanged { flags } => w.state = flags,
                Event::Geometry { x, y, width, height } => w.frame = Rect { x, y, w: width as i32, h: height as i32 },
                Event::ClientGeometry { x, y, width, height } => w.inside = Rect { x, y, w: width as i32, h: height as i32 },
                Event::InitialState => w.ready = true,
                Event::Unmapped => {
                    s.windows.remove(n);
                    proxy.destroy();
                }
                _ => {}
            }
        });
    }
}

/// The names come one by one, and count once all of them are here.
impl Dispatch<OrgKdePlasmaStackingOrder, Mutex<Vec<String>>> for Ear {
    fn event(
        ear: &mut Ear,
        _: &OrgKdePlasmaStackingOrder,
        e: org_kde_plasma_stacking_order::Event,
        names: &Mutex<Vec<String>>,
        _: &Connection,
        _: &QueueHandle<Ear>,
    ) {
        let mut names = names.lock().unwrap();
        match e {
            org_kde_plasma_stacking_order::Event::Window { uuid } => names.push(uuid),
            org_kde_plasma_stacking_order::Event::Done => ear.shared.change(|s| s.order = std::mem::take(&mut names)),
        }
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for Ear {
    fn event(
        ear: &mut Ear,
        _: &ExtIdleNotificationV1,
        e: ext_idle_notification_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Ear>,
    ) {
        ear.shared.change(|s| match e {
            ext_idle_notification_v1::Event::Idled => {
                s.touched = Instant::now().checked_sub(Duration::from_millis(STILL_MS as u64));
            }
            ext_idle_notification_v1::Event::Resumed => s.touched = None,
            _ => {}
        });
    }
}

delegate_noop!(Ear: ignore OrgKdeKwinFakeInput);
delegate_noop!(Ear: ignore ZkdeScreencastUnstableV1);
delegate_noop!(Ear: ignore ZxdgOutputManagerV1);
delegate_noop!(Ear: ignore ExtIdleNotifierV1);

impl Dispatch<wl_seat::WlSeat, ()> for Ear {
    fn event(_: &mut Ear, seat: &wl_seat::WlSeat, e: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Ear>) {
        // Only for its layout: the keys pressed go to the window in front, not here
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(c) } = e
            && c.contains(wl_seat::Capability::Keyboard)
        {
            seat.get_keyboard(qh, ());
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Ear {
    fn event(ear: &mut Ear, _: &wl_keyboard::WlKeyboard, e: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Ear>) {
        if let wl_keyboard::Event::Keymap { fd, size, .. } = e {
            let mut text = vec![0; size as usize];
            if File::from(fd).read_exact_at(&mut text, 0).is_ok() {
                ear.shared.change(|s| s.layout = Some(text.into()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn one_scaled_screen_is_its_real_pixels() {
        let s = Screens::new([(7, rect(0, 0, 1896, 1067), (2560, 1440))]);
        assert_eq!(s.whole(), rect(0, 0, 2560, 1440));
        // Every pixel's middle comes back to the same pixel
        for x in [0, 1, 999, 1280, 2558, 2559] {
            let (lx, _) = s.logical(x, 700);
            assert_eq!((lx * 2560.0 / 1896.0) as i32, x);
        }
        let (lx, ly) = s.logical(2559, 1439);
        assert!(lx < 1896.0 && ly < 1067.0, "{lx} {ly}");
        assert_eq!(s.real(rect(0, 0, 1896, 1067)), rect(0, 0, 2560, 1440));
    }

    #[test]
    fn screens_of_different_scales_lie_side_by_side() {
        // A laptop at 200%, and to its right a monitor at 100%, a little lower
        let s = Screens::new([(1, rect(0, 0, 1280, 720), (2560, 1440)), (2, rect(1280, 100, 1920, 1080), (1920, 1080))]);
        assert_eq!((s.all[0].real, s.all[1].real), (rect(0, 0, 2560, 1440), rect(2560, 200, 3840, 2160)));
        assert_eq!(s.whole(), rect(0, 0, 6400, 2360));
        assert_eq!(s.logical(2560, 200), (1280.25, 100.25));
        assert_eq!(s.real(rect(1380, 200, 100, 50)), rect(2760, 400, 200, 100));
        // Between the screens, where there is nothing
        assert_eq!(s.logical(3000, 100), (1500.25, 50.25));
    }

    #[test]
    fn no_screen_is_an_empty_one() {
        let s = Screens::new([]);
        assert_eq!((s.whole(), s.all.len()), (rect(0, 0, 0, 0), 0));
    }
}
