//! System discovery: operating system, hardware, language and keyboard.

use std::path::Path;

use super::{power, screen};
use crate::sys::discover::{OsInfo, Session, SystemProfile};

pub fn profile() -> SystemProfile {
    let kb = read("/proc/meminfo").lines().find_map(|l| l.strip_prefix("MemTotal:")?.split_whitespace().next()?.parse::<f64>().ok());
    let cpuinfo = read("/proc/cpuinfo");
    let cpu = cpuinfo.lines().find_map(|l| l.strip_prefix("model name")?.split_once(':').map(|(_, n)| n.trim().to_string()));
    SystemProfile {
        os: os_info(),
        cpu: cpu.unwrap_or_default(),
        threads: std::thread::available_parallelism().map_or(0, |n| n.get()),
        memory_gb: (kb.unwrap_or_default() / 1024.0 / 1024.0 * 10.0).round() / 10.0,
        monitors: Vec::new(),
        virtual_screen: screen::virtual_screen(),
        ui_language: ui_language(),
        locale: locale(&["LC_ALL", "LC_TIME", "LANG"]),
        keyboard_layout: value_of(&read("/etc/vconsole.conf"), "XKBLAYOUT").unwrap_or_default(),
        default_browser: default_browser(),
        session: Session { lock: power::lock_state(), remote: power::is_remote_session() },
    }
}

fn read(path: impl AsRef<Path>) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// `KEY=value` or `KEY="value"` in one of the system's own files.
fn value_of(text: &str, key: &str) -> Option<String> {
    let v = text.lines().find_map(|l| l.trim().strip_prefix(key)?.strip_prefix('='))?;
    let v = v.trim().trim_matches(['"', '\'']);
    (!v.is_empty()).then(|| v.to_string())
}

fn os_info() -> OsInfo {
    let release = read("/etc/os-release");
    OsInfo {
        name: value_of(&release, "NAME").unwrap_or_else(|| "Linux".into()),
        // Empty where there are no versions, as on a system that is updated as it goes
        version: value_of(&release, "VERSION_ID").unwrap_or_default(),
        build: read("/proc/sys/kernel/osrelease").trim().to_string(),
        arch: std::env::consts::ARCH,
    }
}

/// The language of the desktop, "tr-TR".
pub fn ui_language() -> String {
    locale(&["LC_ALL", "LC_MESSAGES", "LANG"])
}

/// The first of these variables that is set, or what the system was set up with: the service has no variables of
/// a person's.
fn locale(vars: &[&str]) -> String {
    let set = vars.iter().find_map(|v| std::env::var(v).ok().filter(|v| !v.is_empty()));
    tag(&set.or_else(|| value_of(&read("/etc/locale.conf"), "LANG")).unwrap_or_default())
}

/// "tr_TR.UTF-8" as "tr-TR"; the language programs have without any being chosen is no language at all.
fn tag(locale: &str) -> String {
    match locale.split(['.', '@']).next().unwrap_or_default() {
        "C" | "POSIX" => String::new(),
        name => name.replace('_', "-"),
    }
}

/// The program web pages open with, as the desktop has it written down ("google-chrome.desktop").
fn default_browser() -> Option<String> {
    let config = std::env::var_os("XDG_CONFIG_HOME").map(Into::into).or_else(|| Some(std::env::home_dir()?.join(".config")))?;
    let list = read(config.join("mimeapps.list"));
    value_of(&list, "x-scheme-handler/https").map(|v| v.trim_end_matches(';').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_out_of_the_systems_own_files() {
        let text = "NAME=\"Arch Linux\"\nID=arch\nVERSION_ID=\n# XKBLAYOUT=us\nXKBLAYOUT=tr\n";
        assert_eq!(value_of(text, "NAME").as_deref(), Some("Arch Linux"));
        assert_eq!(value_of(text, "XKBLAYOUT").as_deref(), Some("tr"));
        assert_eq!(value_of(text, "VERSION_ID"), None);
        assert_eq!(value_of(text, "VERSION"), None);
    }

    #[test]
    fn a_locale_as_a_language() {
        assert_eq!(tag("tr_TR.UTF-8"), "tr-TR");
        assert_eq!(tag("ca_ES@valencia"), "ca-ES");
        assert_eq!(tag("en"), "en");
        assert_eq!(tag("C.UTF-8"), "");
        assert_eq!(tag(""), "");
    }

    #[test]
    fn this_computer_is_described() {
        let p = profile();
        assert!(!p.os.name.is_empty() && !p.os.build.is_empty());
        assert!(p.threads > 0 && p.memory_gb > 0.0, "{p:?}");
    }
}
