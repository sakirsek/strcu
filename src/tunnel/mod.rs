//! StrCu runs cloudflared itself: the tunnel is up while the panel is running and goes down with it.
//!
//! The tunnel is "remotely managed" in the Cloudflare dashboard (strcu.example.com -> localhost:8765); only
//! its token is kept here, passed in an environment variable so it is not in the process list.
//!
//! Which cloudflared runs differs by system, and both offer the same functions: on Windows one StrCu downloads,
//! checks and keeps up to date (own.rs, update.rs), on Linux the one the system's packages brought (package.rs).
//! The token and the log stay in the settings folder.

#[cfg(windows)]
mod own;
#[cfg(target_os = "linux")]
mod package;
#[cfg(windows)]
mod update;

use std::io::{Read, Seek, SeekFrom};
use std::net::{Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine;

use crate::i18n::Msg;
use crate::{config, sys};

#[cfg(windows)]
use own as program;
#[cfg(target_os = "linux")]
use package as program;

pub use program::{Updater, ensure, install, installed_version};

/// How long nothing has to go through the tunnel before cloudflared is changed over to a newer version
const QUIET: Duration = Duration::from_secs(5 * 60);

/// The port cloudflared reports its state on: StrCu's own (brand.rs), unless that was taken when cloudflared
/// started (`free_port`).
static METRICS_PORT: AtomicU16 = AtomicU16::new(crate::brand::METRICS);

/// Where cloudflared reports its state.
fn metrics() -> String {
    format!("127.0.0.1:{}", METRICS_PORT.load(Ordering::Relaxed))
}

/// `wanted` when nothing has it, or else a port the system has free. Another program listening on StrCu's port, or
/// the system holding it, would otherwise stop cloudflared at every start. Let go at once, for cloudflared to take.
fn free_port(wanted: u16) -> u16 {
    [wanted, 0]
        .into_iter()
        .find_map(|p| TcpListener::bind((Ipv4Addr::LOCALHOST, p)).and_then(|l| l.local_addr()).ok())
        .map_or(wanted, |a| a.port())
}

fn token_path() -> PathBuf {
    config::data_dir().join("cloudflared-token.txt")
}

fn log_path() -> PathBuf {
    config::data_dir().join("cloudflared.log")
}

/// The tunnel id inside the token. The token is base64-encoded JSON: {"a": account, "t": tunnel, "s": secret}.
fn tunnel_id(token: &str) -> Option<String> {
    let raw = base64::engine::general_purpose::STANDARD.decode(token).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    v["s"].as_str()?;
    v["t"].as_str().map(str::to_string)
}

/// Finds the token in the given text. The whole command the dashboard shows can be pasted too
/// (`cloudflared.exe service install <token>`). Returns the token and the tunnel id.
pub fn find_token(text: &str) -> Result<(String, String)> {
    text.split_whitespace()
        .find_map(|w| tunnel_id(w).map(|id| (w.to_string(), id)))
        .context(Msg::new("err.no_token_in_text"))
}

/// Finds the token in the given text and saves it. Returns the tunnel id; the token itself is never printed.
pub fn save_token(text: &str) -> Result<String> {
    let (token, id) = find_token(text)?;
    sys::folders::create(&config::data_dir())?;
    crate::paths::write_atomic(&token_path(), token.as_bytes()).context(Msg::new("err.token_write"))?;
    Ok(id)
}

fn token() -> Option<String> {
    let t = crate::paths::read_text(&token_path()).ok()?;
    let t = t.trim();
    tunnel_id(t).map(|_| t.to_string())
}

/// Deletes the saved token (remote access removed). cloudflared itself stays for a later setup.
pub fn forget_token() -> Result<()> {
    match std::fs::remove_file(token_path()) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Tunnel id of the saved token.
pub fn saved_tunnel_id() -> Option<String> {
    token().and_then(|t| tunnel_id(&t))
}

pub struct Tunnel {
    child: Child,
    pub ready: bool,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        // Waiting frees the metrics port before a new cloudflared starts
        if self.child.kill().is_ok() {
            let _ = self.child.wait();
        }
    }
}

impl Tunnel {
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Why cloudflared stopped, once it has: the last error it logged, or where its log is. The log is closed
    /// to everyone but administrators, so an exit code alone would leave the window and the panel guessing.
    pub fn exited(&mut self) -> Option<Msg> {
        let status = self.child.try_wait().ok()??.to_string();
        Some(match log_tail().as_deref().and_then(last_error) {
            Some(why) => Msg::new("err.cloudflared_failed").with("status", status).with("why", why),
            None => Msg::new("err.cloudflared_exited").with("status", status).with("log", log_path().display().to_string()),
        })
    }
}

/// The end of cloudflared's log; a tunnel that ran for days can leave a long one.
fn log_tail() -> Option<String> {
    let mut file = std::fs::File::open(log_path()).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(64 << 10))).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The last error in cloudflared's log, without the time in front of it.
fn last_error(log: &str) -> Option<String> {
    let line = log.lines().rev().find_map(|l| l.split_once(" ERR ").map(|(_, said)| said))?;
    let line: String = line.chars().filter(|c| !c.is_control()).take(300).collect();
    let line = line.trim();
    (!line.is_empty()).then(|| line.to_string())
}

/// Starts cloudflared and returns at once; the caller watches `connected` and `exited` (the window does, while
/// a freshly pasted token's tunnel comes up).
pub fn spawn_with(token: &str) -> Result<Tunnel> {
    let (_held, exe) = program::open()?;
    let log = std::fs::File::create(log_path())?;
    METRICS_PORT.store(free_port(crate::brand::METRICS), Ordering::Relaxed);
    // Its own updater stays off: a new version comes the way this one did
    let mut cmd = Command::new(&exe);
    cmd.args(["tunnel", "--no-autoupdate", "--metrics", &metrics(), "run"])
        .env("TUNNEL_TOKEN", token)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    let child = sys::proc::start_tied(cmd).context(Msg::new("err.cloudflared_start"))?;
    Ok(Tunnel { child, ready: false })
}

/// Does cloudflared have at least one connection to Cloudflare?
pub async fn connected(http: &reqwest::Client) -> bool {
    match http.get(format!("http://{}/ready", metrics())).timeout(Duration::from_secs(2)).send().await {
        Ok(r) => r.status().is_success(),
        Err(_) => false,
    }
}

/// Starts cloudflared with the saved token and waits 20 s for a connection; without one it keeps running
/// (cloudflared retries by itself), and the state is in `ready`.
pub async fn start() -> Result<Tunnel> {
    start_with(&token().context(Msg::new("err.no_tunnel_token"))?).await
}

/// The same with a token not saved yet: the setup tries it right after it is pasted.
pub async fn start_with(token: &str) -> Result<Tunnel> {
    let mut tunnel = spawn_with(token)?;
    let http = reqwest::Client::new();
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if let Some(why) = tunnel.exited() {
            bail!(why);
        }
        if connected(&http).await {
            tunnel.ready = true;
            break;
        }
    }
    Ok(tunnel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_parsing() {
        let token = base64::engine::general_purpose::STANDARD.encode(r#"{"a":"account","t":"tunnel-id","s":"c2VjcmV0"}"#);
        assert_eq!(tunnel_id(&token).as_deref(), Some("tunnel-id"));
        let command = format!("cloudflared.exe service install {token}\r\n");
        let found = command.split_whitespace().find_map(tunnel_id);
        assert_eq!(found.as_deref(), Some("tunnel-id"));
        assert!(tunnel_id("cloudflared.exe").is_none());
        assert!(tunnel_id(&base64::engine::general_purpose::STANDARD.encode(r#"{"t":"x"}"#)).is_none());
    }

    #[test]
    fn cloudflared_reports_elsewhere_when_its_port_is_taken() {
        // A port another program listens on, as one on 8092 would
        let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = taken.local_addr().unwrap().port();
        let other = free_port(port);
        assert_ne!(other, port);
        // What it hands over is free for cloudflared to take
        drop(TcpListener::bind((Ipv4Addr::LOCALHOST, other)).unwrap());
        // Let go, StrCu's own port is used again
        drop(taken);
        assert_eq!(free_port(port), port);
    }

    #[test]
    fn the_reason_cloudflared_gives() {
        let log = "2026-12-11T01:36:01Z INF Starting tunnel tunnelID=1c167550\n\
                   2026-12-11T01:36:01Z ERR Error opening metrics server listener error=\"listen tcp 127.0.0.1:8092: \
                   bind: An attempt was made to access a socket in a way forbidden by its access permissions.\"\r\n\
                   2026-12-11T01:36:01Z INF Tunnel server stopped\n";
        let why = last_error(log).unwrap();
        assert!(why.starts_with("Error opening metrics server listener error=\"listen tcp 127.0.0.1:8092"), "{why}");
        assert!(why.ends_with("permissions.\""), "{why:?}");
        // Nothing went wrong, or nothing was written at all: the log's place is shown instead
        assert_eq!(last_error("2026-12-11T01:36:01Z INF Registered tunnel connection\n"), None);
        assert_eq!(last_error(""), None);
        assert_eq!(last_error("2026-12-11T01:36:01Z ERR   \n"), None);
        // A very long one is cut short
        assert_eq!(last_error(&format!("t ERR {}", "a".repeat(1000))).unwrap().len(), 300);
    }

}
