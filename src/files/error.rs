//! Error type for the files module.

use std::io;
use std::path::PathBuf;

use crate::model::{ModuleName, TrackedPath};

/// Everything that can go wrong while handling tracked files.
#[derive(Debug, thiserror::Error)]
pub enum FilesError {
    /// A filesystem operation failed.
    #[error("cannot {op} {}", path.display())]
    Io {
        /// What was being done (e.g. "read", "create directory").
        op: &'static str,
        /// The path involved.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: io::Error,
    },
    /// A tracked path (or the target's home) is not a clean relative path.
    #[error("invalid path `{path}`: {reason}")]
    InvalidPath {
        /// The offending path, as given.
        path: String,
        /// Why it was rejected.
        reason: &'static str,
    },
    /// A path does not live under the expected root (target root, home, or `files/`).
    #[error("{} is outside {}", path.display(), base.display())]
    OutsideRoot {
        /// The offending path.
        path: PathBuf,
        /// The directory it should have been under.
        base: PathBuf,
    },
    /// The same file-level path is tracked by two enabled modules.
    #[error("{path} is tracked by both `{first}` and `{second}`")]
    DuplicateOwner {
        /// The file-level path.
        path: TrackedPath,
        /// The module that claimed it first (in resolution order).
        first: ModuleName,
        /// The module that claimed it again.
        second: ModuleName,
    },
    /// A tracked path uses a token that has no value, so its live location is unknown.
    #[error("{path}: `{{{token}}}` has no value: {reason}")]
    Unresolved {
        /// The tracked path, as written in the module.
        path: TrackedPath,
        /// The token without a value.
        token: String,
        /// Why it has none.
        reason: String,
    },
    /// The state file has a version this build does not understand.
    #[error("state file {}: unsupported version {found} (expected {expected})", path.display())]
    StateVersion {
        /// The state file.
        path: PathBuf,
        /// The version found in the file.
        found: u64,
        /// The version this build reads and writes.
        expected: u64,
    },
    /// The state file is not valid JSON of the expected shape.
    #[error("state file {} is malformed", path.display())]
    StateFormat {
        /// The state file.
        path: PathBuf,
        /// The parse error.
        #[source]
        source: serde_json::Error,
    },
    /// A path that should be a regular file is something else (directory, symlink, …).
    #[error("{} is not a regular file", path.display())]
    NotRegularFile {
        /// The offending path.
        path: PathBuf,
    },
    /// A path that should still be a symlink (being adopted) is something else now.
    #[error("{} is no longer a symlink", path.display())]
    NotSymlink {
        /// The offending path.
        path: PathBuf,
    },
    /// An external (privileged) command failed.
    #[error("`{command}` failed: {message}")]
    Command {
        /// The command line, for display.
        command: String,
        /// Exit status and/or stderr.
        message: String,
    },
}

impl FilesError {
    /// Builds a closure mapping an [`io::Error`] to [`FilesError::Io`], for `map_err`.
    pub(crate) fn io(op: &'static str, path: impl Into<PathBuf>) -> impl FnOnce(io::Error) -> Self {
        let path = path.into();
        move |source| Self::Io { op, path, source }
    }
}
