//! The state store: per-file base hashes at the last sync.
//!
//! Lives at `<root><home>/.local/state/domus/state.json`:
//!
//! ```json
//! { "version": 1, "files": { "~/.config/kitty/kitty.conf": { "hash": "sha256:…" } } }
//! ```

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::ops::{is_missing, write_atomic};
use super::paths::home_in_root;
use super::{FileContent, FileHash, FilesError, Result};
use crate::model::{Target, TrackedPath};

/// The state file format version this build reads and writes.
pub const STATE_VERSION: u64 = 1;

/// One file's record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateEntry {
    /// Hash of the file (content + mode) when repo and live last agreed.
    pub hash: FileHash,
}

/// Base hashes keyed by the tracked path's display form (`~/.config/x`, `/etc/x`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State {
    files: BTreeMap<String, StateEntry>,
}

#[derive(Deserialize)]
struct VersionProbe {
    version: u64,
}

#[derive(Serialize, Deserialize)]
struct OnDisk {
    version: u64,
    #[serde(default)]
    files: BTreeMap<String, StateEntry>,
}

/// Where the state file lives for `target`.
pub fn state_path(target: &Target) -> Result<PathBuf> {
    Ok(home_in_root(target)?.join(".local/state/domus/state.json"))
}

impl State {
    /// Loads the state for `target`; a missing file is an empty state.
    pub fn load(target: &Target) -> Result<Self> {
        Self::load_from(&state_path(target)?)
    }

    /// Loads the state from `path`; a missing file is an empty state.
    pub fn load_from(path: &Path) -> Result<Self> {
        let raw = match fs::read(path) {
            Ok(raw) => raw,
            Err(e) if is_missing(&e) => return Ok(Self::default()),
            Err(e) => return Err(FilesError::io("read", path)(e)),
        };
        let format = |source| FilesError::StateFormat {
            path: path.to_path_buf(),
            source,
        };
        let probe: VersionProbe = serde_json::from_slice(&raw).map_err(format)?;
        if probe.version != STATE_VERSION {
            return Err(FilesError::StateVersion {
                path: path.to_path_buf(),
                found: probe.version,
                expected: STATE_VERSION,
            });
        }
        let disk: OnDisk = serde_json::from_slice(&raw).map_err(format)?;
        Ok(Self { files: disk.files })
    }

    /// Saves the state for `target` atomically, creating parent directories.
    pub fn save(&self, target: &Target) -> Result<()> {
        self.save_to(&state_path(target)?)
    }

    /// Saves the state to `path` atomically, creating parent directories.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        let disk = OnDisk {
            version: STATE_VERSION,
            files: self.files.clone(),
        };
        let mut data =
            serde_json::to_vec_pretty(&disk).map_err(|source| FilesError::StateFormat {
                path: path.to_path_buf(),
                source,
            })?;
        data.push(b'\n');
        write_atomic(path, &FileContent::new(data, 0o644))
    }

    /// The base hash recorded for `tracked`, if any.
    pub fn base(&self, tracked: &TrackedPath) -> Option<&FileHash> {
        self.files.get(&tracked.to_string()).map(|e| &e.hash)
    }

    /// Records `hash` as the base of `tracked`.
    pub fn record(&mut self, tracked: &TrackedPath, hash: FileHash) {
        self.files.insert(tracked.to_string(), StateEntry { hash });
    }

    /// Drops the record of `tracked`, returning its hash.
    pub fn forget(&mut self, tracked: &TrackedPath) -> Option<FileHash> {
        self.files.remove(&tracked.to_string()).map(|e| e.hash)
    }

    /// All records, keyed by display path, in sorted order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &FileHash)> {
        self.files.iter().map(|(k, v)| (k.as_str(), &v.hash))
    }

    /// The recorded paths, sorted. A key that is not a valid tracked path (a hand-edited
    /// state file) is left out with a warning.
    pub fn paths(&self) -> Vec<TrackedPath> {
        self.files
            .keys()
            .filter_map(|key| {
                let parsed = parse_key(key);
                if parsed.is_none() {
                    tracing::warn!("ignoring state record `{key}`: not a `~/…` or `/…` path");
                }
                parsed
            })
            .collect()
    }

    /// Number of records.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Whether there are no records.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

/// Inverse of the key form [`TrackedPath`]'s `Display` gives (`~/x`, `/x`).
fn parse_key(key: &str) -> Option<TrackedPath> {
    let tracked = match key.strip_prefix("~/") {
        Some(rest) => TrackedPath::Home(rest.into()),
        None => TrackedPath::Root(key.strip_prefix('/')?.into()),
    };
    tracked.validate().ok().map(|()| tracked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::testutil::{put, target};

    #[test]
    fn paths_parse_keys_and_skip_invalid_ones() {
        let mut state = State::default();
        state.record(&TrackedPath::Home(".config/x".into()), hash("a"));
        state.record(&TrackedPath::Root("etc/y".into()), hash("b"));
        state
            .files
            .insert("relative".into(), StateEntry { hash: hash("c") });
        state
            .files
            .insert("~/../z".into(), StateEntry { hash: hash("d") });
        assert_eq!(
            state.paths(),
            [
                TrackedPath::Root("etc/y".into()),
                TrackedPath::Home(".config/x".into()),
            ]
        );
    }

    fn hash(s: &str) -> FileHash {
        FileContent::new(s.as_bytes().to_vec(), 0o644).hash()
    }

    #[test]
    fn missing_file_is_empty() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(State::load(&target(tmp.path())).unwrap().is_empty());
    }

    #[test]
    fn path_is_under_home_in_root() {
        assert_eq!(
            state_path(&target(Path::new("/r"))).unwrap(),
            Path::new("/r/home/test/.local/state/domus/state.json")
        );
    }

    #[test]
    fn round_trip_and_format() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let mut state = State::default();
        let kitty = TrackedPath::Home(".config/kitty/kitty.conf".into());
        let sysctl = TrackedPath::Root("etc/sysctl.d/99.conf".into());
        state.record(&kitty, hash("a"));
        state.record(&sysctl, hash("b"));
        state.save(&t).unwrap();

        let loaded = State::load(&t).unwrap();
        assert_eq!(loaded, state);
        assert_eq!(loaded.base(&kitty), Some(&hash("a")));
        assert_eq!(loaded.len(), 2);

        let path = state_path(&t).unwrap();
        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(json["version"], 1);
        assert_eq!(
            json["files"]["~/.config/kitty/kitty.conf"]["hash"],
            hash("a").as_str()
        );
        assert_eq!(
            json["files"]["/etc/sysctl.d/99.conf"]["hash"],
            hash("b").as_str()
        );

        // Only the state file is left in its directory: no temp files.
        let names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["state.json"]);

        let mut loaded = loaded;
        assert_eq!(loaded.forget(&kitty), Some(hash("a")));
        assert_eq!(loaded.base(&kitty), None);
    }

    #[test]
    fn save_replaces_existing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.json");
        let mut state = State::default();
        state.record(&TrackedPath::Home("a".into()), hash("1"));
        state.save_to(&path).unwrap();
        state.record(&TrackedPath::Home("a".into()), hash("2"));
        state.save_to(&path).unwrap();
        assert_eq!(State::load_from(&path).unwrap(), state);
    }

    #[test]
    fn failed_save_keeps_old_file_and_leaves_no_temp() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.json");
        // The destination is a non-empty directory: the rename must fail.
        put(&path.join("blocker"), "x", 0o644);
        assert!(State::default().save_to(&path).is_err());
        let names: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["state.json"]);
        assert!(path.join("blocker").exists());
    }

    #[test]
    fn unknown_version_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.json");
        put(&path, r#"{"version": 2, "files": {"x": 1}}"#, 0o644);
        assert!(matches!(
            State::load_from(&path),
            Err(FilesError::StateVersion { found: 2, .. })
        ));
    }

    #[test]
    fn malformed_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.json");
        put(&path, "{not json", 0o644);
        assert!(matches!(
            State::load_from(&path),
            Err(FilesError::StateFormat { .. })
        ));
        put(&path, r#"{"version": 1, "files": {"x": 1}}"#, 0o644);
        assert!(matches!(
            State::load_from(&path),
            Err(FilesError::StateFormat { .. })
        ));
    }
}
