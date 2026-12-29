//! What only root can do for the panel. The service (svc.rs) runs as root and keeps the panel running under an account
//! of its own that owns nothing else on the computer; over the socket it is started with, the panel may ask for the few
//! things below and no others.
//!
//! Root itself opens nothing in a user's session: what is there, the user could have put there. It starts a part of
//! StrCu as that user, and the user's own part does it.

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use rustix::io::fcntl_dupfd_cloexec;
use rustix::net::sockopt::socket_peercred;
use serde::{Deserialize, Serialize};

use super::token::{self, Account};
use super::{eyes, fds, firewall, proc, service, session};
use crate::frame;
use crate::i18n::{Msg, Written};
use crate::sys::power;

const MAX: u32 = 64 << 10;

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    /// A helper in the session in front, as whoever it belongs to (eyes.rs)
    Eyes,
    /// The part that works with the signed-in user's own rights (agent/)
    Agent,
    /// Stops one of those two by the number it came with
    End(u32),
    Lock,
    Shutdown { secs: u32 },
    CancelShutdown,
    /// Lets the home network through to the panel on this port
    OpenPort(u16),
    /// Stops the service, and the panel with it
    Stop,
    /// Installs this version, if it is the newest release and newer than the one that runs (release.rs)
    Update(String),
    /// How the update went has been read: its files can go
    UpdateSeen,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Said {
    Done,
    /// Its number; the connection to it follows
    Started(u32),
    Failed(Written),
}

/// A part of StrCu started as somebody, and our end of the socket that is its standard input and output.
pub fn start_as(who: &Account, part: &str, errors: Stdio) -> Result<(Child, UnixStream)> {
    let (ours, theirs) = UnixStream::pair()?;
    let theirs = OwnedFd::from(theirs);
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg(part).stdin(theirs.try_clone()?).stdout(theirs).stderr(errors).current_dir("/").env_clear();
    cmd.env("PATH", "/usr/local/bin:/usr/bin:/bin").env("USER", &who.name).env("LOGNAME", &who.name);
    cmd.env("HOME", &who.home).env("SHELL", &who.shell).env(eyes::SESSION, eyes::ENTER);
    let runtime = format!("/run/user/{}", who.uid);
    if Path::new(&runtime).is_dir() {
        cmd.env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={runtime}/bus")).env("XDG_RUNTIME_DIR", runtime);
    }
    // Before `start_tied` has its say: the kernel forgets that when the account changes
    who.give(&mut cmd)?;
    if token::of_strcu().is_some_and(|a| a.uid == who.uid) {
        // Nothing the panel's account starts can ever have more rights than it has itself
        // SAFETY: one system call between fork and exec
        unsafe { cmd.pre_exec(|| Ok(rustix::thread::set_no_new_privs(true)?)) };
    }
    let child = proc::start_tied(cmd).with_context(|| format!("starting strcu {part} as {}", who.name))?;
    Ok((child, ours))
}

/// Does what the panel asks for until it is gone. `session` is whose screen it was started for.
pub fn serve(line: UnixStream, session: u32) {
    let mut started = Started::default();
    while let Ok(Some(body)) = frame::read(&line, MAX) {
        let asked = serde_json::from_slice::<Ask>(&body).map_err(Into::into);
        let (said, socket) = match asked.and_then(|ask| started.answer(ask, session)) {
            Ok(done) => done,
            Err(e) => (Said::Failed(Written::of(&e)), None),
        };
        let sent = serde_json::to_vec(&said).map_err(Into::into).and_then(|body| frame::write(&line, &body, MAX));
        if sent.and_then(|()| socket.map_or(Ok(()), |s| fds::send(&line, s))).is_err() {
            break;
        }
    }
}

/// What was started for one panel; it ends with it.
#[derive(Default)]
struct Started {
    all: HashMap<u32, Child>,
    last: u32,
}

impl Drop for Started {
    fn drop(&mut self) {
        self.all.drain().for_each(|(_, child)| end(child));
    }
}

fn end(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

impl Started {
    fn answer(&mut self, ask: Ask, session: u32) -> Result<(Said, Option<UnixStream>)> {
        match ask {
            Ask::Eyes => return self.start("eyes", session),
            Ask::Agent => return self.start("agent", session),
            Ask::End(n) => {
                if let Some(child) = self.all.remove(&n) {
                    end(child);
                }
            }
            Ask::Lock => session::lock()?,
            Ask::Shutdown { secs } => power::shutdown(secs)?,
            Ask::CancelShutdown => power::cancel_shutdown()?,
            // The panel cannot listen on one of the computer's own ports, so it has no business opening one
            Ask::OpenPort(port) => {
                anyhow::ensure!(port >= 1024, "port {port} is not one the panel can have");
                firewall::open(port)?;
            }
            Ask::Stop => service::stop_soon()?,
            // Which program that is, root finds out for itself: the panel only names the version
            Ask::Update(version) => {
                anyhow::ensure!(crate::release::is_version(&version), "not a version");
                service::start_update(&version)?;
            }
            Ask::UpdateSeen => {
                // The installer has ended, and what started it is about to
                for _ in 0..20 {
                    if !service::update_runs() {
                        crate::release::clear();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
        Ok((Said::Done, None))
    }

    fn start(&mut self, part: &str, session: u32) -> Result<(Said, Option<UnixStream>)> {
        // The session may just have gone out of front, and the panel with it a moment later
        let front = session::look()?;
        anyhow::ensure!(front.user == session, "another session came to the front");
        if part == "agent" && !front.is_users() {
            bail!(Msg::new("err.no_user"));
        }
        // Those that ended by themselves are let go of, so that a panel in trouble cannot fill the computer with them
        self.all.retain(|_, child| matches!(child.try_wait(), Ok(None)));
        anyhow::ensure!(self.all.len() < 16, "too many parts are running already");
        let who = Account::by_uid(session).context("whose session it is")?;
        let (child, socket) = start_as(&who, part, Stdio::null())?;
        self.last += 1;
        self.all.insert(self.last, child);
        Ok((Said::Started(self.last), Some(socket)))
    }
}

// ---------- the panel's side ----------

static LINE: OnceLock<Mutex<UnixStream>> = OnceLock::new();

/// The panel was started by the service, whose socket is its standard input.
pub fn connect() -> Result<()> {
    let line = UnixStream::from(fcntl_dupfd_cloexec(rustix::stdio::stdin(), 3)?);
    let them = socket_peercred(&line).context("the panel is started by the service only")?;
    let (root, me) = (them.uid.is_root(), token::own_session());
    anyhow::ensure!(root || them.uid.as_raw() == me, "started by user {}, who is not root", them.uid.as_raw());
    let nowhere = std::fs::File::options().read(true).write(true).open("/dev/null")?;
    rustix::stdio::dup2_stdin(&nowhere)?;
    rustix::stdio::dup2_stdout(&nowhere)?;
    let _ = LINE.set(Mutex::new(line));
    Ok(())
}

/// Whether there is a service to ask. Without one StrCu runs as the person at the screen and does it all itself.
pub fn is_there() -> bool {
    LINE.get().is_some()
}

fn line() -> Result<MutexGuard<'static, UnixStream>> {
    let line = LINE.get().context("StrCu was not started by its service")?;
    Ok(line.lock().unwrap_or_else(|e| e.into_inner()))
}

fn exchange(ask: &Ask) -> Result<(Said, Option<UnixStream>)> {
    let line = line()?;
    frame::write(&*line, &serde_json::to_vec(ask)?, MAX)?;
    let body = frame::read(&*line, MAX)?.context("the service is gone")?;
    let said = serde_json::from_slice(&body)?;
    let socket = if matches!(said, Said::Started(_)) { Some(fds::take(&*line)?.into()) } else { None };
    Ok((said, socket))
}

/// Something to be done, with no more to it.
pub fn ask(what: Ask) -> Result<()> {
    match exchange(&what)?.0 {
        Said::Failed(why) => bail!(why.msg()),
        _ => Ok(()),
    }
}

/// A part of StrCu started as whoever is at the screen. It ends when this is dropped.
pub struct Part {
    number: u32,
    pub socket: UnixStream,
}

impl Part {
    pub fn start(what: Ask) -> Result<Part> {
        match exchange(&what)? {
            (Said::Started(number), Some(socket)) => Ok(Part { number, socket }),
            (Said::Failed(why), _) => bail!(why.msg()),
            _ => bail!("the service answered something else"),
        }
    }

    /// Its end of the socket closes with it.
    pub fn has_stopped(&self) -> bool {
        use rustix::event::{PollFd, PollFlags, poll};
        let mut at = [PollFd::new(&self.socket, PollFlags::empty())];
        !matches!(poll(&mut at, Some(&Duration::ZERO.try_into().expect("zero fits"))), Ok(0))
    }

    pub fn end(&self) {
        let _ = ask(Ask::End(self.number));
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_asks_and_the_service_answers() {
        let (panel, service) = UnixStream::pair().unwrap();
        // A session nobody has: nothing is started for it
        let serving = std::thread::spawn(move || serve(service, u32::MAX - 1));
        let say = |body: &[u8]| {
            frame::write(&panel, body, MAX).unwrap();
            serde_json::from_slice::<Said>(&frame::read(&panel, MAX).unwrap().unwrap()).unwrap()
        };
        assert_eq!(say(&serde_json::to_vec(&Ask::End(7)).unwrap()), Said::Done, "one that is gone already");
        for what in [Ask::Eyes, Ask::Agent] {
            assert!(matches!(say(&serde_json::to_vec(&what).unwrap()), Said::Failed(_)), "{what:?}");
        }
        assert!(matches!(say(br#"{"run":"/bin/sh"}"#), Said::Failed(_)), "nothing but what is on the list");
        drop(panel);
        serving.join().unwrap();
    }

    #[test]
    fn a_file_goes_over_a_socket() {
        use std::io::{Read, Seek, Write};
        let (a, b) = UnixStream::pair().unwrap();
        let path = std::env::temp_dir().join(format!("strcu-fd-{}", std::process::id()));
        let mut file = std::fs::File::options().create_new(true).read(true).write(true).open(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        file.write_all(b"handed over").unwrap();
        file.rewind().unwrap();
        fds::send(&a, &file).unwrap();
        let mut text = String::new();
        std::fs::File::from(fds::take(&b).unwrap()).read_to_string(&mut text).unwrap();
        assert_eq!(text, "handed over");
    }
}
