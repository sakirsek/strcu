//! The panel's way through the firewall (firewalld): a service of StrCu's own name, let in where the network is marked
//! as home (networks.rs) and nowhere else.

use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use super::networks::HOME;
use super::root;

fn name() -> String {
    crate::brand::KEY.to_lowercase()
}

/// Points StrCu's service in the firewall at `port`, or makes it if there is none. Only root can.
pub fn open(port: u16) -> Result<()> {
    if root::is_there() {
        return root::ask(root::Ask::OpenPort(port));
    }
    // The panel cannot listen on one of the computer's own ports, so it has no business opening one. The number may come
    // from the settings, which are the panel's to write
    anyhow::ensure!(port >= 1024, "port {port} is not one the panel can have");
    let name = name();
    let port = format!("{port}/tcp");
    // No firewalld, nothing of its to open
    let Some(services) = said(&["--permanent", "--get-services"])? else { return Ok(()) };
    let service = format!("--service={name}");
    let known = services.split_whitespace().any(|s| s == name);
    let old = if known { said(&["--permanent", &service, "--get-ports"])?.unwrap_or_default() } else { String::new() };
    // As it should be, or as somebody left it: taken out of the zone it stays out
    if known && old.split_whitespace().eq([port.as_str()]) {
        return Ok(());
    }
    if !known {
        said(&["--permanent", &format!("--new-service={name}")])?;
        said(&["--permanent", &service, &format!("--set-short={}", crate::brand::NAME)])?;
        said(&["--permanent", &format!("--zone={HOME}"), &format!("--add-service={name}")])?;
    }
    for old in old.split_whitespace() {
        said(&["--permanent", &service, &format!("--remove-port={old}")])?;
    }
    said(&["--permanent", &service, &format!("--add-port={port}")])?;
    // That counts from the next start of the firewall. Until then the port itself is opened: having the firewall read
    // everything again would drop what other programs have asked of it
    let _ = said(&[&format!("--zone={HOME}"), &format!("--remove-service={name}")]);
    for old in old.split_whitespace() {
        let _ = said(&[&format!("--zone={HOME}"), &format!("--remove-port={old}")]);
    }
    said(&[&format!("--zone={HOME}"), &format!("--add-port={port}")])?;
    Ok(())
}

/// firewall-cmd's way of saying that firewalld does not run.
const NOT_RUNNING: i32 = 252;

/// What `firewall-cmd` answers; None where there is no firewalld, or it does not run.
fn said(args: &[&str]) -> Result<Option<String>> {
    let done = match Command::new("firewall-cmd").args(args).stdin(Stdio::null()).output() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        done => done.context("firewall-cmd")?,
    };
    if done.status.code() == Some(NOT_RUNNING) {
        return Ok(None);
    }
    if !done.status.success() {
        bail!("firewall-cmd {}: {}", args.join(" "), String::from_utf8_lossy(&done.stderr).trim());
    }
    Ok(Some(String::from_utf8_lossy(&done.stdout).trim().to_string()))
}
