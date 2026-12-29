//! The agent's process on Linux (agent/): one socket carries the jobs and the answers, and the files it opens
//! come over it as well.

use std::fs::File;
use std::io::{self, IoSlice, IoSliceMut, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, FromRawFd, IntoRawFd};
use std::process::Child;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use rustix::io::fcntl_dupfd_cloexec;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, recvmsg,
    sendmsg,
};

use crate::i18n::Msg;

/// A process we may stop and ask whether it still runs.
pub struct Process(Arc<Mutex<Held>>);

struct Held(Child);

impl Drop for Held {
    fn drop(&mut self) {
        // Nobody can talk to it any more, and one that ended is kept by the system until it is waited for
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Process {
    pub fn has_stopped(&self) -> bool {
        !matches!(self.0.lock().unwrap().0.try_wait(), Ok(None))
    }

    pub fn terminate(&self) {
        let _ = self.0.lock().unwrap().0.kill();
    }

    /// Another hold on the same process.
    pub fn again(&self) -> Result<Process> {
        Ok(Process(self.0.clone()))
    }
}

/// Starts `strcu agent` as the user of `session`. Only the service can, which is not written for Linux yet;
/// until then StrCu runs as the person who started it and does the agent's work itself.
pub fn start(_session: u32) -> Result<(Process, File, File)> {
    bail!(Msg::new("err.no_user"))
}

/// A file from the agent's process: it comes right behind the answer that named it.
pub fn bring(_agent: &Process, answers: &File, _theirs: isize) -> Result<isize> {
    let mut mark = [0u8; 1];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut with = RecvAncillaryBuffer::new(&mut space);
    recvmsg(answers, &mut [IoSliceMut::new(&mut mark)], &mut with, RecvFlags::CMSG_CLOEXEC)
        .context("taking over the file the agent opened")?;
    let file = with.drain().find_map(|m| match m {
        RecvAncillaryMessage::ScmRights(mut files) => files.next(),
        _ => None,
    });
    Ok(raw_of(File::from(file.context("the agent sent no file")?)))
}

/// An open file as the number an answer carries it by.
pub fn raw_of(file: File) -> isize {
    file.into_raw_fd() as isize
}

/// The file behind a number an answer carried, now that it is ours.
pub fn file_of(handle: isize) -> File {
    // SAFETY: the number came from `raw_of`, and an answer is read once
    unsafe { File::from_raw_fd(handle as i32) }
}

/// The way answers go out of the agent.
pub struct Answers(File);

impl Write for Answers {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl Answers {
    /// Sends the file the last answer named after it, and closes it here.
    pub fn hand_over(&mut self, file: isize) -> Result<()> {
        let file = file_of(file);
        let files = [file.as_fd()];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut with = SendAncillaryBuffer::new(&mut space);
        with.push(SendAncillaryMessage::ScmRights(&files));
        sendmsg(&self.0, &[IoSlice::new(&[0])], &mut with, SendFlags::empty()).context("handing the file over")?;
        Ok(())
    }
}

/// The agent's own ends: jobs in, answers out. They are moved off its standard input and output, so nothing it
/// starts holds them open after it is gone, and nothing it prints ends up among the answers.
pub fn channel() -> Result<(File, Answers)> {
    let jobs = fcntl_dupfd_cloexec(rustix::stdio::stdin(), 3)?;
    let answers = fcntl_dupfd_cloexec(rustix::stdio::stdout(), 3)?;
    let nowhere = File::options().read(true).write(true).open("/dev/null")?;
    rustix::stdio::dup2_stdin(&nowhere)?;
    rustix::stdio::dup2_stdout(&nowhere)?;
    Ok((File::from(jobs), Answers(File::from(answers))))
}

/// A program with a socket for its standard input and output, standing in for the agent.
#[cfg(test)]
pub fn of(mut cmd: std::process::Command) -> Option<(Process, File, File)> {
    use std::os::fd::OwnedFd;

    let (ours, theirs) = std::os::unix::net::UnixStream::pair().ok()?;
    let theirs = OwnedFd::from(theirs);
    let child = cmd.stdin(theirs.try_clone().ok()?).stdout(theirs).stderr(std::process::Stdio::null()).spawn().ok()?;
    let ours = File::from(OwnedFd::from(ours));
    Some((Process(Arc::new(Mutex::new(Held(child)))), ours.try_clone().ok()?, ours))
}
