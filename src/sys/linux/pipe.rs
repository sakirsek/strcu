//! A Unix socket: the way between the window on this computer and the running StrCu (ipc). Its name is the
//! kernel's and not a file's ("abstract"): one program at a time can have it, and it goes with that program. Anybody
//! may knock, so who is at the other end is asked of the kernel, by both sides.

use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use rustix::net::sockopt::socket_peercred;

use super::token::{own_sid, trusted};

/// `@<name>`, as such names are usually written.
pub fn place(name: &str) -> String {
    format!("@{name}")
}

fn address(place: &str) -> std::io::Result<SocketAddr> {
    SocketAddr::from_abstract_name(place.trim_start_matches('@'))
}

/// One end of a connection, closed when dropped.
pub struct Stream(UnixStream);

impl Read for &Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        (&self.0).read(buf)
    }
}

impl Write for &Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        (&self.0).write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        (&self.0).flush()
    }
}

impl Stream {
    /// The asking end.
    pub fn connect(name: &str) -> Result<Stream> {
        Ok(Stream(UnixStream::connect_addr(&address(name)?)?))
    }

    /// Whose the other end is, as a user number: who listens, seen from the window, and who asks, seen from StrCu.
    pub fn owner(&self) -> Result<String> {
        let them = socket_peercred(&self.0).context("who is at the other end")?;
        Ok(them.uid.as_raw().to_string())
    }

    /// Only root, our own account and whoever is at the screen may ask.
    pub fn allowed(&self) -> Result<()> {
        let who = self.owner()?;
        if !trusted().contains(&who) && Some(&who) != own_sid().as_ref() && who != super::service::console_session().to_string() {
            bail!("user {who} is not the one at the screen");
        }
        Ok(())
    }

    /// The last answer reaches the client before it is let go.
    pub fn finish(&self) {
        let _ = self.0.shutdown(Shutdown::Write);
    }
}

/// The listening end.
pub struct Listener(UnixListener);

impl Listener {
    /// Claims the name, and fails when something else holds it.
    pub fn open(name: &str) -> Result<Listener> {
        Ok(Listener(UnixListener::bind_addr(&address(name)?)?))
    }

    /// Waits for a client. None when this round came to nothing: the caller goes round again, and `say` hears of
    /// any trouble on the way.
    pub fn accept(&mut self, say: &mut dyn FnMut(anyhow::Error)) -> Option<Stream> {
        match self.0.accept() {
            Ok((client, _)) => Some(Stream(client)),
            Err(e) => {
                say(anyhow::Error::from(e).context("waiting for the window"));
                std::thread::sleep(Duration::from_millis(100));
                None
            }
        }
    }
}
