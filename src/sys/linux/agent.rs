//! The agent's process on Linux (agent/): one socket carries the jobs and the answers, and the files it opens
//! come over it as well.

use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};
use std::sync::Arc;

use anyhow::Result;
use rustix::io::fcntl_dupfd_cloexec;

use super::fds;
use super::root::{self, Part};

/// The agent's process, which we may stop and ask whether it still runs.
pub struct Process(Arc<Held>);

/// Started by the service for us, or by ourselves (a program standing in for the agent, in the tests).
enum Held {
    Part(Part),
    #[cfg(test)]
    Child(std::sync::Mutex<std::process::Child>),
}

#[cfg(test)]
impl Drop for Held {
    fn drop(&mut self) {
        // One that ended is kept by the system until it is waited for
        if let Held::Child(c) = self {
            let _ = c.get_mut().unwrap().kill();
            let _ = c.get_mut().unwrap().wait();
        }
    }
}

impl Process {
    pub fn has_stopped(&self) -> bool {
        match &*self.0 {
            Held::Part(p) => p.has_stopped(),
            #[cfg(test)]
            Held::Child(c) => !matches!(c.lock().unwrap().try_wait(), Ok(None)),
        }
    }

    pub fn terminate(&self) {
        match &*self.0 {
            Held::Part(p) => p.end(),
            #[cfg(test)]
            Held::Child(c) => drop(c.lock().unwrap().kill()),
        }
    }

    /// Another hold on the same process.
    pub fn again(&self) -> Result<Process> {
        Ok(Process(self.0.clone()))
    }
}

/// Starts `strcu agent` as the user of the session in front. Only the service can; without it StrCu runs as the person
/// who started it and does the agent's work itself.
pub fn start(_session: u32) -> Result<(Process, File, File)> {
    let part = Part::start(root::Ask::Agent)?;
    let ours = File::from(OwnedFd::from(part.socket.try_clone()?));
    Ok((Process(Arc::new(Held::Part(part))), ours.try_clone()?, ours))
}

/// A file from the agent's process: it comes right behind the answer that named it.
pub fn bring(_agent: &Process, answers: &File, _theirs: isize) -> Result<isize> {
    Ok(raw_of(File::from(fds::take(answers)?)))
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
        fds::send(&self.0, file_of(file))
    }
}

/// The agent's own ends: jobs in, answers out. They are moved off its standard input and output, so nothing it
/// starts holds them open after it is gone, and nothing it prints ends up among the answers.
pub fn channel() -> Result<(File, Answers)> {
    super::eyes::enter_session()?;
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
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().ok()?;
    let theirs = OwnedFd::from(theirs);
    let child = cmd.stdin(theirs.try_clone().ok()?).stdout(theirs).stderr(std::process::Stdio::null()).spawn().ok()?;
    let ours = File::from(OwnedFd::from(ours));
    Some((Process(Arc::new(Held::Child(child.into()))), ours.try_clone().ok()?, ours))
}
