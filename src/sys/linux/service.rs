//! StrCu as a systemd service. Asking about it and stopping it is here; the part that finds the screen and starts
//! the worker there is not written yet.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::sys::service::State;

/// `strcu.service`, or `strcudev.service` in a development build.
fn unit() -> String {
    format!("{}.service", crate::brand::KEY.to_lowercase())
}

/// Runs the service; systemd has started this process for it.
pub fn run() -> Result<()> {
    crate::svc::main();
    Ok(())
}

/// What systemd tells the running service.
pub struct Control(Receiver<()>);

impl Control {
    /// Listens for the signal that stops a service from here on.
    pub fn register() -> Result<Control> {
        let (tx, stop) = mpsc::channel();
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::spawn(async move {
            term.recv().await;
            let _ = tx.send(());
        });
        Ok(Control(stop))
    }

    /// Waits up to `wait`; true when the service is to stop.
    pub fn stop_asked(&self, wait: Duration) -> bool {
        !matches!(self.0.recv_timeout(wait), Err(RecvTimeoutError::Timeout))
    }

    pub fn stopped(self) -> Result<()> {
        Ok(())
    }
}

/// Is the service installed, running or not?
pub fn installed() -> bool {
    ["/etc/systemd/system", "/usr/lib/systemd/system"].iter().any(|d| Path::new(d).join(unit()).exists())
}

/// What systemd says about the service, or `None` when it is not installed; anybody may ask.
pub fn state() -> Option<State> {
    if !installed() {
        return None;
    }
    let said = Command::new("systemctl").args(["is-active", &unit()]).stdin(Stdio::null()).output().ok()?;
    Some(match String::from_utf8_lossy(&said.stdout).trim() {
        "active" => State::Running,
        "inactive" | "failed" => State::Stopped,
        _ => State::Between,
    })
}

/// `systemctl start` or `stop`, which return once it is done.
fn systemctl(what: &str) -> Result<()> {
    let done = Command::new("systemctl").args([what, &unit()]).stdin(Stdio::null()).output().context("systemctl")?;
    if !done.status.success() {
        bail!("systemctl {what}: {}", String::from_utf8_lossy(&done.stderr).trim());
    }
    Ok(())
}

/// Stops the service and the worker with it, until the next boot. Without a service (a StrCu run by hand) the
/// caller just returns.
pub fn stop() -> Result<()> {
    if installed() { systemctl("stop") } else { Ok(()) }
}

/// Runs `f` with the service stopped, and starts it again if it was running: for a settings change the
/// running StrCu must neither overwrite nor miss. Needs an administrator.
pub fn while_stopped<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    let was = state();
    if was.is_some_and(|s| s != State::Stopped) {
        systemctl("stop")?;
    }
    let done = f();
    if was == Some(State::Running) {
        systemctl("start")?;
    }
    done
}

/// Whose session is on the physical screen, by user number (`token::own_session`). Until the service is there,
/// StrCu only runs as whoever started it, and that is theirs.
pub fn console_session() -> u32 {
    super::token::own_session()
}

/// The worker's process.
pub struct Worker;

impl Worker {
    pub fn start(_session: u32) -> Result<Worker> {
        super::not_yet()
    }

    pub fn has_stopped(&self) -> bool {
        true
    }

    pub fn stop(self) {}
}
