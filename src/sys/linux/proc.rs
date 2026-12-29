//! Ties child processes to strcu: if strcu exits or crashes, cloudflared exits too.
//! That way no orphaned tunnel is left on the internet.

use std::fs::File;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::sync::{OnceLock, mpsc};

use rustix::process::{Signal, getpid, getppid, set_parent_process_death_signal};

type Order = (Command, mpsc::Sender<io::Result<Child>>);

/// Starts a program that ends when strcu does.
pub fn start_tied(mut cmd: Command) -> io::Result<Child> {
    // The kernel ends the program with the thread that started it, not with the process, and the threads this is
    // called from come and go: one thread that never ends starts them all
    static STARTER: OnceLock<mpsc::Sender<Order>> = OnceLock::new();
    let starter = STARTER.get_or_init(|| {
        let (tx, orders) = mpsc::channel::<Order>();
        std::thread::spawn(move || {
            for (mut cmd, back) in orders {
                let _ = back.send(cmd.spawn());
            }
        });
        tx
    });
    let us = getpid();
    // SAFETY: only two system calls between fork and exec
    unsafe {
        cmd.pre_exec(move || {
            set_parent_process_death_signal(Some(Signal::KILL))?;
            // Gone before the line above: there is nobody left to end with
            match getppid() == Some(us) {
                true => Ok(()),
                false => Err(io::ErrorKind::NotConnected.into()),
            }
        });
    }
    let gone = || io::Error::other("the thread that starts programs is gone");
    let (tx, started) = mpsc::channel();
    starter.send((cmd, tx)).map_err(|_| gone())?;
    started.recv().map_err(|_| gone())?
}

/// Opens a program to read it before it is started. Nothing holds a file still here; what does is that it
/// belongs to root, in a folder nobody else may write to.
pub fn open_held(path: &Path) -> io::Result<File> {
    File::open(path)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_tied_program_outlives_the_thread_that_asked_for_it() {
        let mut child = std::thread::spawn(|| {
            let mut cmd = Command::new("sleep");
            cmd.arg("30");
            start_tied(cmd).unwrap()
        })
        .join()
        .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(child.try_wait().unwrap().is_none(), "it ended with the thread");
        child.kill().unwrap();
        child.wait().unwrap();
        // One that is not there is an error here, not a child that ends at once
        assert_eq!(start_tied(Command::new("/no/such/program")).unwrap_err().kind(), io::ErrorKind::NotFound);
    }
}
