//! A named pipe: the way between the window on this computer and the running StrCu (ipc). Local clients only,
//! and the name is claimed first, so nothing started later can pose as StrCu.

use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::{
    ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL, LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_SHARE_MODE, FlushFileBuffers, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, WaitNamedPipeW,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::core::HSTRING;

use super::token::{SYSTEM, own_session, own_sid, sid_string};

/// Each end's buffer: a status with its events fits in one go.
const BUFFER: u32 = 64 * 1024;

/// How long the window waits while another client is being taken on.
const BUSY_WAIT: Duration = Duration::from_secs(3);

/// `\\.\pipe\<name>`.
pub fn place(name: &str) -> String {
    format!(r"\\.\pipe\{name}")
}

/// One end of a connection, held as a file and closed when dropped.
pub struct Stream(File);

impl Read for &Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        (&self.0).read(buf)
    }
}

impl Write for &Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        (&self.0).write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        (&self.0).flush()
    }
}

impl Stream {
    fn of(h: HANDLE) -> Stream {
        Stream(unsafe { File::from_raw_handle(h.0) })
    }

    /// For what only a pipe can do: connect, flush, disconnect, tell who is there.
    fn raw(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    /// The asking end.
    pub fn connect(name: &str) -> Result<Stream> {
        let wide = HSTRING::from(name);
        let until = Instant::now() + BUSY_WAIT;
        loop {
            match unsafe {
                CreateFileW(
                    &wide,
                    (GENERIC_READ | GENERIC_WRITE).0,
                    FILE_SHARE_MODE::default(),
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            } {
                Ok(h) => return Ok(Stream::of(h)),
                // Another client is being taken on; its thread frees the instance in a moment
                Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() && Instant::now() < until => unsafe {
                    let _ = WaitNamedPipeW(&wide, 200);
                },
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Whose the other end is: who made this pipe.
    pub fn owner(&self) -> Result<String> {
        unsafe {
            let mut owner = PSID::default();
            let mut sd = PSECURITY_DESCRIPTOR::default();
            GetSecurityInfo(self.raw(), SE_KERNEL_OBJECT, OWNER_SECURITY_INFORMATION, Some(&mut owner), None, None, None, Some(&mut sd))
                .ok()?;
            let s = sid_string(owner);
            let _ = LocalFree(Some(HLOCAL(sd.0)));
            s.context("the owner could not be read")
        }
    }

    /// The access list says who may open the pipe; this says from where. Only the session on the physical
    /// screen counts, so a second user over a remote desktop cannot drive this screen.
    pub fn allowed(&self) -> Result<()> {
        let mut pid = 0u32;
        unsafe { GetNamedPipeClientProcessId(self.raw(), &mut pid) }.context("who is asking")?;
        let mut session = u32::MAX;
        unsafe { ProcessIdToSessionId(pid, &mut session) }.context("which session is asking")?;
        if session != super::service::console_session() && session != own_session() {
            bail!("session {session} is not the one at the screen");
        }
        Ok(())
    }

    /// The last answer reaches the client before it is let go.
    pub fn finish(&self) {
        unsafe {
            let _ = FlushFileBuffers(self.raw());
            let _ = DisconnectNamedPipe(self.raw());
        }
    }
}

/// The listening end.
pub struct Listener {
    name: String,
    sddl: HSTRING,
    /// The instance waiting for the next client; None when it could not be made, until the next round
    next: Option<Stream>,
}

impl Listener {
    /// Claims the name, and fails when something else holds it.
    pub fn open(name: &str) -> Result<Listener> {
        let sddl = HSTRING::from(acl());
        let next = instance(name, &sddl, true)?;
        Ok(Listener { name: name.to_string(), sddl, next: Some(next) })
    }

    /// Waits for a client. None when this round came to nothing: the caller goes round again, and `say` hears of
    /// any trouble on the way.
    pub fn accept(&mut self, say: &mut dyn FnMut(anyhow::Error)) -> Option<Stream> {
        let client = match self.next.take() {
            Some(client) => client,
            None => match instance(&self.name, &self.sddl, false) {
                Ok(client) => client,
                Err(e) => {
                    say(e.context("listening for the window"));
                    std::thread::sleep(Duration::from_secs(1));
                    return None;
                }
            },
        };
        // The next instance is listening before this client is served, so another window finds the pipe; one
        // that cannot be made now is made on the next round
        match instance(&self.name, &self.sddl, false) {
            Ok(next) => self.next = Some(next),
            Err(e) => say(e.context("listening for the next window")),
        }
        match unsafe { ConnectNamedPipe(client.raw(), None) } {
            Ok(()) => Some(client),
            Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => Some(client),
            // A window that came and went before it was taken on: nothing to serve
            Err(e) if e.code() == ERROR_NO_DATA.to_hresult() => {
                unsafe {
                    let _ = DisconnectNamedPipe(client.raw());
                }
                None
            }
            Err(e) => {
                say(anyhow::Error::from(e).context("waiting for the window"));
                std::thread::sleep(Duration::from_millis(100));
                None
            }
        }
    }
}

/// Who may open the pipe: the system, whoever is signed in here, and StrCu's own account. No owner is
/// named: a normal user may not hand ownership to the system (error 1307).
fn acl() -> String {
    let mut sddl = "D:(A;;GA;;;SY)(A;;GRGW;;;IU)".to_string();
    if let Some(sid) = own_sid().filter(|s| s != SYSTEM) {
        sddl.push_str(&format!("(A;;GA;;;{sid})"));
    }
    sddl
}

/// One listening instance of the pipe. `first` claims the name and fails if it is taken.
fn instance(name: &str, sddl: &HSTRING, first: bool) -> Result<Stream> {
    let mut open = PIPE_ACCESS_DUPLEX;
    if first {
        open |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl, SDDL_REVISION_1, &mut sd, None)?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let h = CreateNamedPipeW(
            &HSTRING::from(name),
            open,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            BUFFER,
            BUFFER,
            0,
            Some(&sa),
        );
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        if h.is_invalid() {
            bail!("{}", std::io::Error::last_os_error());
        }
        Ok(Stream::of(h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_on_this_computer() {
        // Two backslashes, a dot and one more; Windows opens nothing else as a pipe
        assert_eq!(place("StrCu").replace('\\', "/"), "//./pipe/StrCu");
    }

    #[test]
    fn the_access_list_holds_the_system_and_whoever_is_signed_in() {
        let sddl = acl();
        assert!(sddl.starts_with("D:"), "{sddl}");
        assert!(sddl.contains("(A;;GA;;;SY)"), "{sddl}");
        assert!(sddl.contains(";IU)"), "{sddl}");
        // And our own account, unless we are the system already
        if let Some(sid) = own_sid().filter(|s| s != SYSTEM) {
            assert!(sddl.contains(&sid), "{sddl}");
        }
    }
}
