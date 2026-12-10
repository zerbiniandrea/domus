//! Running external programs: the [`CommandRunner`] seam and the real [`ProcessRunner`].
//! Tests use the scripted `FakeRunner` of `testutil.rs`.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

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
    /// For [`CommandRunner::output`]: how long the program may run before it is killed.
    pub timeout: Option<Duration>,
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

    /// Kills the child if [`CommandRunner::output`] still waits for it after `limit`.
    #[must_use]
    pub fn timeout(mut self, limit: Duration) -> Self {
        self.timeout = Some(limit);
        self
    }

    /// Looks up an environment variable set on this command (not the inherited ones).
    #[cfg(test)]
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
    #[cfg(test)]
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
        let spawn_err = |source| BackendError::Spawn {
            command: cmd.to_string(),
            source,
        };
        let mut command = cmd.to_std();
        command.stdin(Stdio::null());
        let Some(limit) = cmd.timeout else {
            let output = command.output().map_err(spawn_err)?;
            return Ok(CmdOutput {
                status: output.status.into(),
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            });
        };
        // A group of its own, so that a timeout stops what the program started too.
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(spawn_err)?;
        let output = wait_with_timeout(child, limit)
            .map_err(spawn_err)?
            .ok_or_else(|| BackendError::TimedOut {
                command: cmd.to_string(),
                after: limit,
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

/// Waits for `child` to exit, reading its output; `None` when it ran longer than `limit`
/// and was killed.
fn wait_with_timeout(
    mut child: Child,
    limit: Duration,
) -> io::Result<Option<std::process::Output>> {
    // Read both pipes on their own threads: a child that fills a pipe would otherwise wait
    // for us while we wait for it.
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() >= limit {
            kill_group(&mut child)?;
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(10));
    };
    Ok(Some(std::process::Output {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    }))
}

/// Kills `child` and every process in its group (the child leads it), then reaps it.
fn kill_group(child: &mut Child) -> io::Result<()> {
    // std cannot signal a group: `kill` with a negative id does. The direct kill after it
    // covers a system where `kill` is missing.
    let group = format!("-{}", child.id());
    Command::new("kill")
        .args(["-KILL", "--", &group])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok();
    child.kill().ok();
    child.wait()?;
    Ok(())
}

/// Reads `pipe` to its end on a thread of its own.
fn drain(pipe: Option<impl Read + Send + 'static>) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe {
            // A read error only shortens the output, which the exit status still explains.
            pipe.read_to_end(&mut buf).ok();
        }
        buf
    })
}

/// A regular file (following symlinks) with an execute bit set.
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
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
    use std::fs;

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
    fn process_runner_kills_a_command_past_its_timeout() {
        let tmp = tempfile::tempdir().unwrap();
        let pid_file = tmp.path().join("pid");
        // The shell starts a child and waits for it: the child must be stopped too.
        let cmd = Cmd::new("sh")
            .arg("-c")
            .arg(format!(
                "sleep 5 & echo $! > '{}'; wait",
                pid_file.display()
            ))
            .timeout(Duration::from_millis(200));
        let err = ProcessRunner.output(&cmd).unwrap_err();
        assert!(matches!(err, BackendError::TimedOut { .. }), "{err:?}");
        let pid = fs::read_to_string(&pid_file).unwrap();
        // A killed child whose parent is gone is a zombie until another process reaps it,
        // which can take a moment: a zombie counts as stopped.
        let running = || {
            let out = Command::new("ps")
                .args(["-o", "stat=", "-p", pid.trim()])
                .output()
                .unwrap();
            let stat = String::from_utf8_lossy(&out.stdout);
            !stat.trim().is_empty() && !stat.trim_start().starts_with('Z')
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        while running() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!running(), "the child of the shell still runs");
        let out = ProcessRunner
            .output(
                &Cmd::new("sh")
                    .args(["-c", "printf hi"])
                    .timeout(Duration::from_secs(5)),
            )
            .unwrap();
        assert_eq!(out.stdout, "hi");
        assert!(out.status.success());
    }

    #[test]
    fn process_runner_finds_programs_in_path() {
        assert!(ProcessRunner.has_program("sh"));
        assert!(!ProcessRunner.has_program("domus-definitely-not-a-program"));
    }

    #[test]
    fn process_runner_reports_spawn_failure() {
        let err = ProcessRunner
            .output(&Cmd::new("domus-definitely-not-a-program"))
            .unwrap_err();
        assert!(matches!(err, BackendError::Spawn { .. }), "{err:?}");
    }
}
