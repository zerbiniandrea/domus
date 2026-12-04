//! Tracked files: path mapping, expansion, hashing, the state store, 3-way classification
//! and the file operations behind `apply` / `fetch`. See DESIGN.md, "Tracked files" and
//! "State".
//!
//! The typical flow for a caller (plan / apply / status / fetch):
//!
//! 1. [`expand_enabled`] turns every enabled module's `track` list and `units/` files into
//!    file-level [`FileEntry`]s (and [`ExpandWarning`]s to report).
//! 2. [`State::load`] reads the per-file base hashes.
//! 3. [`inspect`] reads both sides of an entry and classifies it into a [`Status`].
//! 4. [`write_live`] / [`write_repo`] (or [`apply`] / [`fetch`]) copy one side over the
//!    other and return the new base hash, which the caller records with
//!    [`State::record`] before [`State::save`].
//!
//! Everything that may need root goes through the [`Privileged`] trait; [`Sudo`] is the
//! real implementation, tests use fakes.

pub mod adopt;
mod diff;
mod error;
mod expand;
mod hash;
mod leftover;
mod ops;
mod paths;
mod privileged;
mod state;
mod sync;

pub use diff::unified_diff;
pub use error::FilesError;
pub use expand::{ExpandWarning, Expansion, FileEntry, Side, expand_enabled, expand_module};
pub use hash::{FileContent, FileHash};
pub use leftover::{Leftovers, claimed, find_leftovers};
pub use ops::{
    apply, fetch, read_live, read_live_path, read_repo, remove_live, write_live, write_repo,
};
pub use paths::{
    home_in_root, live_path, module_repo_path, repo_path, tracked_from_live, tracked_from_repo,
};
pub use privileged::{EntryKind, Privileged, Sudo};
pub use state::{STATE_VERSION, State, StateEntry, state_path};
pub use sync::{ConflictReason, Inspection, Status, classify, inspect};

/// Result alias for this module.
pub type Result<T, E = FilesError> = std::result::Result<T, E>;

#[cfg(test)]
mod testutil;
