//! StrCu's two fixed ports, set aside for it in Windows: the panel's and cloudflared's.
//!
//! Windows lends programs ports from its dynamic range, and Hyper-V, WSL and Docker take blocks of 100 from that
//! range as the computer starts. The range normally begins at 49152, far above StrCu's ports. On a computer where
//! it begins at 1024 (an old `MaxUserPort` setting still does that) such a block can land on the panel's port or
//! on cloudflared's, and nothing can listen there until the next restart. A port an administrator has excluded is
//! never lent or taken that way, and a program may still listen on it, so the service excludes both as it starts.
//! The uninstaller takes them out again.

use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::i18n::Msg;

/// What `keep` found.
#[derive(Debug, PartialEq)]
pub enum Kept {
    /// Excluded already: by an earlier start, or by an administrator
    Already,
    /// Excluded now
    Now,
}

/// A range Windows keeps out of the ports it lends, as `netsh int ipv4 show excludedportrange` lists them.
#[derive(Debug, PartialEq)]
struct Range {
    start: u16,
    end: u16,
    /// Excluded by an administrator (marked `*`). The others are held by Windows itself, Hyper-V's blocks
    /// among them, and nothing may listen on those.
    administered: bool,
}

/// Lines of two numbers, then `*` for an administrator's; the headings around them are in Windows' language.
fn parse(text: &str) -> Vec<Range> {
    text.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let start = words.next()?.parse().ok()?;
            let end = words.next()?.parse().ok()?;
            Some(Range { start, end, administered: words.next() == Some("*") })
        })
        .collect()
}

/// Does `port` still have to be excluded, given the ranges excluded now? An error while Windows holds it.
fn needed(port: u16, ranges: &[Range]) -> Result<bool> {
    match ranges.iter().find(|r| (r.start..=r.end).contains(&port)) {
        None => Ok(true),
        Some(r) if r.administered => Ok(false),
        Some(r) => bail!(Msg::new("err.port_held").with("from", r.start).with("to", r.end)),
    }
}

/// netsh from the system folder, never from whatever PATH says; whether it succeeded, and what it said, line by
/// line as it said it (`in_a_line` for a message).
pub(super) fn netsh(args: &[&str]) -> Result<(bool, String)> {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    let out = Command::new(format!(r"{windir}\System32\netsh.exe")).args(args).output().context("could not run netsh.exe")?;
    Ok((out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned()))
}

/// What netsh said, for a message that has to fit in one line.
pub(super) fn in_a_line(said: &str) -> String {
    said.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Has Windows exclude `port` from the ports it lends, for good. Needs an administrator, which the service is,
/// and a port nobody listens on: the service does it before it starts the panel.
pub fn keep(port: u16) -> Result<Kept> {
    let (_, list) = netsh(&["int", "ipv4", "show", "excludedportrange", "protocol=tcp"])?;
    if !needed(port, &parse(&list))? {
        return Ok(Kept::Already);
    }
    let start = format!("startport={port}");
    let (ok, said) =
        netsh(&["int", "ipv4", "add", "excludedportrange", "protocol=tcp", &start, "numberofports=1", "store=persistent"])?;
    if !ok {
        bail!(Msg::new("err.port_keep").with("msg", in_a_line(&said)));
    }
    Ok(Kept::Now)
}

/// Gives back a port the panel has left; the uninstaller only knows the one in the settings.
pub fn give_back(port: u16) -> Result<()> {
    let start = format!("startport={port}");
    let (ok, said) =
        netsh(&["int", "ipv4", "delete", "excludedportrange", "protocol=tcp", &start, "numberofports=1", "store=persistent"])?;
    if !ok {
        bail!(Msg::new("err.port_keep").with("msg", in_a_line(&said)));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What this laptop listed on 2026-12-11, after a restart that had cost it the tunnel
    const LISTED: &str = "
Protocol tcp Port Exclusion Ranges

Start Port    End Port
----------    --------
      1052        1151
      8085        8184
      8766        8865
     13262       13361
     50000       50059     *

* - Administered port exclusions.
";

    #[test]
    fn reads_what_netsh_lists() {
        let ranges = parse(LISTED);
        assert_eq!(ranges.len(), 5, "{ranges:?}");
        assert_eq!(ranges[1], Range { start: 8085, end: 8184, administered: false });
        assert_eq!(ranges[4], Range { start: 50000, end: 50059, administered: true });
        // The headings in another language read as nothing, as do no ranges at all
        assert!(parse("Protokol tcp Bağlantı Noktası Dışlama Aralıkları\n\nBaşlangıç Bitiş\n---- ----\n").is_empty());
    }

    #[test]
    fn what_windows_excludes_now_is_read() {
        // Asked as `keep` asks it: every Windows excludes something (5357 at the least), or says only its headings
        let (ok, said) = netsh(&["int", "ipv4", "show", "excludedportrange", "protocol=tcp"]).unwrap();
        let rows = said.lines().filter(|l| l.trim_start().starts_with(|c: char| c.is_ascii_digit())).count();
        assert!(ok && said.lines().count() > 3, "{said}");
        assert_eq!(parse(&said).len(), rows, "{said}");
    }

    #[test]
    fn a_port_set_aside_once_is_found_set_aside() {
        // Only an administrator may: tried on the build server, whose tests run as one
        if !crate::sys::token::elevated() {
            assert!(std::env::var_os("CI").is_none(), "the build server is where this has to be tried");
            return;
        }
        // A port nothing uses: free just now
        let port = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
        let first = keep(port);
        let again = keep(port);
        let gone = give_back(port);
        let after = keep(port);
        let _ = give_back(port);
        assert_eq!(first.unwrap(), Kept::Now);
        assert_eq!(again.unwrap(), Kept::Already, "the second start of StrCu has nothing to add, and nothing to say");
        gone.unwrap();
        assert_eq!(after.unwrap(), Kept::Now, "given back, it can be set aside again");
    }

    #[test]
    fn a_port_is_added_kept_or_waited_for() {
        let ranges = parse(LISTED);
        // Free: it is added
        assert!(needed(8765, &ranges).unwrap());
        assert!(needed(9000, &[]).unwrap());
        // An administrator's already, even inside a wider range: nothing to do
        assert!(!needed(50030, &ranges).unwrap());
        assert!(!needed(50000, &ranges).unwrap());
        // Held by Windows: neither StrCu nor an exclusion can have it until Windows lets go
        for port in [8092, 8085, 8184] {
            let e = needed(port, &ranges).unwrap_err();
            assert_eq!(crate::i18n::from_error(&e), Msg::new("err.port_held").with("from", 8085u16).with("to", 8184u16));
        }
    }
}
