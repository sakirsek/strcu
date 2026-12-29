//! The agent as the worker sees it: starting it with the user's token and only the handles it is given,
//! asking it for jobs, and stopping it when one takes too long.

use std::fs::File;
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};

use crate::frame;
use crate::i18n::Msg;
use crate::sys::agent::{self, Process};

use super::{Did, Job, MAX_FRAME};

pub struct Agent {
    process: Process,
    /// Our end of the two pipes: jobs out, answers back
    jobs: File,
    answers: File,
    /// The account it runs as
    pub user: String,
    watch: Watch,
    /// The job it had to be stopped over, for the log
    pub(super) stuck: Option<String>,
}

impl Agent {
    /// Starts the agent in `session` with the signed-in user's token. Fails on the sign-in screen, and for a
    /// StrCu not running as the computer, which alone may ask for another account's token.
    pub fn start(session: u32) -> Result<Agent> {
        let (process, jobs, answers) = agent::start(session)?;
        let mut agent = Agent::new(process, jobs, answers)?;
        // Asking who it is proves it is up, talking, and the user rather than the computer
        agent.user = match agent.ask(Job::Who)? {
            Did::Who { user, .. } => user,
            other => return Err(other.wrong()),
        };
        Ok(agent)
    }

    /// The agent, once it is running; it is stopped when this is dropped.
    fn new(process: Process, jobs: File, answers: File) -> Result<Agent> {
        let watch = match process.again().and_then(Watch::new) {
            Ok(watch) => watch,
            Err(e) => {
                process.terminate();
                return Err(e);
            }
        };
        Ok(Agent { process, jobs, answers, user: String::new(), watch, stuck: None })
    }

    /// Has it stopped? Then the worker starts another one.
    pub fn has_stopped(&self) -> bool {
        self.process.has_stopped()
    }

    /// One job, one answer. An error means the agent is gone, garbled or too slow, and the caller drops it.
    pub fn ask(&mut self, job: Job) -> Result<Did> {
        let limit = job.limit();
        self.ask_within(job, limit)
    }

    pub(super) fn ask_within(&mut self, job: Job, limit: Duration) -> Result<Did> {
        let _ = self.watch.arm.send(Some(Instant::now() + limit));
        let answered = self.exchange(&job);
        let _ = self.watch.arm.send(None);
        if answered.is_err() && self.watch.fired.load(SeqCst) {
            self.stuck = Some(job.name());
            bail!(Msg::new("err.agent_stuck"));
        }
        answered
    }

    fn exchange(&mut self, job: &Job) -> Result<Did> {
        frame::write(&mut self.jobs, &serde_json::to_vec(job)?, MAX_FRAME)?;
        self.jobs.flush()?;
        let Some(answer) = frame::read(&mut self.answers, MAX_FRAME)? else {
            bail!("the agent stopped without answering")
        };
        self.adopt(serde_json::from_slice(&answer)?)
    }

    /// A file in an answer is open in the agent: it is brought over here and closed there, so the caller gets a
    /// file of its own and nothing stays open in the agent.
    fn adopt(&self, did: Did) -> Result<Did> {
        match did {
            Did::Opened { file, name, size } => Ok(Did::Opened { file: agent::bring(&self.process, &self.answers, file)?, name, size }),
            Did::Made { file, token } => Ok(Did::Made { file: agent::bring(&self.process, &self.answers, file)?, token }),
            other => Ok(other),
        }
    }

}

#[cfg(test)]
impl Agent {
    /// An agent started as ourselves, for the tests: the same program and pipes, without another account's
    /// token, which only the computer may ask for (B11 tries that on a real service).
    fn as_ourselves() -> Option<Agent> {
        use std::process::{Command, Stdio};

        // The test runs from target/<profile>/deps; the program itself is one folder up
        let exe = std::env::current_exe().ok()?.parent()?.parent()?.join(format!("strcu{}", std::env::consts::EXE_SUFFIX));
        if !exe.exists() {
            eprintln!("{} is not built: skipping", exe.display());
            return None;
        }
        let child = Command::new(exe)
            .arg("agent")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut agent = Agent::of(child)?;
        let Did::Who { user, .. } = agent.ask(Job::Who).ok()? else { return None };
        agent.user = user;
        Some(agent)
    }

    /// Any program on the two pipes, standing in for the agent.
    pub(super) fn of(child: std::process::Child) -> Option<Agent> {
        let (process, jobs, answers) = agent::of(child)?;
        Agent::new(process, jobs, answers).ok()
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        // The end of its stdin is the end of the agent; terminating is only in case it is stuck
        self.process.terminate();
    }
}

/// Stops an agent that takes too long over a job (a clipboard held by a hung program, a shell folder that
/// never answers), which would otherwise hold every later job up for good. Its end of the answers pipe is the
/// only one (sys/agent.rs), so the read in `ask` returns and the worker starts a new agent.
struct Watch {
    /// When the job under way must be answered by; None once it is
    arm: mpsc::Sender<Option<Instant>>,
    /// It had to stop the agent
    fired: Arc<AtomicBool>,
}

impl Watch {
    /// `process` is a hold of its own on the agent, which may be let go while this is still waiting.
    fn new(process: Process) -> Result<Watch> {
        let (arm, armed) = mpsc::channel::<Option<Instant>>();
        let fired = Arc::new(AtomicBool::new(false));
        let fire = fired.clone();
        std::thread::Builder::new().name("agent-watch".into()).spawn(move || {
            let mut until: Option<Instant> = None;
            loop {
                let next = match until {
                    None => armed.recv().map_err(|_| RecvTimeoutError::Disconnected),
                    Some(t) => armed.recv_timeout(t.saturating_duration_since(Instant::now())),
                };
                match next {
                    Ok(next) => until = next,
                    Err(RecvTimeoutError::Timeout) => {
                        fire.store(true, SeqCst);
                        process.terminate();
                        until = None;
                    }
                    // The agent is gone
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        })?;
        Ok(Watch { arm, fired })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files;
    use crate::agent::file_of;
    use crate::agent::tests::silent;
    use crate::i18n;

    #[test]
    fn an_agent_of_its_own_answers_over_the_two_pipes() {
        use std::io::Read as _;

        let Some(mut agent) = Agent::as_ourselves() else { return };
        assert!(!agent.user.is_empty());
        assert!(!agent.has_stopped());
        // A file of ours, opened there and read here: the handle is brought over by `adopt`
        let name = format!("strcu-agent-test-{}.txt", std::process::id());
        let dir = files::root_dir(files::Root::Downloads).unwrap();
        std::fs::write(dir.join(&name), b"iki ucundan").unwrap();
        let taken = agent.ask(Job::Take { root: files::Root::Downloads, path: name.clone() });
        std::fs::remove_file(dir.join(&name)).unwrap();
        let Did::Opened { file, name: told, size } = taken.unwrap() else { panic!("another answer") };
        assert_eq!((told, size), (name, 11));
        let mut read = String::new();
        file_of(file).read_to_string(&mut read).unwrap();
        assert_eq!(read, "iki ucundan");
        // Many jobs on one pair of pipes, and a failure comes back as a text
        let Did::Failed { why } = agent.ask(Job::Launch { id: "strcu.test.no.such.app".into() }).unwrap() else {
            panic!("another answer")
        };
        assert_eq!(why.msg(), Msg::new("err.no_app"));
        drop(agent);
    }

    #[test]
    fn an_agent_that_never_answers_is_stopped() {
        let mut agent = silent();
        let t = Instant::now();
        let e = agent.ask_within(Job::Clip, Duration::from_secs(1)).expect_err("nothing answers");
        assert!(t.elapsed() < Duration::from_secs(3), "waited {:?}", t.elapsed());
        assert_eq!(i18n::from_error(&e), Msg::new("err.agent_stuck"));
        assert_eq!(agent.stuck.as_deref(), Some("clip"));
        // And it is gone, not left running somewhere
        while !agent.has_stopped() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(agent.has_stopped());
    }

    #[test]
    fn a_job_answered_in_time_leaves_the_agent_alone() {
        let Some(mut agent) = Agent::as_ourselves() else { return };
        assert!(matches!(agent.ask_within(Job::Who, Duration::from_secs(2)), Ok(Did::Who { .. })));
        // Well past that job's limit: the watch was taken off when the answer came
        std::thread::sleep(Duration::from_millis(2500));
        assert!(!agent.has_stopped());
        assert!(matches!(agent.ask(Job::Who), Ok(Did::Who { .. })));
    }
}
