//! Who a process is. An account is its user number, written out ("0" for root).

use std::ffi::{CStr, CString};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result};
use rustix::process::{geteuid, getuid};

const ROOT: &str = "0";

/// An account as the computer has it written down.
#[derive(Clone, Debug)]
pub struct Account {
    pub uid: u32,
    pub gid: u32,
    pub name: String,
    pub home: PathBuf,
    pub shell: String,
}

impl Account {
    pub fn by_uid(uid: u32) -> Option<Account> {
        // SAFETY: see `entry`
        entry(|e, buf, len, found| unsafe { libc::getpwuid_r(uid, e, buf, len, found) })
    }

    pub fn by_name(name: &str) -> Option<Account> {
        let name = CString::new(name).ok()?;
        // SAFETY: see `entry`
        entry(|e, buf, len, found| unsafe { libc::getpwnam_r(name.as_ptr(), e, buf, len, found) })
    }

    /// The program will run as this account, with its groups and nobody else's. Only root can give one away; for our own
    /// account there is nothing to do.
    pub fn give(&self, cmd: &mut Command) -> Result<()> {
        if !geteuid().is_root() {
            anyhow::ensure!(geteuid().as_raw() == self.uid, "only root starts programs for {}", self.name);
            return Ok(());
        }
        let (uid, gid, groups) = (self.uid, self.gid, self.groups()?);
        let check = |r: i32| if r == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) };
        // SAFETY: only system calls between fork and exec; the list of groups was read before
        unsafe {
            cmd.pre_exec(move || {
                check(libc::setgroups(groups.len(), groups.as_ptr()))?;
                check(libc::setgid(gid))?;
                check(libc::setuid(uid))
            });
        }
        Ok(())
    }

    fn groups(&self) -> Result<Vec<libc::gid_t>> {
        let name = CString::new(self.name.as_str())?;
        let mut n = 64;
        loop {
            let mut groups = vec![0; n as usize];
            let room = n;
            // SAFETY: the list is as long as it says, and `n` comes back as how many there are
            if unsafe { libc::getgrouplist(name.as_ptr(), self.gid, groups.as_mut_ptr(), &mut n) } >= 0 {
                groups.truncate(n as usize);
                return Ok(groups);
            }
            anyhow::ensure!(n > room, "the groups of {}", self.name);
        }
    }
}

/// `getpw*_r` fills the structure and the buffer it is given; what the structure points to is copied before either goes.
fn entry(ask: impl FnOnce(*mut libc::passwd, *mut libc::c_char, usize, *mut *mut libc::passwd) -> i32) -> Option<Account> {
    // SAFETY: a structure of numbers and pointers may be all zero
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0; 16 << 10];
    let mut found = std::ptr::null_mut();
    ask(&mut entry, buf.as_mut_ptr(), buf.len(), &mut found);
    if found.is_null() {
        return None;
    }
    // SAFETY: found, so its texts are there, in `buf`
    let text = |p: *const libc::c_char| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    Some(Account {
        uid: entry.pw_uid,
        gid: entry.pw_gid,
        name: text(entry.pw_name),
        home: text(entry.pw_dir).into(),
        shell: text(entry.pw_shell),
    })
}

/// StrCu's own account, which the service runs the panel under; None where StrCu is not installed.
pub fn of_strcu() -> Option<Account> {
    // A person of that name is not it: those have numbers from 1000 on
    Account::by_name(&crate::brand::KEY.to_lowercase()).filter(|a| a.uid < 1000)
}

/// The account the settings folder is given to: the panel's, which reads and writes it.
pub fn computer() -> String {
    of_strcu().map_or(ROOT.into(), |a| a.uid.to_string())
}

/// The accounts whose files and sockets may be StrCu's own: nobody else can give what they make to either.
pub fn trusted() -> Vec<String> {
    let mut all = vec![ROOT.to_string()];
    all.extend(of_strcu().map(|a| a.uid.to_string()));
    all
}

/// Running for the computer (the service, and the panel under StrCu's own account) rather than as the person who
/// started StrCu.
pub fn as_computer() -> bool {
    let me = geteuid();
    me.is_root() || of_strcu().is_some_and(|a| a.uid == me.as_raw())
}

/// This process's own account.
pub fn own_sid() -> Option<String> {
    Some(getuid().as_raw().to_string())
}

/// Whose session this is: the user's number, as one user has one session at the screen.
pub fn own_session() -> u32 {
    getuid().as_raw()
}

/// Is this process running as administrator?
pub fn elevated() -> bool {
    geteuid().is_root()
}

/// The account's name.
pub fn user_name() -> Result<String> {
    Account::by_uid(getuid().as_raw()).map(|a| a.name).context("the account name")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_is_found_by_its_number_and_its_name() {
        let me = Account::by_uid(own_session()).unwrap();
        assert_eq!(Account::by_name(&me.name).unwrap().uid, me.uid);
        assert!(me.groups().unwrap().contains(&me.gid));
        assert_eq!(Account::by_uid(0).unwrap().name, "root");
        assert!(Account::by_name("strcu-no-such-account").is_none());
        // A program of our own is started as we are; one for somebody else is not started at all
        if !geteuid().is_root() {
            assert!(me.give(&mut Command::new("true")).is_ok());
            assert!(Account::by_uid(0).unwrap().give(&mut Command::new("true")).is_err());
        }
    }
}
