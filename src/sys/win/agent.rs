//! The agent's process on Windows (agent/): started with the signed-in user's token and only the handles it is
//! given, stopped, and the files it opens brought over.

use std::fs::File;
use std::io::{StdinLock, StdoutLock, Write};
use std::os::windows::io::{FromRawHandle, IntoRawHandle};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::{
    CloseHandle, DUPLICATE_CLOSE_SOURCE, DUPLICATE_SAME_ACCESS, DuplicateHandle, GENERIC_WRITE, HANDLE,
    HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation, WAIT_OBJECT_0,
};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::RemoteDesktop::WTSQueryUserToken;
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
    TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};
use windows::core::{HSTRING, PWSTR};

use crate::i18n::Msg;

/// Held while the agent, or anything else the worker starts, is being started: the agent's pipe ends are
/// inheritable until it has them, and a cloudflared started then (std's `Command` hands on every inheritable
/// handle) would hold the agent's answers open for as long as the tunnel runs.
pub(super) static STARTING: Mutex<()> = Mutex::new(());

/// The only handles a new process may take with it. Without it, a process started with inheritance takes
/// every inheritable handle we hold at that moment, another thread's among them.
struct OnlyThese {
    /// Windows reads the handles from here until the list is deleted, so they are kept beside it
    handles: Box<[HANDLE]>,
    /// The list itself, in memory aligned for the pointers in it
    _room: Vec<usize>,
    list: LPPROC_THREAD_ATTRIBUTE_LIST,
}

impl OnlyThese {
    fn new(handles: &[HANDLE]) -> windows::core::Result<OnlyThese> {
        let mut size = 0usize;
        // Asked for its size first, which fails by design
        let _ = unsafe { InitializeProcThreadAttributeList(None, 1, None, &mut size) };
        let mut room = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(room.as_mut_ptr().cast());
        unsafe { InitializeProcThreadAttributeList(Some(list), 1, None, &mut size)? };
        let only = OnlyThese { handles: handles.into(), _room: room, list };
        unsafe {
            UpdateProcThreadAttribute(
                only.list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                Some(only.handles.as_ptr().cast()),
                size_of_val(&*only.handles),
                None,
                None,
            )?;
        }
        Ok(only)
    }
}

impl Drop for OnlyThese {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.list) };
    }
}

/// A process we may stop and ask whether it still runs.
pub struct Process(HANDLE);

// A process handle may be used from any thread
unsafe impl Send for Process {}

impl Process {
    pub fn has_stopped(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }

    pub fn terminate(&self) {
        let _ = unsafe { TerminateProcess(self.0, 1) };
    }

    /// Another hold on the same process.
    pub fn again(&self) -> Result<Process> {
        let mut own = HANDLE::default();
        unsafe {
            DuplicateHandle(GetCurrentProcess(), self.0, GetCurrentProcess(), &mut own, 0, false, DUPLICATE_SAME_ACCESS)?
        };
        Ok(Process(own))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Starts `strcu agent` in `session` with the signed-in user's token: the process, the way to send it jobs and
/// the way its answers come back. Fails with `err.no_user` on the sign-in screen.
pub fn start(session: u32) -> Result<(Process, File, File)> {
    let exe = std::env::current_exe()?;
    let mut cmd: Vec<u16> = format!("\"{}\" agent\0", exe.display()).encode_utf16().collect();
    let mut desktop: Vec<u16> = "winsta0\\default\0".encode_utf16().collect();
    unsafe {
        let mut token = HANDLE::default();
        // The one failure that is no fault at all: the sign-in screen (app.rs `keep_agent` keeps quiet)
        WTSQueryUserToken(session, &mut token).context(Msg::new("err.no_user"))?;
        let started = (|| {
            // Until the agent has its ends and ours are closed, they are inheritable (see `STARTING`)
            let _starting = STARTING.lock().unwrap();
            let sa = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: std::ptr::null_mut(),
                bInheritHandle: true.into(),
            };
            // Jobs on its stdin, answers on its stdout. Our ends are ours alone: one the agent inherited
            // would outlive it in any child it started.
            let (mut jobs_read, mut jobs_write) = (HANDLE::default(), HANDLE::default());
            CreatePipe(&mut jobs_read, &mut jobs_write, Some(&sa), 0)?;
            let (mut answers_read, mut answers_write) = (HANDLE::default(), HANDLE::default());
            CreatePipe(&mut answers_read, &mut answers_write, Some(&sa), 0)?;
            SetHandleInformation(jobs_write, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0))?;
            SetHandleInformation(answers_read, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0))?;
            // Anything the agent writes outside the answers goes nowhere, rather than into the answers
            let nowhere = CreateFileW(
                &HSTRING::from("NUL"),
                GENERIC_WRITE.0,
                FILE_SHARE_WRITE,
                Some(&sa),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )?;
            // The user's own environment (their folders), not the computer's
            let mut env = std::ptr::null_mut();
            CreateEnvironmentBlock(&mut env, Some(token), false)?;
            // These three and nothing else of ours
            let only = OnlyThese::new(&[jobs_read, answers_write, nowhere]);
            let created = only.and_then(|only| {
                let si = STARTUPINFOEXW {
                    StartupInfo: STARTUPINFOW {
                        cb: size_of::<STARTUPINFOEXW>() as u32,
                        lpDesktop: PWSTR(desktop.as_mut_ptr()),
                        dwFlags: STARTF_USESTDHANDLES,
                        hStdInput: jobs_read,
                        hStdOutput: answers_write,
                        hStdError: nowhere,
                        ..Default::default()
                    },
                    lpAttributeList: only.list,
                };
                let mut pi = PROCESS_INFORMATION::default();
                CreateProcessAsUserW(
                    Some(token),
                    None,
                    Some(PWSTR(cmd.as_mut_ptr())),
                    None,
                    None,
                    true,
                    CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
                    Some(env),
                    None,
                    &si.StartupInfo,
                    &mut pi,
                )
                .map(|()| pi)
            });
            let _ = DestroyEnvironmentBlock(env);
            // The ends the agent took over, and the handles we do not need
            let _ = CloseHandle(jobs_read);
            let _ = CloseHandle(answers_write);
            let _ = CloseHandle(nowhere);
            let pi = match created {
                Ok(pi) => pi,
                Err(e) => {
                    // Our ends as well: there is nobody at the other end of them
                    let _ = CloseHandle(jobs_write);
                    let _ = CloseHandle(answers_read);
                    return Err(e);
                }
            };
            let _ = CloseHandle(pi.hThread);
            Ok::<_, windows::core::Error>((
                pi.hProcess,
                File::from_raw_handle(jobs_write.0),
                File::from_raw_handle(answers_read.0),
            ))
        })();
        let _ = CloseHandle(token);
        match started {
            Ok((process, jobs, answers)) => Ok((Process(process), jobs, answers)),
            Err(e) => bail!("{e}"),
        }
    }
}

/// One handle, from the agent's process into ours: duplicated here and closed there (`DUPLICATE_CLOSE_SOURCE`).
pub fn bring(agent: &Process, _answers: &File, theirs: isize) -> Result<isize> {
    let mut ours = HANDLE::default();
    unsafe {
        DuplicateHandle(
            agent.0,
            HANDLE(theirs as *mut _),
            GetCurrentProcess(),
            &mut ours,
            0,
            false,
            DUPLICATE_CLOSE_SOURCE | DUPLICATE_SAME_ACCESS,
        )
    }
    .context("taking over the file the agent opened")?;
    Ok(ours.0 as isize)
}

/// An open file as the number an answer carries it by.
pub fn raw_of(file: File) -> isize {
    file.into_raw_handle() as isize
}

/// The file behind a handle an answer carried, now that it is ours.
pub fn file_of(handle: isize) -> File {
    unsafe { File::from_raw_handle(handle as *mut _) }
}

/// The way answers go out of the agent.
pub struct Answers(StdoutLock<'static>);

impl Write for Answers {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

impl Answers {
    /// The agent's side of `bring`: nothing to do, as the worker takes the handle out of this process itself.
    pub fn hand_over(&mut self, _file: isize) -> Result<()> {
        Ok(())
    }
}

/// The agent's own ends: jobs in, answers out.
pub fn channel() -> Result<(StdinLock<'static>, Answers)> {
    keep_to_ourselves();
    Ok((std::io::stdin().lock(), Answers(std::io::stdout().lock())))
}

/// Our ends of the two pipes come in inheritable. Anything the agent starts with inheritance on (an app, a
/// file opened as a double-click opens it) would hold them open after the agent is gone, and the worker could
/// not tell a stuck agent from a slow one.
fn keep_to_ourselves() {
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        if let Ok(h) = unsafe { GetStdHandle(which) } {
            not_inherited(h);
        }
    }
}

fn not_inherited(h: HANDLE) {
    let _ = unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)) };
}

/// Any program on the two pipes, standing in for the agent.
#[cfg(test)]
pub fn of(mut cmd: std::process::Command) -> Option<(Process, File, File)> {
    use std::os::windows::io::AsRawHandle;
    use std::process::Stdio;

    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let (jobs, answers) = (child.stdin.take()?, child.stdout.take()?);
    let process = Process(HANDLE(child.as_raw_handle()));
    // The process handle is ours from here on, and closed when dropped
    std::mem::forget(child);
    unsafe {
        Some((process, File::from_raw_handle(jobs.into_raw_handle()), File::from_raw_handle(answers.into_raw_handle())))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::time::{Duration, Instant};

    use super::*;

    /// An inheritable pipe of this test's own: (read end, write end).
    fn inheritable_pipe() -> (HANDLE, HANDLE) {
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: true.into(),
        };
        let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
        unsafe { CreatePipe(&mut read, &mut write, Some(&sa), 0) }.unwrap();
        (read, write)
    }

    #[test]
    fn a_process_started_with_the_list_takes_nothing_else_of_ours() {
        use windows::Win32::System::Threading::CreateProcessW;

        // How long a pipe stays open after we close our write end while a program that lives about a second
        // runs: it closes at once unless the program took the write end along.
        let open_for = |listed: bool| unsafe {
            let (read, write) = inheritable_pipe();
            let sa = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: std::ptr::null_mut(),
                bInheritHandle: true.into(),
            };
            let nowhere = CreateFileW(
                &HSTRING::from("NUL"),
                GENERIC_WRITE.0,
                FILE_SHARE_WRITE,
                Some(&sa),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
            .unwrap();
            let only = OnlyThese::new(&[nowhere]).unwrap();
            let base = STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                dwFlags: STARTF_USESTDHANDLES,
                hStdInput: nowhere,
                hStdOutput: nowhere,
                hStdError: nowhere,
                ..Default::default()
            };
            let si = STARTUPINFOEXW {
                StartupInfo: base,
                lpAttributeList: if listed { only.list } else { LPPROC_THREAD_ATTRIBUTE_LIST::default() },
            };
            let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
            let mut cmd: Vec<u16> = format!("\"{windir}\\System32\\PING.EXE\" -n 2 127.0.0.1\0").encode_utf16().collect();
            let flags = if listed { CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT } else { CREATE_NO_WINDOW };
            let mut pi = PROCESS_INFORMATION::default();
            CreateProcessW(None, Some(PWSTR(cmd.as_mut_ptr())), None, None, true, flags, None, None, &si.StartupInfo, &mut pi)
                .unwrap();
            let _ = CloseHandle(write);
            let _ = CloseHandle(nowhere);
            let t = Instant::now();
            let mut end = File::from_raw_handle(read.0);
            let _ = end.read(&mut [0u8; 1]);
            let open = t.elapsed();
            WaitForSingleObject(pi.hProcess, 10_000);
            let _ = CloseHandle(pi.hProcess);
            let _ = CloseHandle(pi.hThread);
            open
        };
        // Without the list it takes the pipe along, which is what this test can see at all
        let unlisted = open_for(false);
        assert!(unlisted >= Duration::from_millis(500), "the program never held the pipe: {unlisted:?}");
        // With it, the pipe ends the moment we let go of it
        let listed = open_for(true);
        assert!(listed < Duration::from_millis(300), "the program took a handle it was not given: {listed:?}");
    }

    #[test]
    fn the_agents_own_pipes_are_not_handed_on() {
        use windows::Win32::Foundation::GetHandleInformation;
        let inherited = |h: HANDLE| {
            let mut flags = 0u32;
            unsafe { GetHandleInformation(h, &mut flags) }.unwrap();
            flags & HANDLE_FLAG_INHERIT.0 != 0
        };
        let (read, write) = inheritable_pipe();
        assert!(inherited(read), "a pipe end the worker hands over comes in inheritable");
        not_inherited(read);
        assert!(!inherited(read), "and the agent keeps it to itself");
        unsafe {
            let _ = CloseHandle(read);
            let _ = CloseHandle(write);
        }
    }
}
