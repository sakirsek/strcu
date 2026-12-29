//! `strcu eyes`: the panel's helper in the session at the screen, run as whoever that session belongs to, the sign-in
//! screen's own account among them. The panel runs under an account that has no way into anybody's session; the helper
//! opens the connections to the screen and hands them over, and reads what programs say of their windows.
//!
//! Where StrCu runs as the person at the screen there is no helper, and the same functions do it right here.

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::a11y::{Asked, Bus, Node};
use super::panel::{self, Panel};
use super::root::{self, Part};
use super::{apps, fds, power, switch};
use crate::frame;
use crate::i18n::Written;

/// The things in a window are at most some thousand.
const MAX: u32 = 16 << 20;
/// Longer than looking at a window may take (a11y.rs).
const ANSWER: Duration = Duration::from_secs(8);
/// How often the helper is looked after when nothing else is asked of it.
const AGAIN: Duration = Duration::from_secs(10);

#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
enum Ask {
    Wayland,
    PipeWire,
    Panel,
    /// The computer is not to go to sleep by itself while this helper runs
    Awake,
    /// What an app is called, in the session's language
    AppName(String),
    Look(Asked),
    /// Nobody looks at windows any more
    Rest,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
enum Said {
    Done,
    /// The connection follows
    Open,
    Panel(Panel),
    Name(Option<String>),
    Things(Option<Vec<Node>>),
    Failed(Written),
}

// ---------- in the session ----------

/// Where a session's programs find the screen.
fn socket(name: &str) -> Result<UnixStream> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).context("the session has no folder")?;
    UnixStream::connect(runtime.join(name)).with_context(|| format!("{name} of the session"))
}

fn wayland() -> Result<UnixStream> {
    let name = std::env::var("WAYLAND_DISPLAY").context("the session has no screen yet")?;
    socket(&name)
}

fn answer(ask: Ask, bus: &mut Option<Bus>) -> Result<(Said, Option<UnixStream>)> {
    Ok(match ask {
        Ask::Wayland => (Said::Open, Some(wayland()?)),
        Ask::PipeWire => (Said::Open, Some(socket("pipewire-0")?)),
        Ask::Panel => (Said::Panel(panel::ask()?), None),
        Ask::Awake => {
            power::keep_awake(true, false);
            (Said::Done, None)
        }
        Ask::AppName(id) => (Said::Name(apps::name_of(&id)), None),
        Ask::Look(what) => (Said::Things(look_with(bus, &what)?), None),
        Ask::Rest => {
            switch::put_back();
            (Said::Done, None)
        }
    })
}

fn look_with(bus: &mut Option<Bus>, what: &Asked) -> Result<Option<Vec<Node>>> {
    if bus.as_ref().is_none_or(|b| b.is_over()) {
        *bus = Some(Bus::open()?);
    }
    bus.as_ref().expect("opened above").look(what)
}

/// The end of its standard input is the end of the helper.
pub fn run() -> Result<()> {
    let line = UnixStream::from(OwnedFd::from(super::agent::channel()?.0));
    let mut bus = None;
    while let Some(body) = frame::read(&line, MAX)? {
        let asked = serde_json::from_slice(&body).map_err(Into::into);
        let (said, open) = match asked.and_then(|ask| answer(ask, &mut bus)) {
            Ok(done) => done,
            Err(e) => (Said::Failed(Written::of(&e)), None),
        };
        frame::write(&line, &serde_json::to_vec(&said)?, MAX)?;
        if let Some(open) = open {
            fds::send(&line, open)?;
        }
    }
    switch::off();
    Ok(())
}

/// Set for a part of StrCu that the service starts in somebody's session: ENTER, and IN once it has what the session's
/// own programs have.
pub const SESSION: &str = "STRCU_SESSION";
pub const ENTER: &str = "enter";
const IN: &str = "in";

/// Whether the service put us into the session, rather than the session's own user.
pub fn is_guest() -> bool {
    std::env::var(SESSION).is_ok_and(|v| v == IN)
}

/// Started by the service, a program has none of the variables that say where the session's screen is and what language
/// it speaks. The user's own service manager has them; with them StrCu starts itself over in the same process. Fails
/// while the session is still coming up: the panel tries again a moment later.
pub fn enter_session() -> Result<()> {
    use std::os::unix::process::CommandExt;

    if std::env::var(SESSION).is_ok_and(|v| v == ENTER) {
        let mut cmd = std::process::Command::new(std::env::current_exe()?);
        cmd.args(std::env::args_os().skip(1)).env(SESSION, IN);
        let named = environment().unwrap_or_default();
        cmd.envs(named.iter().filter_map(|v| v.split_once('=')).filter(|(name, _)| *name != SESSION));
        if !named.iter().any(|v| v.starts_with("WAYLAND_DISPLAY=")) {
            let runtime = std::env::var_os("XDG_RUNTIME_DIR").context("the session has no folder")?;
            cmd.env("WAYLAND_DISPLAY", a_screen_in(Path::new(&runtime)).context("the session has no screen yet")?);
        }
        return Err(anyhow::Error::from(cmd.exec()).context("starting over in the session"));
    }
    // What the manager named may be left from the session before this one
    if is_guest() {
        wayland()?;
    }
    Ok(())
}

fn environment() -> Result<Vec<String>> {
    let conn = zbus::blocking::connection::Builder::session()?.method_timeout(Duration::from_secs(3)).build()?;
    let (name, path) = ("org.freedesktop.systemd1", "/org/freedesktop/systemd1");
    let ask = ("org.freedesktop.systemd1.Manager", "Environment");
    let answer = conn.call_method(Some(name), path, Some("org.freedesktop.DBus.Properties"), "Get", &ask)?;
    Ok(answer.body().deserialize::<zbus::zvariant::OwnedValue>()?.try_into()?)
}

/// The name of a screen's socket in a session's folder ("wayland-0").
fn a_screen_in(runtime: &Path) -> Option<String> {
    let names = std::fs::read_dir(runtime).ok()?.flatten().map(|e| e.file_name().to_string_lossy().into_owned());
    names.filter(|n| n.strip_prefix("wayland-").is_some_and(|n| n.parse::<u32>().is_ok())).min()
}

// ---------- the panel's side ----------

/// A helper, started when it is first needed and again after it stopped.
struct Line(Mutex<Option<Part>>);

/// Two of them: a program that does not answer for its window keeps the one that looks waiting, never the one that a
/// click waits for.
static LOOKING: Line = Line(Mutex::new(None));
static OPENING: Line = Line(Mutex::new(None));

impl Line {
    fn ask(&self, ask: &Ask) -> Result<(Said, Option<OwnedFd>)> {
        let mut part = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if part.as_ref().is_none_or(|p| p.has_stopped()) {
            *part = None;
            let new = Part::start(root::Ask::Eyes)?;
            new.socket.set_read_timeout(Some(ANSWER))?;
            *part = Some(new);
        }
        let done = exchange(&part.as_ref().expect("started above").socket, ask);
        // One that is late would answer the next question with this one's answer
        if done.is_err() {
            *part = None;
        }
        match done? {
            (Said::Failed(why), _) => bail!(why.msg()),
            said => Ok(said),
        }
    }
}

fn exchange(line: &UnixStream, ask: &Ask) -> Result<(Said, Option<OwnedFd>)> {
    frame::write(line, &serde_json::to_vec(ask)?, MAX)?;
    let body = frame::read(line, MAX)?.context("the helper in the session is gone")?;
    let said = serde_json::from_slice(&body)?;
    let open = if matches!(said, Said::Open) { Some(fds::take(line)?) } else { None };
    Ok((said, open))
}

fn opened(what: Ask) -> Result<UnixStream> {
    OPENING.ask(&what)?.1.map(UnixStream::from).context("the helper opened nothing")
}

/// A new connection to KWin.
pub fn open_wayland() -> Result<wayland_client::Connection> {
    Ok(match root::is_there() {
        true => wayland_client::Connection::from_socket(opened(Ask::Wayland)?)?,
        false => wayland_client::Connection::connect_to_env()?,
    })
}

/// A new connection to PipeWire; None where it can be reached the usual way.
pub fn open_pipewire() -> Result<Option<OwnedFd>> {
    root::is_there().then(|| opened(Ask::PipeWire).map(OwnedFd::from)).transpose()
}

/// Where KDE's panel is.
pub fn ask_panel() -> Result<Panel> {
    if !root::is_there() {
        return panel::ask();
    }
    match OPENING.ask(&Ask::Panel)?.0 {
        Said::Panel(p) => Ok(p),
        _ => bail!("the helper answered something else"),
    }
}

/// Keeps the computer from going to sleep by itself for as long as this StrCu runs, whoever is at the screen. KDE takes
/// such a request only from its own session, and may not be ready for one while the session is coming up.
pub fn keep_awake() {
    std::thread::spawn(|| {
        loop {
            let _ = OPENING.ask(&Ask::Awake);
            // The one that looks may have been stopped, here or before the computer was started again
            if let Ok(looking) = LOOKING.0.try_lock()
                && looking.as_ref().is_none_or(|p| p.has_stopped())
            {
                let _ = OPENING.ask(&Ask::Rest);
            }
            std::thread::sleep(AGAIN);
        }
    });
}

/// What an app is called; None if it is not known.
pub fn app_name(id: &str) -> Result<Option<String>> {
    if !root::is_there() {
        return Ok(apps::name_of(id));
    }
    match OPENING.ask(&Ask::AppName(id.into()))?.0 {
        Said::Name(name) => Ok(name),
        _ => bail!("the helper answered something else"),
    }
}

/// What programs say is in a window, in the panel or on the desktop; None if they say nothing.
pub fn look(what: Asked) -> Result<Option<Vec<Node>>> {
    if !root::is_there() {
        static BUS: Mutex<Option<Bus>> = Mutex::new(None);
        return look_with(&mut BUS.lock().unwrap_or_else(|e| e.into_inner()), &what);
    }
    match LOOKING.ask(&Ask::Look(what))?.0 {
        Said::Things(t) => Ok(t),
        _ => bail!("the helper answered something else"),
    }
}

/// StrCu is about to end: programs need not say what is in their windows any more.
pub fn rest() {
    if !root::is_there() {
        return switch::off();
    }
    let looking = LOOKING.0.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = looking.as_ref().filter(|p| !p.has_stopped()) {
        let _ = exchange(&p.socket, &Ask::Rest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sessions_screen_by_its_socket() {
        let dir = std::env::temp_dir().join(format!("strcu-runtime-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["wayland-1.lock", "bus", "wayland-1", "pipewire-0", "wayland-x"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let found = a_screen_in(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!((found.as_deref(), a_screen_in(&dir)), (Some("wayland-1"), None));
    }
}
