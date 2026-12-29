//! The computer's network addresses, and who opened a connection from this computer.

use std::ffi::CStr;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;

use super::networks::Zones;
use crate::sys::net::{Client, HomeAddr};

/// Private IPv4 addresses of connected adapters, and whether the network is marked as home.
pub fn home_addrs() -> Vec<HomeAddr> {
    let found = addrs();
    let zones = if found.is_empty() { None } else { Zones::open().ok() };
    let home = |adapter: &str| zones.as_ref().is_some_and(|z| z.is_home(adapter));
    found.into_iter().map(|(ip, adapter)| HomeAddr { ip, private: home(&adapter) }).collect()
}

/// The adapters with such an address.
pub fn adapters() -> Vec<String> {
    addrs().into_iter().map(|(_, adapter)| adapter).collect()
}

/// This computer's name, which the home network may know it by.
pub fn computer_name() -> String {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    name.trim().split('.').next().unwrap_or_default().to_string()
}

/// The private IPv4 addresses, each with its adapter.
fn addrs() -> Vec<(Ipv4Addr, String)> {
    let mut out: Vec<(Ipv4Addr, String)> = Vec::new();
    // SAFETY: the list is read before it is freed, and an address is read only as the family it says it is
    unsafe {
        let mut first = std::ptr::null_mut();
        if libc::getifaddrs(&mut first) != 0 {
            return out;
        }
        let mut at = first;
        while let Some(a) = at.as_ref() {
            at = a.ifa_next;
            let up = a.ifa_flags & libc::IFF_RUNNING as u32 != 0;
            if !up || a.ifa_addr.is_null() || i32::from((*a.ifa_addr).sa_family) != libc::AF_INET {
                continue;
            }
            let ip = Ipv4Addr::from(u32::from_be((*a.ifa_addr.cast::<libc::sockaddr_in>()).sin_addr.s_addr));
            // A cable or a radio has a device behind it; a bridge for containers or a VPN does not
            let name = CStr::from_ptr(a.ifa_name).to_string_lossy();
            let real = std::path::Path::new("/sys/class/net").join(&*name).join("device").exists();
            if real && ip.is_private() && !out.iter().any(|(known, _)| *known == ip) {
                out.push((ip, name.into_owned()));
            }
        }
        libc::freeifaddrs(first);
    }
    out
}

/// A port that somebody listens on cannot be taken here, not on a narrower address either. What has to be asked for is
/// the other way round: without it StrCu could not start again for a minute, as long as the kernel remembers the
/// connections of the one before. Set before binding.
pub fn exclusive(s: &impl AsFd) -> std::io::Result<()> {
    Ok(rustix::net::sockopt::set_socket_reuseaddr(s, true)?)
}

/// The program that opened a connection from `peer` to this computer's `server` address.
pub fn client(peer: SocketAddr, server: SocketAddr) -> Option<Client> {
    let table = match peer.is_ipv4() {
        true => "/proc/net/tcp",
        false => "/proc/net/tcp6",
    };
    let (uid, inode) = owner_in(&std::fs::read_to_string(table).ok()?, peer, server)?;
    let ours = uid == super::service::console_session() || !super::token::as_computer() && uid == super::token::own_session();
    Some(Client { pid: holder(inode), same_session: ours })
}

/// The user and the socket of a connection in the kernel's table. The client's side of it: its own address is the
/// peer, its remote end is the server.
fn owner_in(table: &str, peer: SocketAddr, server: SocketAddr) -> Option<(u32, u64)> {
    let (peer, server) = (written(peer), written(server));
    table.lines().skip(1).find_map(|line| {
        let f: Vec<&str> = line.split_whitespace().collect();
        let theirs = f.get(1) == Some(&peer.as_str()) && f.get(2) == Some(&server.as_str());
        // A connection already closed at their end has no owner any more
        let inode = f.get(9)?.parse().ok().filter(|i| *i != 0)?;
        theirs.then_some((f.get(7)?.parse().ok()?, inode))
    })
}

/// An address the way the kernel's table has it: each four bytes as one number of this computer's, in hex.
fn written(a: SocketAddr) -> String {
    let bytes = match a.ip() {
        IpAddr::V4(v4) => v4.octets().to_vec(),
        IpAddr::V6(v6) => v6.octets().to_vec(),
    };
    let ip: String =
        bytes.chunks_exact(4).map(|w| format!("{:08X}", u32::from_ne_bytes(w.try_into().expect("four bytes")))).collect();
    format!("{ip}:{:04X}", a.port())
}

/// Which process holds a socket. Only our own account's can be looked into, which is what cloudflared runs as.
fn holder(inode: u64) -> Option<u32> {
    let mine = rustix::process::getuid().as_raw();
    let want = format!("socket:[{inode}]");
    std::fs::read_dir("/proc").ok()?.flatten().find_map(|e| {
        let pid = e.file_name().to_str()?.parse().ok()?;
        if e.metadata().ok()?.uid() != mine {
            return None;
        }
        let mut open = std::fs::read_dir(e.path().join("fd")).ok()?.flatten();
        open.any(|f| std::fs::read_link(f.path()).is_ok_and(|l| l.as_os_str() == want.as_str())).then_some(pid)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Listens the way the panel does.
    fn listen(addr: &str) -> std::io::Result<std::net::TcpListener> {
        use rustix::net::{AddressFamily, SocketFlags, SocketType, bind, listen, socket_with};
        // Not for the programs other tests start meanwhile: the port would be theirs too, for as long as they run
        let s = socket_with(AddressFamily::INET, SocketType::STREAM, SocketFlags::CLOEXEC, None)?;
        exclusive(&s)?;
        bind(&s, &addr.parse::<SocketAddr>().unwrap())?;
        listen(&s, 16)?;
        Ok(s.into())
    }

    #[test]
    fn the_port_is_free_again_at_once_but_never_shared() {
        let first = listen("127.0.0.1:0").unwrap();
        let addr = first.local_addr().unwrap();
        let everywhere = format!("0.0.0.0:{}", addr.port());
        assert_eq!(listen(&everywhere).unwrap_err().kind(), std::io::ErrorKind::AddrInUse);
        // Closed from the panel's side first, which is the side that has to remember it
        let guest = std::net::TcpStream::connect(addr).unwrap();
        drop(first.accept().unwrap());
        drop(guest);
        drop(first);
        // Programs that other tests start hold it for the instant between the fork and their own beginning, so it is asked
        // for a little longer than once; what the kernel remembers of a connection would keep it for a minute
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let again = loop {
            match listen(&everywhere) {
                Ok(l) => break l,
                Err(e) if std::time::Instant::now() > until => panic!("{e}"),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        };
        // Not on a narrower address either, where it would get this computer's own connections
        assert_eq!(listen(&addr.to_string()).unwrap_err().kind(), std::io::ErrorKind::AddrInUse);
        drop(again);
    }

    #[test]
    fn a_connection_in_the_kernels_table() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
            0: 0100007F:223D 00000000:0000 0A 00000000:00000000 00:00000000 00000000   965        0 11 1 0 100 0 0 10 0\n\
            1: 0100007F:223D 0100007F:C350 01 00000000:00000000 00:00000000 00000000   965        0 12 1 0 20 4 30 10 -1\n\
            2: 0100007F:C350 0100007F:223D 01 00000000:00000000 00:00000000 00000000  1000        0 13 1 0 20 4 30 10 -1\n\
            3: 0100007F:C351 0100007F:223D 06 00000000:00000000 03:00000000 00000000     0        0 0 3 0\n";
        let at = |peer: &str| owner_in(table, peer.parse().unwrap(), "127.0.0.1:8765".parse().unwrap());
        // The client's side, not the panel's own
        assert_eq!(at("127.0.0.1:50000"), Some((1000, 13)));
        // Closed at their end: nobody's any more
        assert_eq!(at("127.0.0.1:50001"), None);
        assert_eq!(at("127.0.0.1:50002"), None);
    }
}
