//! The scripted [`FakeRunner`] that tests use in place of the real `ProcessRunner`.

use std::cell::RefCell;

use super::error::BackendError;
use super::runner::{Cmd, CmdOutput, CmdStatus, CommandRunner};

/// A scripted answer for [`FakeRunner`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// How the fake program exits.
    pub status: CmdStatus,
    /// What it prints on stdout (ignored for interactive runs).
    pub stdout: String,
    /// What it prints on stderr (ignored for interactive runs).
    pub stderr: String,
}

impl Reply {
    /// Exit 0 with the given stdout.
    pub fn ok(stdout: impl Into<String>) -> Self {
        Self {
            status: CmdStatus::SUCCESS,
            stdout: stdout.into(),
            stderr: String::new(),
        }
    }

    /// Exit with `code` and the given stdout and stderr.
    pub fn exit(code: i32, stdout: impl Into<String>, stderr: impl Into<String>) -> Self {
        Self {
            status: CmdStatus { code: Some(code) },
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }
}

/// One call recorded by [`FakeRunner`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    /// The command as passed in.
    pub cmd: Cmd,
    /// Whether it went through [`CommandRunner::interactive`].
    pub interactive: bool,
}

/// A [`CommandRunner`] for tests: records every call and answers from a script keyed by the
/// rendered command line ([`Cmd`]'s `Display`). Unscripted commands succeed with no output.
/// Every program is on `PATH` except those given to [`FakeRunner::without_program`].
#[derive(Debug, Default)]
pub struct FakeRunner {
    replies: Vec<(String, Reply)>,
    missing_programs: Vec<String>,
    calls: RefCell<Vec<Invocation>>,
    lookups: RefCell<Vec<String>>,
}

impl FakeRunner {
    /// A runner where every command succeeds silently.
    pub fn new() -> Self {
        Self::default()
    }

    /// Answers `reply` whenever the rendered command line equals `command_line`. Later rules
    /// for the same command line win.
    #[must_use]
    pub fn with(mut self, command_line: impl Into<String>, reply: Reply) -> Self {
        self.replies.push((command_line.into(), reply));
        self
    }

    /// Makes [`CommandRunner::has_program`] report `program` as not on `PATH`.
    #[must_use]
    pub fn without_program(mut self, program: impl Into<String>) -> Self {
        self.missing_programs.push(program.into());
        self
    }

    /// Every program looked up with [`CommandRunner::has_program`] so far, in order.
    pub fn lookups(&self) -> Vec<String> {
        self.lookups.borrow().clone()
    }

    /// Every call so far, in order.
    pub fn invocations(&self) -> Vec<Invocation> {
        self.calls.borrow().clone()
    }

    /// The rendered command lines of every call so far, in order.
    pub fn command_lines(&self) -> Vec<String> {
        self.calls
            .borrow()
            .iter()
            .map(|call| call.cmd.to_string())
            .collect()
    }

    fn answer(&self, cmd: &Cmd, interactive: bool) -> Reply {
        self.calls.borrow_mut().push(Invocation {
            cmd: cmd.clone(),
            interactive,
        });
        let line = cmd.to_string();
        self.replies
            .iter()
            .rev()
            .find(|(key, _)| *key == line)
            .map_or_else(|| Reply::ok(""), |(_, reply)| reply.clone())
    }
}

impl CommandRunner for FakeRunner {
    fn output(&self, cmd: &Cmd) -> Result<CmdOutput, BackendError> {
        let reply = self.answer(cmd, false);
        Ok(CmdOutput {
            status: reply.status,
            stdout: reply.stdout,
            stderr: reply.stderr,
        })
    }

    fn interactive(&self, cmd: &Cmd) -> Result<CmdStatus, BackendError> {
        Ok(self.answer(cmd, true).status)
    }

    fn has_program(&self, program: &str) -> bool {
        self.lookups.borrow_mut().push(program.to_owned());
        !self.missing_programs.iter().any(|p| p == program)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_runner_scripts_and_records() {
        let fake = FakeRunner::new()
            .with("a b", Reply::exit(3, "out", "err"))
            .with("a b", Reply::ok("second rule wins"));
        let out = fake.output(&Cmd::new("a").arg("b")).unwrap();
        assert_eq!(out.stdout, "second rule wins");
        let status = fake.interactive(&Cmd::new("c")).unwrap();
        assert!(status.success());
        assert_eq!(fake.command_lines(), ["a b", "c"]);
        let calls = fake.invocations();
        assert!(!calls[0].interactive);
        assert!(calls[1].interactive);
    }

    #[test]
    fn fake_runner_programs() {
        let fake = FakeRunner::new().without_program("paru");
        assert!(fake.has_program("yay"));
        assert!(!fake.has_program("paru"));
        assert_eq!(fake.lookups(), ["yay", "paru"]);
    }
}
