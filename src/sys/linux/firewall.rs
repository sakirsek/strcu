//! The panel's way through the firewall (firewalld): a service of StrCu's own name, let in where the network is marked
//! as "home" and nowhere else. The zone of a network is the user's to choose, in the settings of its connection.

use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use zbus::blocking::{Connection, connection};

use super::root;

/// The zone whose networks count as home.
const HOME: &str = "home";

fn name() -> String {
    crate::brand::KEY.to_lowercase()
}

/// Points StrCu's service in the firewall at `port`, or makes it if there is none. Only root can.
pub fn open(port: u16) -> Result<()> {
    if root::is_there() {
        return root::ask(root::Ask::OpenPort(port));
    }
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

/// What `firewall-cmd` answers; None where there is none.
fn said(args: &[&str]) -> Result<Option<String>> {
    let done = match Command::new("firewall-cmd").args(args).stdin(Stdio::null()).output() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        done => done.context("firewall-cmd")?,
    };
    if !done.status.success() {
        bail!("firewall-cmd {}: {}", args.join(" "), String::from_utf8_lossy(&done.stderr).trim());
    }
    Ok(Some(String::from_utf8_lossy(&done.stdout).trim().to_string()))
}

/// The way to ask it which networks are home. Anybody may.
pub struct Zones(Connection);

impl Zones {
    pub fn open() -> Result<Zones> {
        // It can be busy with the rules of others, and the panel does not wait for that
        Ok(Zones(connection::Builder::system()?.method_timeout(Duration::from_secs(2)).build()?))
    }

    fn ask(&self, interface: &str, what: &str, with: &[&str]) -> Result<String> {
        let (to, at) = ("org.fedoraproject.FirewallD1", "/org/fedoraproject/FirewallD1");
        let answer = match with {
            [] => self.0.call_method(Some(to), at, Some(interface), what, &())?,
            [one, ..] => self.0.call_method(Some(to), at, Some(interface), what, one)?,
        };
        Ok(answer.body().deserialize()?)
    }

    /// Whether the network behind an adapter is marked as home. Without an answer it is not.
    pub fn is_home(&self, adapter: &str) -> bool {
        let zone = self.ask("org.fedoraproject.FirewallD1.zone", "getZoneOfInterface", &[adapter]);
        let zone = zone.and_then(|z| match z.is_empty() {
            true => self.ask("org.fedoraproject.FirewallD1", "getDefaultZone", &[]),
            false => Ok(z),
        });
        zone.is_ok_and(|z| z == HOME)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_agrees_with_firewall_cmd() {
        // Nothing to compare where no firewalld runs (a build server)
        let Ok(Some(home)) = said(&["--zone=home", "--list-interfaces"]) else { return };
        let zones = Zones::open().unwrap();
        for e in std::fs::read_dir("/sys/class/net").unwrap().flatten() {
            let adapter = e.file_name().to_string_lossy().into_owned();
            let default = said(&["--get-default-zone"]).unwrap().unwrap();
            let zone = said(&[&format!("--get-zone-of-interface={adapter}")]).ok().flatten().unwrap_or(default);
            assert_eq!(zones.is_home(&adapter), zone == "home", "{adapter}");
            assert!(zone != "home" || home.split_whitespace().any(|h| h == adapter), "{adapter}");
        }
    }
}
