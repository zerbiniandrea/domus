//! The error type shared by all backends.

use std::io;
use std::path::PathBuf;

use crate::model::{ModuleName, Source, StepPhase, UnitScope};

use super::runner::CmdStatus;

/// How many trailing lines of stderr are kept in [`BackendError::CommandFailed`].
const STDERR_TAIL_LINES: usize = 20;

/// Errors from package, unit and step backends.
#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    /// The program could not be started at all (not installed, not executable, …).
    #[error("failed to run `{command}`")]
    Spawn {
        /// The rendered command line.
        command: String,
        #[source]
        source: io::Error,
    },

    /// The program did not finish in time and was killed.
    #[error("`{command}` did not finish within {} seconds", after.as_secs())]
    TimedOut {
        /// The rendered command line.
        command: String,
        /// How long it was given.
        after: std::time::Duration,
    },

    /// The program ran but exited unsuccessfully.
    #[error("`{command}` failed ({status}){}", stderr_suffix(stderr))]
    CommandFailed {
        /// The rendered command line.
        command: String,
        /// How it exited.
        status: CmdStatus,
        /// The last lines of its stderr (empty for interactive commands).
        stderr: String,
    },

    /// The program succeeded but printed something we cannot interpret.
    #[error("unexpected output from `{command}`: {output:?}")]
    UnexpectedOutput {
        /// The rendered command line.
        command: String,
        /// What it printed.
        output: String,
    },

    /// One package name is declared with two different sources.
    #[error(
        "package `{name}` is declared from {first_source} by module `{first_module}` \
         and from {second_source} by module `{second_module}`"
    )]
    PackageSourceConflict {
        /// The package name.
        name: String,
        /// The module that declared it first (in the given order).
        first_module: ModuleName,
        /// The source used by `first_module`.
        first_source: Source,
        /// The module that declared it with a different source.
        second_module: ModuleName,
        /// The source used by `second_module`.
        second_source: Source,
    },

    /// The operation cannot be performed against a non-`/` target root.
    #[error("{message} (target root: {})", root.display())]
    UnsupportedRoot {
        /// What is unsupported.
        message: &'static str,
        /// The target root.
        root: PathBuf,
    },

    /// A unit to enable has no unit file (systemd unit, launchd plist).
    #[error("{scope} unit `{unit}` not found")]
    UnitNotFound {
        /// The unit name (a launchd job's label).
        unit: String,
        /// Its scope.
        scope: UnitScope,
    },

    /// The systemd unit is masked: it cannot be enabled until it is unmasked.
    #[error("{scope} unit `{unit}` is masked")]
    UnitMasked {
        /// The unit name.
        unit: String,
        /// System or user.
        scope: UnitScope,
    },

    /// The program that installs some packages is not in `PATH`.
    #[error("`{program}` is not in PATH: install it in a prepare step")]
    ProgramNotFound {
        /// The missing program, for example `flatpak`.
        program: &'static str,
    },

    /// AUR packages are to be installed but no AUR helper is configured.
    #[error("no AUR helper configured: set `aur_helper` in domus.toml")]
    NoAurHelper,

    /// A temporary directory could not be created.
    #[error("cannot create a temporary directory")]
    TempDir {
        #[source]
        source: io::Error,
    },

    /// A step exited unsuccessfully.
    #[error("{phase} step of module `{module}` failed ({status})")]
    StepFailed {
        /// The module the step belongs to.
        module: ModuleName,
        /// The phase it ran in.
        phase: StepPhase,
        /// How it exited.
        status: CmdStatus,
    },
}

impl BackendError {
    /// Builds a [`BackendError::CommandFailed`], keeping only the tail of `stderr`.
    pub(crate) fn command_failed(command: String, status: CmdStatus, stderr: &str) -> Self {
        Self::CommandFailed {
            command,
            status,
            stderr: stderr_tail(stderr),
        }
    }
}

fn stderr_suffix(stderr: &str) -> String {
    if stderr.is_empty() {
        String::new()
    } else {
        format!(":\n{stderr}")
    }
}

fn stderr_tail(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.trim_end().lines().collect();
    let start = lines.len().saturating_sub(STDERR_TAIL_LINES);
    lines[start..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stderr_tail_keeps_last_lines() {
        let long = (0..30)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let tail = stderr_tail(&long);
        assert_eq!(tail.lines().count(), STDERR_TAIL_LINES);
        assert!(tail.starts_with("line 10"));
        assert!(tail.ends_with("line 29"));
    }

    #[test]
    fn command_failed_display() {
        let err = BackendError::command_failed(
            "pacman -Qq".into(),
            CmdStatus { code: Some(1) },
            "error: boom\n",
        );
        assert_eq!(
            err.to_string(),
            "`pacman -Qq` failed (exit code 1):\nerror: boom"
        );
        let err = BackendError::command_failed("x".into(), CmdStatus { code: None }, "");
        assert_eq!(err.to_string(), "`x` failed (terminated by a signal)");
    }
}
