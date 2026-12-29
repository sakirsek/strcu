//! StrCu as a systemd service: asking about it, stopping it, and the worker it keeps running.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use rustix::process::{Pid, Signal, kill_process};

use super::{root, session, token};
use crate::i18n::Msg;
use crate::sys::service::State;

/// `strcu.service`, or `strcudev.service` in a development build.
fn unit() -> String {
    format!("{}.service", crate::brand::KEY.to_lowercase())
}

/// Runs the service; systemd has started this process for it.
pub fn run() -> Result<()> {
    if token::elevated() {
        // On a thread of its own: the firewall takes a moment to answer, and the panel does not wait for it
        std::thread::spawn(|| {
            let port = crate::config::load().port;
            if let Err(e) = super::firewall::open(port) {
                eprintln!("the home network may not reach the panel on port {port}: {e:#}");
            }
        });
    }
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
    systemctl_with(&[what, &unit()], what)
}

fn systemctl_with(args: &[&str], what: &str) -> Result<()> {
    let done = Command::new("systemctl").args(args).stdin(Stdio::null()).output().context("systemctl")?;
    if !done.status.success() {
        bail!("systemctl {what}: {}", String::from_utf8_lossy(&done.stderr).trim());
    }
    Ok(())
}

/// Stops the service and the worker with it, until the next boot. Without a service (a StrCu run by hand) the
/// caller just returns.
pub fn stop() -> Result<()> {
    if root::is_there() {
        return root::ask(root::Ask::Stop);
    }
    if installed() { systemctl("stop") } else { Ok(()) }
}

/// The update's own unit: the service it belongs to is stopped on the way.
fn update_unit() -> String {
    format!("{}-update.service", crate::brand::KEY.to_lowercase())
}

/// Starts `strcu update <version>` beside the service. There is one at a time.
pub fn start_update(version: &str) -> Result<()> {
    if update_runs() {
        bail!(Msg::new("err.update_busy"));
    }
    let program = std::env::current_exe()?;
    let done = Command::new("systemd-run")
        .args(["--quiet", "--collect", "--service-type=exec", "--unit", &update_unit(), "--description=StrCu's update"])
        .arg(program)
        .args(["update", version])
        .stdin(Stdio::null())
        .output()
        .context(Msg::new("err.update_start"))?;
    if !done.status.success() {
        bail!(Msg::new("err.update_start"));
    }
    Ok(())
}

pub fn update_runs() -> bool {
    let said = Command::new("systemctl").args(["is-active", &update_unit()]).stdin(Stdio::null()).output();
    said.is_ok_and(|s| matches!(s.stdout.trim_ascii(), b"active" | b"activating" | b"deactivating"))
}

/// The same for the service itself, which cannot wait for its own end.
pub fn stop_soon() -> Result<()> {
    systemctl_with(&["stop", "--no-block", &unit()], "stop")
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

/// Whose session is on the physical screen, by user number (`token::own_session`): the sign-in screen is a session of
/// an account of its own. `u32::MAX` while there is none.
pub fn console_session() -> u32 {
    session::front().map_or(u32::MAX, |f| f.user)
}

/// The worker's first step: it was started by the service, which goes on doing for it what only root can.
pub fn enter_worker() -> Result<()> {
    root::connect()
}

/// How long the panel may take to end by itself before it is stopped.
const GOODBYE: Duration = Duration::from_secs(4);

/// The worker's process, under StrCu's own account.
pub struct Worker(Mutex<Child>);

impl Worker {
    /// Starts the worker for whoever is at the screen (`console_session`).
    pub fn start(session: u32) -> Result<Worker> {
        // Run by hand, for trying it out, it can only start the parts as the same person
        let own = || token::Account::by_uid(token::own_session()).filter(|_| !token::elevated());
        let who = token::of_strcu().or_else(own).context("StrCu's own account is missing on this computer")?;
        // What it prints goes to the service's journal
        let (child, line) = root::start_as(&who, "worker", Stdio::inherit())?;
        std::thread::Builder::new().name("worker-asks".into()).spawn(move || root::serve(line, session))?;
        Ok(Worker(Mutex::new(child)))
    }

    pub fn has_stopped(&self) -> bool {
        !matches!(self.0.lock().unwrap().try_wait(), Ok(None))
    }

    /// Asked first: it has the tunnel to close.
    pub fn stop(self) {
        let mut child = self.0.into_inner().unwrap_or_else(|e| e.into_inner());
        let until = Instant::now() + GOODBYE;
        let asked = Pid::from_child(&child);
        if matches!(child.try_wait(), Ok(None)) && kill_process(asked, Signal::INT).is_ok() {
            while Instant::now() < until && matches!(child.try_wait(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(30));
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}
