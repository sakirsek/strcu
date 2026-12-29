//! The picture of the screen. KWin sends each screen as a PipeWire stream (cast.c takes it in): a new picture whenever
//! something changes, and none while nothing does. So a stream is started when somebody looks, read from as often as
//! they like, and ended once nobody has looked for a while.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::ffi::{CStr, CString, c_char, c_int};
use std::os::fd::IntoRawFd;
use std::ptr::null;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};

use super::kwin::{self, Known, Kwin, ZkdeScreencastStreamUnstableV1};
use crate::i18n::Msg;
use crate::sys::Rect;

/// More pictures a second than the live view looks at (stream.rs), so what it sees is never old.
const FPS: u32 = 30;
/// How long the first picture may take.
const FIRST: Duration = Duration::from_secs(3);
/// A stream nobody has read from for this long is ended.
const UNUSED: Duration = Duration::from_secs(10);

#[repr(C)]
struct RawCast {
    _private: [u8; 0],
}

// cast.c
unsafe extern "C" {
    fn cast_open(fd: c_int, serial: *const c_char, node: u32, fps: u32) -> *mut RawCast;
    fn cast_close(c: *mut RawCast);
    fn cast_wait(c: *mut RawCast, ms: c_int) -> c_int;
    fn cast_error(c: *mut RawCast) -> *const c_char;
    fn cast_read(
        c: *mut RawCast,
        whole_w: c_int,
        whole_h: c_int,
        x: c_int,
        y: c_int,
        w: c_int,
        h: c_int,
        pointer: bool,
        to: *mut u8,
        stride: usize,
    ) -> bool;
}

/// One screen's stream, from KWin's asking to PipeWire's end.
struct Cast {
    raw: *mut RawCast,
    stream: ZkdeScreencastStreamUnstableV1,
    kwin: Arc<Kwin>,
    used: Instant,
}

// The pointer is only used behind CASTS, and cast.c has a lock of its own
unsafe impl Send for Cast {}

impl Cast {
    fn start(kwin: &Arc<Kwin>, screen: u32) -> Result<Cast> {
        let (stream, known) = kwin.stream(screen)?;
        let (serial, node) = match known {
            Known::Serial(n) => (Some(CString::new(n.to_string()).expect("a number has no zero byte")), 0),
            Known::Node(n) => (None, n),
        };
        let pipewire = match super::eyes::open_pipewire() {
            Ok(fd) => fd.map_or(-1, |fd| fd.into_raw_fd()),
            Err(e) => {
                kwin.end_stream(&stream);
                return Err(e.context(Msg::new("err.screen_unavailable")));
            }
        };
        // SAFETY: the connection is given away, and the serial is there until the call returns
        let raw = unsafe { cast_open(pipewire, serial.as_ref().map_or(null(), |s| s.as_ptr()), node, FPS) };
        if raw.is_null() {
            kwin.end_stream(&stream);
            return Err(anyhow!("PipeWire cannot be reached").context(Msg::new("err.screen_unavailable")));
        }
        let c = Cast { raw, stream, kwin: kwin.clone(), used: Instant::now() };
        match unsafe { cast_wait(c.raw, FIRST.as_millis() as c_int) } {
            1 => Ok(c),
            0 => Err(anyhow!("no picture came").context(Msg::new("err.screen_unavailable"))),
            _ => {
                let why = unsafe { CStr::from_ptr(cast_error(c.raw)) }.to_string_lossy().into_owned();
                Err(anyhow!(why).context(Msg::new("err.screen_unavailable")))
            }
        }
    }

    /// Copies `part` (in the screen's own pixels) to `to`, whose rows are `stride` bytes long.
    fn read(&mut self, whole: Rect, part: Rect, pointer: bool, to: &mut [u8], stride: usize) -> bool {
        self.used = Instant::now();
        assert!(part.w > 0 && part.h > 0 && (part.h as usize - 1) * stride + part.w as usize * 4 <= to.len());
        assert!(part.x >= 0 && part.y >= 0 && part.x + part.w <= whole.w && part.y + part.h <= whole.h);
        let Rect { x, y, w, h } = part;
        unsafe { cast_read(self.raw, whole.w, whole.h, x, y, w, h, pointer, to.as_mut_ptr(), stride) }
    }
}

impl Drop for Cast {
    fn drop(&mut self) {
        unsafe { cast_close(self.raw) };
        self.kwin.end_stream(&self.stream);
    }
}

/// The streams running now, by the screen's number.
static CASTS: Mutex<Option<HashMap<u32, Cast>>> = Mutex::new(None);

fn casts() -> MutexGuard<'static, Option<HashMap<u32, Cast>>> {
    CASTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Ends the streams nobody reads from, until there are none.
fn sweep() {
    loop {
        thread::sleep(UNUSED / 5);
        let mut all = casts();
        let Some(running) = all.as_mut() else { return };
        running.retain(|_, c| c.used.elapsed() < UNUSED);
        if running.is_empty() {
            *all = None;
            return;
        }
    }
}

/// The rectangle covering all monitors (physical pixels; see `kwin::Screens` where they are scaled differently).
pub fn virtual_screen() -> Rect {
    kwin::get().map(|k| k.screens().whole()).unwrap_or(Rect { x: 0, y: 0, w: 0, h: 0 })
}

/// The pixels of `area`: BGRA, rows top to bottom, alpha meaningless. With `cursor` the mouse pointer is drawn in
/// where it is on the screen.
pub fn grab(area: Rect, cursor: bool) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    grab_into(area, cursor, &mut buf)?;
    Ok(buf)
}

/// `grab` into `buf`, which is resized to fit: the live view passes the same two buffers back and forth, so a
/// frame needs no new memory.
pub fn grab_into(area: Rect, cursor: bool, buf: &mut Vec<u8>) -> Result<()> {
    let kwin = kwin::get()?;
    if area.w <= 0 || area.h <= 0 {
        bail!(Msg::new("err.screen_unavailable"));
    }
    let screens = kwin.screens();
    let stride = area.w as usize * 4;
    buf.resize(stride * area.h as usize, 0);
    // Where there is no screen it stays black
    if !screens.all.iter().any(|s| s.real.intersect(&area) == Some(area)) {
        buf.fill(0);
    }
    let mut all = casts();
    if all.is_none() {
        thread::Builder::new().name("strcu-cast-end".into()).spawn(sweep)?;
    }
    let running = all.get_or_insert_default();
    // Ended by KWin (a screen gone, KWin started again): asked for anew below
    running.retain(|_, c| Arc::ptr_eq(&c.kwin, &kwin) && kwin.streams(&c.stream));
    for s in &screens.all {
        let Some(part) = s.real.intersect(&area) else { continue };
        let from = Rect { x: part.x - s.real.x, y: part.y - s.real.y, ..part };
        let at = (part.y - area.y) as usize * stride + (part.x - area.x) as usize * 4;
        // A stream that stopped on its own is started once more
        for again in [true, false] {
            let cast = match running.entry(s.name) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(e) => e.insert(Cast::start(&kwin, s.name)?),
            };
            if cast.read(s.real, from, cursor, &mut buf[at..], stride) {
                break;
            }
            // Between two formats (the resolution was just changed) there is no picture for a moment
            if unsafe { cast_wait(cast.raw, 1000) } != 1 {
                running.remove(&s.name);
            }
            if !again {
                bail!(Msg::new("err.screen_unavailable"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::input;

    /// On a KDE desktop: `cargo test -- --ignored on_a_real_screen`.
    #[test]
    #[ignore = "moves the mouse of the computer it runs on"]
    fn on_a_real_screen() {
        let all = virtual_screen();
        assert!(all.w > 0 && all.h > 0, "{all:?}");
        // The pointer is on the picture only when asked for, and where it was moved to
        let (x, y) = all.center();
        input::move_to(x, y).unwrap();
        thread::sleep(Duration::from_millis(200));
        let around = Rect { x: x - 100, y: y - 100, w: 200, h: 200 };
        let changed = (0..20).find_map(|_| {
            let (with, without) = (grab(around, true).unwrap(), grab(around, false).unwrap());
            let at = |i: usize| ((i / 4 % 200) as i32 - 100, (i / 4 / 200) as i32 - 100);
            let there: Vec<_> = (0..with.len()).step_by(4).filter(|&i| with[i..i + 3] != without[i..i + 3]).map(at).collect();
            thread::sleep(Duration::from_millis(50));
            // Something may have moved below it between the two
            (!there.is_empty() && there.iter().all(|(x, y)| x.abs() < 70 && y.abs() < 70)).then_some(there)
        });
        let changed = changed.expect("the pointer is drawn");
        assert!(changed.iter().any(|&(x, y)| x.abs() < 8 && y.abs() < 8), "its tip is where it points: {changed:?}");
        // The same part of a whole picture, and one that reaches past the screen's edge
        let edge = Rect { x: -10, y: -10, w: 30, h: 20 };
        assert!(grab(edge, false).unwrap()[..30 * 4 * 10].iter().all(|&b| b == 0), "black where there is no screen");
        // Input is noticed, also a move that goes nowhere, and so is that there is none
        thread::sleep(Duration::from_millis(700));
        let quiet = input::idle_ms();
        super::super::kwin::get().unwrap().fake.pointer_motion(0.0, 0.0);
        super::super::kwin::get().unwrap().settle().unwrap();
        thread::sleep(Duration::from_millis(30));
        let moved = input::idle_ms();
        assert!(quiet >= 500 && moved < 200, "{quiet} ms, then {moved} ms");
        // How fast it is
        let (mut buf, t) = (Vec::new(), Instant::now());
        for _ in 0..20 {
            grab_into(all, true, &mut buf).unwrap();
        }
        println!("{} ms for a whole picture, {quiet} ms idle, then {moved}", t.elapsed().as_millis() as f64 / 20.0);
    }
}
