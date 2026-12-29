//! Which networks are home. A network's mark is the zone in the settings of its connection: `home`. NetworkManager keeps
//! it, and the firewall (firewalld) goes by it where there is one. No network has it to begin with; StrCu's window asks
//! about the one the computer is on and puts it there (tui/home.rs).

use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use zbus::blocking::{Connection, connection, fdo::DBusProxy};
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Type};

use super::net;
use crate::i18n::Msg;

/// The zone whose networks count as home.
pub const HOME: &str = "home";

const FIREWALLD: &str = "org.fedoraproject.FirewallD1";
const MANAGER: &str = "org.freedesktop.NetworkManager";

/// The way to ask which networks are home. Anybody may.
pub struct Zones {
    bus: Connection,
    firewalld: bool,
}

impl Zones {
    pub fn open() -> Result<Zones> {
        // They can be busy with somebody else, and the panel does not wait for that
        let bus = connection::Builder::system()?.method_timeout(Duration::from_secs(2)).build()?;
        let firewalld = DBusProxy::new(&bus)?.name_has_owner(FIREWALLD.try_into()?)?;
        Ok(Zones { bus, firewalld })
    }

    /// Whether the network behind an adapter is marked as home. Without an answer it is not.
    pub fn is_home(&self, adapter: &str) -> bool {
        // What the firewall has counts where there is one: it is what lets the phone through
        let zone = if self.firewalld { self.firewalls(adapter) } else { self.settings(adapter).map(|n| n.zone) };
        zone.is_ok_and(|z| z == HOME)
    }

    fn ask<A: serde::Serialize + DynamicType, R: serde::de::DeserializeOwned + Type>(
        &self,
        (whose, at, interface, what): (&str, &str, &str, &str),
        with: &A,
    ) -> Result<R> {
        Ok(self.bus.call_method(Some(whose), at, Some(interface), what, with)?.body().deserialize()?)
    }

    fn firewalls(&self, adapter: &str) -> Result<String> {
        let at = "/org/fedoraproject/FirewallD1";
        let zone: String = self.ask((FIREWALLD, at, "org.fedoraproject.FirewallD1.zone", "getZoneOfInterface"), &adapter)?;
        if zone.is_empty() { self.ask((FIREWALLD, at, FIREWALLD, "getDefaultZone"), &()) } else { Ok(zone) }
    }

    /// The settings of the network an adapter is on.
    fn settings(&self, adapter: &str) -> Result<Settings> {
        let at = |path: &OwnedObjectPath, interface: &str, name: &str| -> Result<OwnedObjectPath> {
            let from = (MANAGER, path.as_str(), "org.freedesktop.DBus.Properties", "Get");
            Ok(self.ask::<_, OwnedValue>(from, &(interface, name))?.try_into()?)
        };
        let from = (MANAGER, "/org/freedesktop/NetworkManager", MANAGER, "GetDeviceByIpIface");
        let device: OwnedObjectPath = self.ask(from, &adapter)?;
        let active = at(&device, "org.freedesktop.NetworkManager.Device", "ActiveConnection")?;
        let network = at(&active, "org.freedesktop.NetworkManager.Connection.Active", "Connection")?;
        let from = (MANAGER, network.as_str(), "org.freedesktop.NetworkManager.Settings.Connection", "GetSettings");
        let mut all: std::collections::HashMap<String, std::collections::HashMap<String, OwnedValue>> = self.ask(from, &())?;
        let mut of = all.remove("connection").context("a network without settings")?;
        let mut text = |name: &str| of.remove(name).and_then(|v| String::try_from(v).ok()).unwrap_or_default();
        Ok(Settings { name: text("id"), id: text("uuid"), zone: text("zone") })
    }
}

struct Settings {
    name: String,
    id: String,
    zone: String,
}

/// A network this computer is on that is not marked as home.
pub struct Unmarked {
    pub name: String,
    id: String,
    adapter: String,
}

pub fn unmarked() -> Option<Unmarked> {
    let zones = Zones::open().ok()?;
    let adapter = net::adapters().into_iter().find(|a| !zones.is_home(a))?;
    let Settings { name, id, .. } = zones.settings(&adapter).ok()?;
    Some(Unmarked { name, id, adapter })
}

impl Unmarked {
    /// Marks it as home, from now on. The desktop asks for a password where the system wants one for this.
    pub fn mark(&self) -> Result<()> {
        nmcli(&["connection", "modify", "uuid", &self.id, "connection.zone", HOME])?;
        // Has the open connection follow its settings, without cutting it; the firewall hears of it a moment later
        let _ = nmcli(&["device", "reapply", &self.adapter]);
        for _ in 0..20 {
            if Zones::open()?.is_home(&self.adapter) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        bail!(Msg::new("home.later"))
    }
}

fn nmcli(args: &[&str]) -> Result<()> {
    let done = Command::new("nmcli").args(args).stdin(Stdio::null()).output().context("nmcli")?;
    if !done.status.success() {
        bail!("{}", String::from_utf8_lossy(&done.stderr).trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(program: &str, args: &[&str]) -> Option<String> {
        let done = Command::new(program).args(args).output().ok().filter(|d| d.status.success())?;
        Some(String::from_utf8_lossy(&done.stdout).trim().to_string())
    }

    fn all_adapters() -> impl Iterator<Item = String> {
        std::fs::read_dir("/sys/class/net").unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned())
    }

    #[test]
    fn it_agrees_with_firewall_cmd() {
        // Nothing to compare where no firewalld runs (a build server)
        let Some(default) = said("firewall-cmd", &["--get-default-zone"]) else { return };
        let zones = Zones::open().unwrap();
        for adapter in all_adapters() {
            let zone = said("firewall-cmd", &[&format!("--get-zone-of-interface={adapter}")]);
            assert_eq!(zones.is_home(&adapter), zone.as_ref().unwrap_or(&default) == HOME, "{adapter}");
        }
    }

    #[test]
    fn it_agrees_with_nmcli_where_there_is_no_firewalld() {
        if said("nmcli", &["-g", "STATE", "general"]).is_none() {
            return;
        }
        let zones = Zones { firewalld: false, ..Zones::open().unwrap() };
        for adapter in all_adapters() {
            let uuid = said("nmcli", &["-g", "GENERAL.CON-UUID", "device", "show", &adapter]).filter(|u| !u.is_empty());
            let zone = uuid.and_then(|u| said("nmcli", &["-g", "connection.zone", "connection", "show", "uuid", &u]));
            assert_eq!(zones.is_home(&adapter), zone.as_deref() == Some(HOME), "{adapter}");
        }
    }
}
