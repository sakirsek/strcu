//! The computer's network, as every system's part sees it: its home network addresses, which program opened a
//! connection to the panel, and a port kept to the panel alone.

use std::net::{IpAddr, Ipv4Addr};

pub use super::os::net::*;

/// An address of this computer on a home network.
#[derive(Clone, Debug, PartialEq)]
pub struct HomeAddr {
    pub ip: Ipv4Addr,
    /// Windows counts the network as private (or a work domain); false on a public network (café, hotel)
    pub private: bool,
}

/// Addresses on networks Windows counts as private: where home network access is allowed.
pub fn private_ipv4() -> Vec<Ipv4Addr> {
    home_addrs().into_iter().filter(|a| a.private).map(|a| a.ip).collect()
}

/// Is the address one a home network uses (192.168.x, 10.x, 172.16-31.x)?
pub fn is_home_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private(),
        IpAddr::V6(v6) => v6.to_ipv4_mapped().is_some_and(|v4| v4.is_private()),
    }
}

/// The program on this computer that opened a connection to the panel.
#[derive(Clone, Copy, Debug)]
pub struct Client {
    /// None when it is another account's, which may not be looked into everywhere
    pub pid: Option<u32>,
    /// Runs in the session StrCu serves (the same user at this screen)
    pub same_session: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_ranges() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert!(is_home_ip(ip("192.168.1.50")) && is_home_ip(ip("10.0.0.7")) && is_home_ip(ip("172.20.1.1")));
        assert!(!is_home_ip(ip("100.101.102.103")) && !is_home_ip(ip("8.8.8.8")) && !is_home_ip(ip("172.32.0.1")));
        assert!(is_home_ip(ip("::ffff:192.168.1.50")) && !is_home_ip(ip("fe80::1")));
    }

    /// A real connection on this computer: the table finds our own process as its client.
    #[test]
    fn finds_the_client_process() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let conn = std::net::TcpStream::connect(server.local_addr().unwrap()).unwrap();
        let (_served, peer) = server.accept().unwrap();
        assert_eq!(peer, conn.local_addr().unwrap());
        let found = client(peer, server.local_addr().unwrap()).unwrap();
        assert_eq!(found.pid, Some(std::process::id()));
        assert!(found.same_session);
    }
}
