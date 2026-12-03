//! Running external programs: the [`CommandRunner`] seam, the real [`ProcessRunner`] and the
//! scripted [`FakeRunner`] used in tests.

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::error::BackendError;

/// A program invocation: program, arguments, extra environment and working directory.
///
/// The environment is *added* to the inherited one. `Display` renders a shell-quoted command
/// line (environment and cwd omitted), which is what error messages and tests use.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Cmd {
    /// The program, looked up in `PATH`.
    pub program: OsString,
    /// Arguments, not including the program.
    pub args: Vec<OsString>,
    /// Extra environment variables, in insertion order.
    pub env: Vec<(OsString, OsString)>,
    /// Working directory; `None` inherits domus's.
    pub cwd: Option<PathBuf>,
}

impl Cmd {
    /// A command running `program` with no arguments.
    pub fn new(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
            ..Self::default()
        }
    }

    /// Appends one argument.
    #[must_use]
    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Appends several arguments.
    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Sets an environment variable for the child.
    #[must_use]
    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Sets the working directory of the child.
    #[must_use]
    pub fn current_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    /// Looks up an environment variable set on this command (not the inherited ones).
    pub fn env_var(&self, key: &str) -> Option<&OsStr> {
        self.env
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_os_str())
    }

    fn to_std(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        command.envs(self.env.iter().map(|(k, v)| (k, v)));
        if let Some(dir) = &self.cwd {
            command.current_dir(dir);
        }
        command
    }
}

impl fmt::Display for Cmd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&shell_quote(&self.program))?;
        for arg in &self.args {
            write!(f, " {}", shell_quote(arg))?;
        }
        Ok(())
    }
}

/// Quotes `word` for display so the rendered command line could be pasted into a shell.
fn shell_quote(word: &OsStr) -> String {
    let word = word.to_string_lossy();
    let safe = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c));
    if safe {
        word.into_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// How a program exited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CmdStatus {
    /// The exit code, or `None` if it was killed by a signal.
    pub code: Option<i32>,
}

impl CmdStatus {
    /// Exit code 0.
    pub const SUCCESS: Self = Self { code: Some(0) };

    /// Whether the program exited with code 0.
    pub fn success(self) -> bool {
        self.code == Some(0)
    }
}

impl From<std::process::ExitStatus> for CmdStatus {
    fn from(status: std::process::ExitStatus) -> Self {
        Self {
            code: status.code(),
        }
    }
}

impl fmt::Display for CmdStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.code {
            Some(code) => write!(f, "exit code {code}"),
            None => f.write_str("terminated by a signal"),
        }
    }
}

/// Captured result of a non-interactive run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdOutput {
    /// How it exited.
    pub status: CmdStatus,
    /// Stdout, lossily decoded as UTF-8.
    pub stdout: String,
    /// Stderr, lossily decoded as UTF-8.
    pub stderr: String,
}

/// Runs external programs. All backends go through this, never through
/// [`std::process::Command`] directly.
pub trait CommandRunner {
    /// Runs `cmd` with stdin closed, capturing stdout and stderr. A non-zero exit is *not* an
    /// error here; only failing to start the program is.
    fn output(&self, cmd: &Cmd) -> Result<CmdOutput, BackendError>;

    /// Runs `cmd` attached to domus's terminal (stdin, stdout and stderr inherited), for
    /// installs and steps that may prompt. A non-zero exit is *not* an error here.
    fn interactive(&self, cmd: &Cmd) -> Result<CmdStatus, BackendError>;

    /// Whether `program` (a plain command name) is an executable file in one of `PATH`'s
    /// directories, like `command -v` but without running a shell.
    fn has_program(&self, program: &str) -> bool;
}

/// The real [`CommandRunner`], spawning processes.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessRunner;

impl CommandRunner for ProcessRunner {
    fn output(&self, cmd: &Cmd) -> Result<CmdOutput, BackendError> {
        tracing::debug!(command = %cmd, "running");
        let output = cmd
            .to_std()
            .stdin(Stdio::null())
            .output()
            .map_err(|source| BackendError::Spawn {
                command: cmd.to_string(),
                source,
            })?;
        Ok(CmdOutput {
            status: output.status.into(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    fn interactive(&self, cmd: &Cmd) -> Result<CmdStatus, BackendError> {
        tracing::debug!(command = %cmd, "running interactively");
        let status = cmd
            .to_std()
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status()
            .map_err(|source| BackendError::Spawn {
                command: cmd.to_string(),
                source,
            })?;
        Ok(status.into())
    }

    fn has_program(&self, program: &str) -> bool {
        let found = std::env::var_os("PATH").is_some_and(|path| {
            std::env::split_paths(&path)
                .filter(|dir| !dir.as_os_str().is_empty())
                .any(|dir| is_executable_file(&dir.join(program)))
        });
        tracing::debug!(program, found, "looked up in PATH");
        found
    }
}

/// A regular file (following symlinks) with an execute bit set.
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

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

/// Runs `cmd` capturing output; a non-zero exit becomes [`BackendError::CommandFailed`].
pub(super) fn checked_output(
    runner: &dyn CommandRunner,
    cmd: &Cmd,
) -> Result<CmdOutput, BackendError> {
    let output = runner.output(cmd)?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(BackendError::command_failed(
            cmd.to_string(),
            output.status,
            &output.stderr,
        ))
    }
}

/// Runs `cmd` on the terminal; a non-zero exit becomes [`BackendError::CommandFailed`].
pub(super) fn checked_interactive(
    runner: &dyn CommandRunner,
    cmd: &Cmd,
) -> Result<(), BackendError> {
    let status = runner.interactive(cmd)?;
    if status.success() {
        Ok(())
    } else {
        Err(BackendError::command_failed(cmd.to_string(), status, ""))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_quotes_only_when_needed() {
        let cmd = Cmd::new("bash")
            .args(["-euo", "pipefail", "-c"])
            .arg("echo 'hi' there")
            .arg("--root=/mnt")
            .arg("");
        assert_eq!(
            cmd.to_string(),
            r"bash -euo pipefail -c 'echo '\''hi'\'' there' --root=/mnt ''"
        );
    }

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
    fn process_runner_captures_output_and_status() {
        let cmd = Cmd::new("sh")
            .args(["-c", "printf %s \"$X\"; printf e >&2; exit 4"])
            .env("X", "val");
        let out = ProcessRunner.output(&cmd).unwrap();
        assert_eq!(out.stdout, "val");
        assert_eq!(out.stderr, "e");
        assert_eq!(out.status.code, Some(4));
    }

    #[test]
    fn process_runner_finds_programs_in_path() {
        assert!(ProcessRunner.has_program("sh"));
        assert!(!ProcessRunner.has_program("domus-definitely-not-a-program"));
    }

    #[test]
    fn fake_runner_programs() {
        let fake = FakeRunner::new().without_program("paru");
        assert!(fake.has_program("yay"));
        assert!(!fake.has_program("paru"));
        assert_eq!(fake.lookups(), ["yay", "paru"]);
    }

    #[test]
    fn process_runner_reports_spawn_failure() {
        let err = ProcessRunner
            .output(&Cmd::new("domus-definitely-not-a-program"))
            .unwrap_err();
        assert!(matches!(err, BackendError::Spawn { .. }), "{err:?}");
    }
}
