//! The panel's way through the Windows firewall: one rule, for StrCu's own program, on private networks. The
//! installer makes it for the port in the settings, since nobody is asked about a service; when the port is
//! changed afterwards the rule has to follow, or the home network cannot reach the panel any more.

use std::path::Path;

use anyhow::{Result, bail};

use super::ports::{in_a_line, netsh};
use crate::i18n::Msg;

/// Points StrCu's rule at `port`, or makes it as install.ps1 does if there is none. Needs an administrator,
/// which the service is.
pub fn open(port: u16) -> Result<()> {
    open_as(crate::brand::NAME, &std::env::current_exe()?, port)
}

fn open_as(rule: &str, program: &Path, port: u16) -> Result<()> {
    let (name, port) = (format!("name={rule}"), format!("localport={port}"));
    // Changed rather than made again, so what somebody set on it themselves stays
    let (changed, _) = netsh(&["advfirewall", "firewall", "set", "rule", &name, "dir=in", "protocol=tcp", "new", &port])?;
    if changed {
        return Ok(());
    }
    let program = format!("program={}", program.display());
    let rest = ["dir=in", "action=allow", "protocol=TCP", &port, "profile=private", &program];
    let (made, said) = netsh(&[&["advfirewall", "firewall", "add", "rule", &name][..], &rest[..]].concat())?;
    if !made {
        bail!(Msg::new("err.port_keep").with("msg", in_a_line(&said)));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rule_follows_the_port() {
        // Only an administrator may change the firewall: tried on the build server, whose tests run as one
        if !crate::sys::token::elevated() {
            assert!(std::env::var_os("CI").is_none(), "the build server is where this has to be tried");
            return;
        }
        // A rule of the test's own, for a program that is not there
        let rule = format!("StrCu test {}", std::process::id());
        let program = Path::new(r"C:\Program Files\StrCu test\strcu.exe");
        let name = format!("name={rule}");
        let shown = || netsh(&["advfirewall", "firewall", "show", "rule", &name, "verbose"]).unwrap();
        let made = open_as(&rule, program, 50123).map(|()| shown());
        let moved = open_as(&rule, program, 50124).map(|()| shown());
        let _ = netsh(&["advfirewall", "firewall", "delete", "rule", &name]);
        let ((_, first), (_, then)) = (made.unwrap(), moved.unwrap());
        assert!(first.contains("50123") && first.contains(r"C:\Program Files\StrCu test\strcu.exe"), "{first}");
        assert!(then.contains("50124") && !then.contains("50123"), "{then}");
        assert_eq!(then.matches(&rule).count(), 1, "changed, not added beside the first: {then}");
        assert!(!shown().0, "the test's rule is gone again");
    }
}
