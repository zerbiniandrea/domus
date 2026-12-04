//! 3-way classification of a tracked file (repo R, live L, base B from the state).

use std::fmt;

use super::{
    FileContent, FileEntry, FileHash, Privileged, Result, Side, State, read_live, read_repo,
};
use crate::model::Target;

/// Why a file is in conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictReason {
    /// Repo and live both changed since the last sync (R, L, B all differ).
    BothChanged,
    /// Never synced (no B) and repo and live differ.
    FirstSync,
    /// The live file is missing but the repo copy changed since the last sync.
    LiveMissingRepoChanged,
}

impl fmt::Display for ConflictReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BothChanged => "both repo and live changed since the last sync",
            Self::FirstSync => "first sync and repo and live differ",
            Self::LiveMissingRepoChanged => {
                "live file missing and repo changed since the last sync"
            }
        })
    }
}

/// Sync status of one tracked file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Repo and live agree; the base should be recorded as their hash.
    InSync,
    /// Only the repo changed: `apply` writes live.
    RepoChanged,
    /// Only the live file changed: `fetch` copies it to the repo; `apply` warns.
    LiveChanged,
    /// Both sides diverged: `apply` and `fetch` refuse (unless forced).
    Conflict {
        /// Which conflict row applies.
        reason: ConflictReason,
    },
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InSync => "in-sync",
            Self::RepoChanged => "repo-changed",
            Self::LiveChanged => "live-changed",
            Self::Conflict { .. } => "conflict",
        })
    }
}

/// Classifies a file from its repo hash `r`, live hash `l` and base hash `b`
/// (`None` = missing / never synced), following the table in docs/src/files.md.
///
/// Both sides missing (only possible if files vanished after expansion) is `InSync`.
pub fn classify(r: Option<&FileHash>, l: Option<&FileHash>, b: Option<&FileHash>) -> Status {
    match (r, l) {
        (r, l) if r == l => Status::InSync,
        // L missing, R present.
        (Some(r), None) => {
            if b.is_none_or(|b| b == r) {
                Status::RepoChanged
            } else {
                Status::Conflict {
                    reason: ConflictReason::LiveMissingRepoChanged,
                }
            }
        }
        // R missing, L present: a new live file under a tracked dir.
        (None, Some(_)) => Status::LiveChanged,
        (Some(r), Some(l)) => match b {
            None => Status::Conflict {
                reason: ConflictReason::FirstSync,
            },
            Some(b) if b == l => Status::RepoChanged,
            Some(b) if b == r => Status::LiveChanged,
            Some(_) => Status::Conflict {
                reason: ConflictReason::BothChanged,
            },
        },
        (None, None) => Status::InSync,
    }
}

/// Both sides of an entry as read from disk, plus its classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspection {
    /// The repo copy, if present.
    pub repo: Option<FileContent>,
    /// The live file, if present.
    pub live: Option<FileContent>,
    /// The base hash from the state, if any.
    pub base: Option<FileHash>,
    /// The classification of the three.
    pub status: Status,
}

impl Inspection {
    /// Hash of the repo copy.
    pub fn repo_hash(&self) -> Option<FileHash> {
        self.repo.as_ref().map(FileContent::hash)
    }

    /// Hash of the live file.
    pub fn live_hash(&self) -> Option<FileHash> {
        self.live.as_ref().map(FileContent::hash)
    }

    /// For an in-sync file whose base is missing or stale, the hash to record
    /// (`B = R`); `None` when there is nothing to record.
    pub fn base_to_record(&self) -> Option<FileHash> {
        if self.status != Status::InSync {
            return None;
        }
        self.repo_hash().filter(|r| self.base.as_ref() != Some(r))
    }

    /// Re-reads both sides of `entry` and returns the first one whose hash no longer
    /// matches this inspection (repo first), or `None` when both are unchanged.
    ///
    /// `apply` and `fetch` call this right before writing, so a file edited after it was
    /// inspected (e.g. while the confirmation prompt was open) is never overwritten blindly.
    pub fn changed_side(
        &self,
        entry: &FileEntry,
        target: &Target,
        privileged: &dyn Privileged,
    ) -> Result<Option<Side>> {
        if read_repo(entry)?.as_ref().map(FileContent::hash) != self.repo_hash() {
            return Ok(Some(Side::Repo));
        }
        if read_live(entry, target, privileged)?
            .as_ref()
            .map(FileContent::hash)
            != self.live_hash()
        {
            return Ok(Some(Side::Live));
        }
        Ok(None)
    }
}

/// Reads both sides of `entry`, looks up its base in `state` and classifies it.
pub fn inspect(
    entry: &FileEntry,
    target: &Target,
    state: &State,
    privileged: &dyn Privileged,
) -> Result<Inspection> {
    let repo = read_repo(entry)?;
    let live = read_live(entry, target, privileged)?;
    let base = state.base(&entry.tracked).cloned();
    let status = classify(
        repo.as_ref().map(FileContent::hash).as_ref(),
        live.as_ref().map(FileContent::hash).as_ref(),
        base.as_ref(),
    );
    Ok(Inspection {
        repo,
        live,
        base,
        status,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::testutil::{FakePrivileged, put, target};
    use crate::files::{live_path, repo_path};
    use crate::model::{ModuleName, TrackedPath};

    fn h(s: &str) -> FileHash {
        FileContent::new(s.as_bytes().to_vec(), 0o644).hash()
    }

    fn c(reason: ConflictReason) -> Status {
        Status::Conflict { reason }
    }

    type Case<'a> = (
        Option<&'a FileHash>,
        Option<&'a FileHash>,
        Option<&'a FileHash>,
        Status,
    );

    #[test]
    fn table() {
        let (a, b, x) = (h("a"), h("b"), h("x"));
        let cases: &[Case<'_>] = &[
            // R == L → in-sync (whatever B is).
            (Some(&a), Some(&a), None, Status::InSync),
            (Some(&a), Some(&a), Some(&a), Status::InSync),
            (Some(&a), Some(&a), Some(&x), Status::InSync),
            // L == B, R ≠ B → repo-changed.
            (Some(&a), Some(&b), Some(&b), Status::RepoChanged),
            // R == B, L ≠ B → live-changed.
            (Some(&a), Some(&b), Some(&a), Status::LiveChanged),
            // R, L, B all differ → conflict.
            (Some(&a), Some(&b), Some(&x), c(ConflictReason::BothChanged)),
            // No B, R ≠ L → conflict (first sync).
            (Some(&a), Some(&b), None, c(ConflictReason::FirstSync)),
            // L missing, R present: repo-changed if B absent or B == R, else conflict.
            (Some(&a), None, None, Status::RepoChanged),
            (Some(&a), None, Some(&a), Status::RepoChanged),
            (
                Some(&a),
                None,
                Some(&x),
                c(ConflictReason::LiveMissingRepoChanged),
            ),
            // R missing, L present → live-changed.
            (None, Some(&b), None, Status::LiveChanged),
            (None, Some(&b), Some(&b), Status::LiveChanged),
            (None, Some(&b), Some(&x), Status::LiveChanged),
            // Both missing (vanished after expansion) → nothing to do.
            (None, None, Some(&x), Status::InSync),
        ];
        for &(r, l, base, expected) in cases {
            assert_eq!(classify(r, l, base), expected, "R={r:?} L={l:?} B={base:?}");
        }
    }

    #[test]
    fn mode_only_change_is_a_change() {
        let r = FileContent::new(b"same".to_vec(), 0o755).hash();
        let l = FileContent::new(b"same".to_vec(), 0o644).hash();
        assert_eq!(classify(Some(&r), Some(&l), Some(&l)), Status::RepoChanged);
    }

    #[test]
    fn inspect_reads_both_sides() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let tracked = TrackedPath::Home(".config/a".into());
        let entry = FileEntry {
            module: ModuleName("m".into()),
            repo: repo_path(&tmp.path().join("m"), &tracked).unwrap(),
            live: live_path(&t, &tracked).unwrap(),
            tracked: tracked.clone(),
        };
        let fake = FakePrivileged::default();
        put(&entry.repo, "same\n", 0o644);
        put(&entry.live, "same\n", 0o644);

        let mut state = State::default();
        let i = inspect(&entry, &t, &state, &fake).unwrap();
        assert_eq!(i.status, Status::InSync);
        assert_eq!(i.base_to_record(), i.repo_hash());

        state.record(&tracked, i.repo_hash().unwrap());
        let i = inspect(&entry, &t, &state, &fake).unwrap();
        assert_eq!(i.base_to_record(), None);

        put(&entry.repo, "new\n", 0o644);
        let i = inspect(&entry, &t, &state, &fake).unwrap();
        assert_eq!(i.status, Status::RepoChanged);
        assert_eq!(i.base_to_record(), None);
        assert_eq!(i.live.unwrap().data, b"same\n");
    }

    #[test]
    fn changed_side_detects_edits_after_inspection() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let tracked = TrackedPath::Home(".config/a".into());
        let entry = FileEntry {
            module: ModuleName("m".into()),
            repo: repo_path(&tmp.path().join("m"), &tracked).unwrap(),
            live: live_path(&t, &tracked).unwrap(),
            tracked,
        };
        let fake = FakePrivileged::default();
        put(&entry.repo, "r\n", 0o644);
        put(&entry.live, "l\n", 0o644);
        let i = inspect(&entry, &t, &State::default(), &fake).unwrap();
        assert_eq!(i.changed_side(&entry, &t, &fake).unwrap(), None);

        // Mode-only change of the live side.
        put(&entry.live, "l\n", 0o600);
        assert_eq!(i.changed_side(&entry, &t, &fake).unwrap(), Some(Side::Live));
        put(&entry.live, "l\n", 0o644);
        // Live side removed.
        std::fs::remove_file(&entry.live).unwrap();
        assert_eq!(i.changed_side(&entry, &t, &fake).unwrap(), Some(Side::Live));
        put(&entry.live, "l\n", 0o644);
        // Repo side edited.
        put(&entry.repo, "r2\n", 0o644);
        assert_eq!(i.changed_side(&entry, &t, &fake).unwrap(), Some(Side::Repo));
    }
}
