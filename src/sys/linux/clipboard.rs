//! The clipboard, through the interface Wayland has for programs without a window of their own.
//!
//! What is copied stays with the program that copied it, which hands it out each time somebody pastes. So there is one
//! connection for as long as StrCu runs, and a thread on it that answers.

use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_callback, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop, event_created_child};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};

use crate::i18n::Msg;

/// How long KWin, or the program that has the text, may take.
const ANSWER: Duration = Duration::from_secs(3);
/// More text than this is not taken over.
const MAX: u64 = 16 << 20;

/// The names text goes by, the best first.
const TEXT: &[&str] = &["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "TEXT", "STRING"];
const PICTURE: &[&str] = &["image/png"];

/// The kinds a clipboard's content can be had as.
type Kinds = Mutex<Vec<String>>;

struct Shared {
    /// What is on the clipboard now
    now: Mutex<Option<ExtDataControlOfferV1>>,
    answered: Mutex<u32>,
    told: Condvar,
    over: AtomicBool,
}

struct Clip {
    conn: Connection,
    qh: QueueHandle<Ear>,
    manager: ExtDataControlManagerV1,
    device: ExtDataControlDeviceV1,
    shared: Arc<Shared>,
    asked: AtomicU32,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The connection, made again if it was lost.
fn clip() -> Result<Arc<Clip>> {
    static NOW: Mutex<Option<Arc<Clip>>> = Mutex::new(None);
    let mut now = lock(&NOW);
    if let Some(c) = now.as_ref().filter(|c| !c.shared.over.load(SeqCst)) {
        return Ok(c.clone());
    }
    let c = Arc::new(Clip::connect()?);
    *now = Some(c.clone());
    Ok(c)
}

impl Clip {
    fn connect() -> Result<Clip> {
        let conn = Connection::connect_to_env()?;
        let (globals, mut queue) = registry_queue_init::<Ear>(&conn)?;
        let qh = queue.handle();
        let manager: ExtDataControlManagerV1 = globals.bind(&qh, 1..=1, ()).context("the clipboard of KWin")?;
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ())?;
        let device = manager.get_data_device(&seat, &qh, ());
        let shared = Arc::new(Shared {
            now: Mutex::new(None),
            answered: Mutex::new(0),
            told: Condvar::new(),
            over: AtomicBool::new(false),
        });
        let mut ear = Ear(shared.clone());
        queue.roundtrip(&mut ear)?;
        thread::Builder::new().name("clipboard".into()).spawn(move || {
            while queue.blocking_dispatch(&mut ear).is_ok() {}
            ear.0.over.store(true, SeqCst);
            ear.0.told.notify_all();
        })?;
        Ok(Clip { conn, qh, manager, device, shared, asked: AtomicU32::new(0) })
    }

    /// Waits until KWin has done what was asked, and what it told before is known here.
    fn settle(&self) -> Result<()> {
        let n = self.asked.fetch_add(1, SeqCst) + 1;
        self.conn.display().sync(&self.qh, n);
        self.conn.flush()?;
        let (until, mut answered) = (Instant::now() + ANSWER, lock(&self.shared.answered));
        while *answered < n {
            let left = until.checked_duration_since(Instant::now()).filter(|_| !self.shared.over.load(SeqCst));
            let Some(left) = left else { bail!("KWin does not answer for the clipboard") };
            answered = self.shared.told.wait_timeout(answered, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        Ok(())
    }

    /// What is on the clipboard as one of these kinds; None if it cannot be had as any.
    fn read(&self, kinds: &[&str]) -> Result<Option<Vec<u8>>> {
        self.settle()?;
        let (reader, writer) = std::io::pipe()?;
        {
            let now = lock(&self.shared.now);
            let Some(offer) = now.as_ref() else { return Ok(None) };
            let has = lock(offer.data::<Kinds>().expect("every offer has its kinds"));
            let Some(kind) = kinds.iter().find(|k| has.iter().any(|h| h == *k)) else { return Ok(None) };
            offer.receive(kind.to_string(), writer.as_fd());
            self.conn.flush()?;
        }
        // Ours has to be closed as well for the end to be seen
        drop(writer);
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut out = Vec::new();
            let read = reader.take(MAX).read_to_end(&mut out);
            let _ = tx.send(read.map(|_| out));
        });
        let read = rx.recv_timeout(ANSWER).map_err(|_| Msg::new("err.clip_busy"))?;
        Ok(Some(read?))
    }

    fn put(&self, kinds: &'static [&'static str], bytes: &[u8]) -> Result<()> {
        let source = self.manager.create_data_source(&self.qh, Arc::from(bytes));
        for kind in kinds {
            source.offer(kind.to_string());
        }
        self.device.set_selection(Some(&source));
        self.settle()
    }
}

/// The text on the clipboard; None when it holds no text (a picture, files, nothing).
pub fn get() -> Result<Option<String>> {
    Ok(clip()?.read(TEXT)?.map(|b| String::from_utf8_lossy(&b).into_owned()))
}

/// Puts `text` on the clipboard in place of what was there.
pub fn set(text: &str) -> Result<()> {
    clip()?.put(TEXT, text.as_bytes())
}

/// Puts a picture (a PNG) on the clipboard in place of what was there.
pub fn set_image(png: &[u8]) -> Result<()> {
    clip()?.put(PICTURE, png)
}

struct Ear(Arc<Shared>);

impl Dispatch<ExtDataControlDeviceV1, ()> for Ear {
    fn event(
        ear: &mut Ear,
        _: &ExtDataControlDeviceV1,
        e: ext_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Ear>,
    ) {
        use ext_data_control_device_v1::Event;
        match e {
            Event::Selection { id } => {
                if let Some(old) = std::mem::replace(&mut *lock(&ear.0.now), id) {
                    old.destroy();
                }
            }
            // The other clipboard, of what is merely marked: not the one anybody means
            Event::PrimarySelection { id: Some(marked) } => marked.destroy(),
            Event::Finished => ear.0.over.store(true, SeqCst),
            _ => {}
        }
    }

    event_created_child!(Ear, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, Kinds::default()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, Kinds> for Ear {
    fn event(
        _: &mut Ear,
        _: &ExtDataControlOfferV1,
        e: ext_data_control_offer_v1::Event,
        kinds: &Kinds,
        _: &Connection,
        _: &QueueHandle<Ear>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = e {
            lock(kinds).push(mime_type);
        }
    }
}

/// What StrCu put there, handed out when somebody pastes.
impl Dispatch<ExtDataControlSourceV1, Arc<[u8]>> for Ear {
    fn event(
        _: &mut Ear,
        source: &ExtDataControlSourceV1,
        e: ext_data_control_source_v1::Event,
        bytes: &Arc<[u8]>,
        _: &Connection,
        _: &QueueHandle<Ear>,
    ) {
        match e {
            ext_data_control_source_v1::Event::Send { fd, .. } => {
                let bytes = bytes.clone();
                // A program that takes its time does not hold up the others
                thread::spawn(move || std::fs::File::from(fd).write_all(&bytes));
            }
            // Something else was copied
            ext_data_control_source_v1::Event::Cancelled => source.destroy(),
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, u32> for Ear {
    fn event(ear: &mut Ear, _: &wl_callback::WlCallback, _: wl_callback::Event, n: &u32, _: &Connection, _: &QueueHandle<Ear>) {
        let mut answered = lock(&ear.0.answered);
        *answered = (*answered).max(*n);
        ear.0.told.notify_all();
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Ear {
    fn event(
        _: &mut Ear,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Ear>,
    ) {
    }
}

delegate_noop!(Ear: ignore wl_seat::WlSeat);
delegate_noop!(Ear: ignore ExtDataControlManagerV1);
