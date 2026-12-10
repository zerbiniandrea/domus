//! Expansion of a module's `track` list into file-level entries.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use super::ops::is_missing;
use super::privileged::escalation_for;
use super::{EntryKind, FilesError, Privileged, Result, live_path, module_repo_path, repo_path};
use crate::model::{Module, ModuleName, Target, TrackedPath};

/// One tracked regular file, owned by one module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    /// The owning module.
    pub module: ModuleName,
    /// The file-level tracked path (`~/.config/kitty/kitty.conf`).
    pub tracked: TrackedPath,
    /// Its copy in the repo.
    pub repo: PathBuf,
    /// Its live location under the target root.
    pub live: PathBuf,
}

/// Which side of a tracked path a warning is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// The copy under the module's `files/`.
    Repo,
    /// The file under the target root.
    Live,
}

impl fmt::Display for Side {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Repo => "repo",
            Self::Live => "live",
        })
    }
}

/// Something skipped during expansion, to be reported to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpandWarning {
    /// A symlink (at or inside a tracked path): symlinks are not tracked.
    Symlink {
        /// The module tracking it.
        module: ModuleName,
        /// The tracked path of the symlink.
        tracked: TrackedPath,
        /// Which side it is on.
        side: Side,
    },
    /// A fifo, socket or device file.
    Special {
        /// The module tracking it.
        module: ModuleName,
        /// The tracked path of the entry.
        tracked: TrackedPath,
        /// Which side it is on.
        side: Side,
    },
    /// A file on one side and a directory on the other.
    KindMismatch {
        /// The module tracking it.
        module: ModuleName,
        /// The tracked path.
        tracked: TrackedPath,
    },
    /// A `track` entry with a token that has no value: where it lives is unknown.
    Unresolved {
        /// The module tracking it.
        module: ModuleName,
        /// The tracked path, with its tokens.
        tracked: TrackedPath,
        /// The token without a value.
        token: String,
        /// Why it has none.
        reason: String,
    },
    /// A `track` entry that exists on neither side.
    Missing {
        /// The module tracking it.
        module: ModuleName,
        /// The tracked path.
        tracked: TrackedPath,
    },
}

impl fmt::Display for ExpandWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Symlink {
                module,
                tracked,
                side: Side::Live,
            } => write!(
                f,
                "{module}: {tracked} is a symlink (live side), skipped; run `domus adopt` to \
                 replace it with a real file"
            ),
            Self::Symlink {
                module,
                tracked,
                side: Side::Repo,
            } => write!(f, "{module}: {tracked} is a symlink (repo side), skipped"),
            Self::Special {
                module,
                tracked,
                side,
            } => write!(
                f,
                "{module}: {tracked} is not a regular file ({side} side), skipped"
            ),
            Self::KindMismatch { module, tracked } => write!(
                f,
                "{module}: {tracked} is a file on one side and a directory on the other, skipped"
            ),
            Self::Unresolved {
                module,
                tracked,
                token,
                reason,
            } => write!(
                f,
                "{module}: {tracked} skipped: `{{{token}}}` has no value ({reason})"
            ),
            Self::Missing { module, tracked } => {
                write!(f, "{module}: {tracked} exists neither in the repo nor live")
            }
        }
    }
}

/// The result of expanding one or more modules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Expansion {
    /// File-level entries: module order, then path order within a module.
    pub entries: Vec<FileEntry>,
    /// Things that were skipped.
    pub warnings: Vec<ExpandWarning>,
}

/// Expands every enabled module (in the given, resolved order) and checks that no file is
/// owned by two modules.
pub fn expand_enabled<'a>(
    modules: impl IntoIterator<Item = &'a Module>,
    target: &Target,
    privileged: &dyn Privileged,
) -> Result<Expansion> {
    let mut all = Expansion::default();
    // By live path: with tokens, two different tracked paths can be the same file.
    let mut owners: HashMap<PathBuf, ModuleName> = HashMap::new();
    for module in modules {
        let Expansion { entries, warnings } = expand_module(module, target, privileged)?;
        for entry in &entries {
            if let Some(first) = owners.insert(entry.live.clone(), entry.module.clone()) {
                return Err(FilesError::DuplicateOwner {
                    path: entry.tracked.clone(),
                    first,
                    second: entry.module.clone(),
                });
            }
        }
        all.entries.extend(entries);
        all.warnings.extend(warnings);
    }
    Ok(all)
}

/// Expands one module's `track` list into file-level entries (repo side ∪ live side),
/// minus `generated` paths and their descendants, plus one entry per file of its `units/`
/// folder (repo side only: other files in the live unit directory are not picked up).
/// Symlinks and special files are skipped with a warning.
pub fn expand_module(
    module: &Module,
    target: &Target,
    privileged: &dyn Privileged,
) -> Result<Expansion> {
    for g in &module.generated {
        g.validate()?;
    }
    let mut ctx = Ctx {
        module,
        target,
        privileged,
        generated: module
            .generated
            .iter()
            .map(|g| g.resolve_or_keep(&target.tokens))
            .collect(),
        entries: BTreeMap::new(),
        warnings: Vec::new(),
    };
    for tracked in &module.track {
        ctx.expand_tracked(tracked)?;
    }
    for unit in &module.unit_files {
        ctx.expand_unit_file(&unit.tracked())?;
    }
    Ok(Expansion {
        entries: ctx.entries.into_values().collect(),
        warnings: ctx.warnings,
    })
}

struct Ctx<'a> {
    module: &'a Module,
    target: &'a Target,
    privileged: &'a dyn Privileged,
    /// The module's `generated` entries with their tokens' values, as a token can stand
    /// for a folder that a `track` entry names directly.
    generated: Vec<TrackedPath>,
    entries: BTreeMap<TrackedPath, FileEntry>,
    warnings: Vec<ExpandWarning>,
}

impl Ctx<'_> {
    fn is_generated(&self, tracked: &TrackedPath) -> bool {
        let tracked = tracked.resolve_or_keep(&self.target.tokens);
        self.generated.iter().any(|g| tracked.is_within(g))
    }

    fn expand_tracked(&mut self, tracked: &TrackedPath) -> Result<()> {
        if self.is_generated(tracked) {
            return Ok(());
        }
        let repo = repo_path(&self.module.dir, tracked)?;
        let live = match live_path(self.target, tracked) {
            Err(FilesError::Unresolved {
                path,
                token,
                reason,
            }) => {
                self.warnings.push(ExpandWarning::Unresolved {
                    module: self.module.name.clone(),
                    tracked: path,
                    token,
                    reason,
                });
                return Ok(());
            }
            live => live?,
        };
        let esc = escalation_for(self.target, &live, self.privileged);
        let repo_kind = kind_of(&repo, None)?;
        let live_kind = kind_of(&live, esc)?;

        let is_dir = |k: Option<EntryKind>| k == Some(EntryKind::Dir);
        if !is_dir(repo_kind) && !is_dir(live_kind) {
            if repo_kind.is_none() && live_kind.is_none() {
                self.warnings.push(ExpandWarning::Missing {
                    module: self.module.name.clone(),
                    tracked: tracked.clone(),
                });
            } else {
                self.consider(tracked, repo_kind, live_kind)?;
            }
            return Ok(());
        }
        if !matches!(repo_kind, None | Some(EntryKind::Dir))
            || !matches!(live_kind, None | Some(EntryKind::Dir))
        {
            // A directory on one side, something else on the other.
            return self.consider(tracked, repo_kind, live_kind);
        }

        // Generated paths below this directory, relative to it, to prune the walk.
        let dir = tracked.resolve_or_keep(&self.target.tokens);
        let pruned: Vec<PathBuf> = self
            .generated
            .iter()
            .filter(|g| g.is_within(&dir))
            .filter_map(|g| g.rel().strip_prefix(dir.rel()).ok())
            .map(Path::to_path_buf)
            .collect();
        let mut both: BTreeMap<PathBuf, (Option<EntryKind>, Option<EntryKind>)> = BTreeMap::new();
        if is_dir(repo_kind) {
            for (rel, kind) in list_dir(&repo, &pruned, None)? {
                both.entry(rel).or_default().0 = Some(kind);
            }
        }
        if is_dir(live_kind) {
            for (rel, kind) in list_dir(&live, &pruned, esc)? {
                both.entry(rel).or_default().1 = Some(kind);
            }
        }

        // Paths that are a file on one side and a directory on the other: skip them and
        // everything below.
        let mut mismatched: BTreeSet<PathBuf> = BTreeSet::new();
        for (rel, (r, l)) in &both {
            if mismatched.iter().any(|m| rel.starts_with(m)) {
                continue;
            }
            let child = tracked.join(rel);
            match (r, l) {
                (Some(EntryKind::Dir), None | Some(EntryKind::Dir))
                | (None, Some(EntryKind::Dir)) => {}
                (Some(EntryKind::Dir), Some(_)) | (Some(_), Some(EntryKind::Dir)) => {
                    mismatched.insert(rel.clone());
                    self.consider(&child, *r, *l)?;
                }
                _ => self.consider(&child, *r, *l)?,
            }
        }
        Ok(())
    }

    /// A unit file: a single file, whatever the live side holds around it.
    fn expand_unit_file(&mut self, tracked: &TrackedPath) -> Result<()> {
        let repo = module_repo_path(self.module, tracked)?;
        let live = live_path(self.target, tracked)?;
        let repo_kind = kind_of(&repo, None)?;
        let live_kind = kind_of(&live, escalation_for(self.target, &live, self.privileged))?;
        if repo_kind.is_none() && live_kind.is_none() {
            // Removed from the repo since the config was loaded.
            self.warnings.push(ExpandWarning::Missing {
                module: self.module.name.clone(),
                tracked: tracked.clone(),
            });
            return Ok(());
        }
        self.consider(tracked, repo_kind, live_kind)
    }

    /// Decides what to do with a non-directory (or mismatched) path.
    fn consider(
        &mut self,
        tracked: &TrackedPath,
        repo: Option<EntryKind>,
        live: Option<EntryKind>,
    ) -> Result<()> {
        if self.is_generated(tracked) {
            return Ok(());
        }
        let module = || self.module.name.clone();
        let mut skipped = false;
        for (kind, side) in [(repo, Side::Repo), (live, Side::Live)] {
            let warning = match kind {
                Some(EntryKind::Symlink) => ExpandWarning::Symlink {
                    module: module(),
                    tracked: tracked.clone(),
                    side,
                },
                Some(EntryKind::Other) => ExpandWarning::Special {
                    module: module(),
                    tracked: tracked.clone(),
                    side,
                },
                _ => continue,
            };
            self.warnings.push(warning);
            skipped = true;
        }
        if skipped {
            return Ok(());
        }
        if repo == Some(EntryKind::Dir) || live == Some(EntryKind::Dir) {
            self.warnings.push(ExpandWarning::KindMismatch {
                module: module(),
                tracked: tracked.clone(),
            });
            return Ok(());
        }
        let entry = FileEntry {
            module: module(),
            tracked: tracked.clone(),
            repo: module_repo_path(self.module, tracked)?,
            live: live_path(self.target, tracked)?,
        };
        self.entries.insert(tracked.clone(), entry);
        Ok(())
    }
}

fn kind_from(ft: fs::FileType) -> EntryKind {
    if ft.is_symlink() {
        EntryKind::Symlink
    } else if ft.is_dir() {
        EntryKind::Dir
    } else if ft.is_file() {
        EntryKind::File
    } else {
        EntryKind::Other
    }
}

/// Kind of `path` without following symlinks; `None` when missing.
pub(crate) fn kind_of(path: &Path, esc: Option<&dyn Privileged>) -> Result<Option<EntryKind>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(kind_from(meta.file_type()))),
        Err(e) if is_missing(&e) => Ok(None),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => match esc {
            Some(p) => p.kind(path),
            None => Err(FilesError::io("inspect", path)(e)),
        },
        Err(e) => Err(FilesError::io("inspect", path)(e)),
    }
}

/// Every entry below `dir` (relative paths), not following symlinks and not descending
/// into `pruned` subpaths. Falls back to `esc` when a directory cannot be read.
fn list_dir(
    dir: &Path,
    pruned: &[PathBuf],
    esc: Option<&dyn Privileged>,
) -> Result<Vec<(PathBuf, EntryKind)>> {
    let is_pruned = |rel: &Path| pruned.iter().any(|p| rel.starts_with(p));
    let mut out = Vec::new();
    let walk = WalkDir::new(dir)
        .min_depth(1)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            e.path()
                .strip_prefix(dir)
                .map_or(true, |rel| !is_pruned(rel))
        });
    for item in walk {
        match item {
            Ok(e) => {
                if let Ok(rel) = e.path().strip_prefix(dir) {
                    out.push((rel.to_path_buf(), kind_from(e.file_type())));
                }
            }
            Err(err) => {
                let path = err.path().unwrap_or(dir).to_path_buf();
                let io = err
                    .into_io_error()
                    .unwrap_or_else(|| io::Error::other("filesystem loop while walking directory"));
                if is_missing(&io) {
                    // Vanished while walking.
                    continue;
                }
                if io.kind() == io::ErrorKind::PermissionDenied
                    && let Some(p) = esc
                {
                    let mut all = p.list(dir)?;
                    all.retain(|(rel, _)| !is_pruned(rel));
                    return Ok(all);
                }
                return Err(FilesError::io("read directory", path)(io));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::files::testutil::{FakePrivileged, put, target};

    fn module(name: &str, dir: &Path, track: &[&str], generated: &[&str]) -> Module {
        let parse = |s: &&str| match s.strip_prefix("~/") {
            Some(rest) => TrackedPath::Home(rest.into()),
            None => TrackedPath::Root(s.trim_start_matches('/').into()),
        };
        Module {
            name: ModuleName(name.into()),
            dir: dir.join("cfg/modules").join(name),
            description: "test".into(),
            track: track.iter().map(parse).collect(),
            generated: generated.iter().map(parse).collect(),
            ..Module::default()
        }
    }

    fn tracked(e: &Expansion) -> Vec<String> {
        e.entries.iter().map(|e| e.tracked.to_string()).collect()
    }

    #[test]
    fn single_files_on_either_side() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let m = module("m", tmp.path(), &["~/a", "/etc/b", "~/c"], &[]);
        put(&m.dir.join("files/home/a"), "a", 0o644);
        put(&tmp.path().join("etc/b"), "b", 0o644);
        put(&m.dir.join("files/home/c"), "c", 0o644);
        put(&tmp.path().join("home/test/c"), "c", 0o644);

        let e = expand_module(&m, &t, &FakePrivileged::default()).unwrap();
        assert_eq!(tracked(&e), ["~/a", "~/c", "/etc/b"]);
        assert_eq!(e.warnings, vec![]);
        let b = &e.entries[2];
        assert_eq!(b.repo, m.dir.join("files/root/etc/b"));
        assert_eq!(b.live, tmp.path().join("etc/b"));
        assert_eq!(b.module, m.name);
    }

    #[test]
    fn tokens_resolve_live_and_stay_in_the_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let mut t = target(tmp.path());
        t.tokens.insert(
            "profile",
            crate::model::TokenValue::Found("abc.default".into()),
        );
        t.tokens.insert(
            "gone",
            crate::model::TokenValue::Missing {
                reason: "`./x.sh` printed nothing".into(),
            },
        );
        let m = module(
            "m",
            tmp.path(),
            &["~/ff/{profile}/chrome", "~/ff/{gone}/user.js"],
            &[],
        );
        put(
            &m.dir.join("files/home/ff/{profile}/chrome/a.css"),
            "a",
            0o644,
        );
        put(
            &tmp.path().join("home/test/ff/abc.default/chrome/b.css"),
            "b",
            0o644,
        );

        let e = expand_module(&m, &t, &FakePrivileged::default()).unwrap();
        assert_eq!(
            tracked(&e),
            ["~/ff/{profile}/chrome/a.css", "~/ff/{profile}/chrome/b.css"]
        );
        assert_eq!(
            e.entries[1].live,
            tmp.path().join("home/test/ff/abc.default/chrome/b.css")
        );
        assert_eq!(
            e.entries[1].repo,
            m.dir.join("files/home/ff/{profile}/chrome/b.css")
        );
        assert_eq!(
            e.warnings,
            [ExpandWarning::Unresolved {
                module: m.name.clone(),
                tracked: TrackedPath::Home("ff/{gone}/user.js".into()),
                token: "gone".into(),
                reason: "`./x.sh` printed nothing".into(),
            }]
        );
    }

    #[test]
    fn generated_tokens_match_the_folders_they_stand_for() {
        let tmp = tempfile::tempdir().unwrap();
        let mut t = target(tmp.path());
        t.tokens
            .insert("p", crate::model::TokenValue::Found("abc".into()));
        let m = module("m", tmp.path(), &["~/ff"], &["~/ff/{p}/cache"]);
        put(&tmp.path().join("home/test/ff/abc/cache/x"), "x", 0o644);
        put(&tmp.path().join("home/test/ff/abc/user.js"), "u", 0o644);
        let e = expand_module(&m, &t, &FakePrivileged::default()).unwrap();
        assert_eq!(tracked(&e), ["~/ff/abc/user.js"]);
    }

    #[test]
    fn one_live_file_under_two_tracked_paths_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let mut t = target(tmp.path());
        t.tokens
            .insert("p", crate::model::TokenValue::Found("abc".into()));
        let a = module("a", tmp.path(), &["~/ff/{p}/user.js"], &[]);
        let b = module("b", tmp.path(), &["~/ff/abc/user.js"], &[]);
        put(&tmp.path().join("home/test/ff/abc/user.js"), "u", 0o644);
        let err = expand_enabled([&a, &b], &t, &FakePrivileged::default()).unwrap_err();
        assert_eq!(
            err.to_string(),
            "~/ff/abc/user.js is tracked by both `a` and `b`"
        );
    }

    #[test]
    fn directories_union_both_sides() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let m = module("m", tmp.path(), &["~/.config/app"], &[]);
        let repo = m.dir.join("files/home/.config/app");
        let live = tmp.path().join("home/test/.config/app");
        put(&repo.join("both.conf"), "x", 0o644);
        put(&live.join("both.conf"), "y", 0o644);
        put(&repo.join("sub/repo-only"), "x", 0o644);
        put(&live.join("sub/deeper/live-only"), "x", 0o644);
        fs::create_dir_all(live.join("empty")).unwrap();

        let e = expand_module(&m, &t, &FakePrivileged::default()).unwrap();
        assert_eq!(
            tracked(&e),
            [
                "~/.config/app/both.conf",
                "~/.config/app/sub/deeper/live-only",
                "~/.config/app/sub/repo-only",
            ]
        );
        assert_eq!(e.warnings, vec![]);
    }

    #[test]
    fn directory_only_on_one_side() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let m = module("m", tmp.path(), &["~/live", "/etc/repo.d"], &[]);
        put(&tmp.path().join("home/test/live/x"), "x", 0o644);
        put(&m.dir.join("files/root/etc/repo.d/y"), "y", 0o644);
        let e = expand_module(&m, &t, &FakePrivileged::default()).unwrap();
        assert_eq!(tracked(&e), ["~/live/x", "/etc/repo.d/y"]);
    }

    #[test]
    fn generated_paths_are_excluded() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let m = module(
            "m",
            tmp.path(),
            &["~/.config/hypr", "~/.config/gen-file"],
            &[
                "~/.config/hypr/noctalia.lua",
                "~/.config/hypr/cache",
                "~/.config/gen-file",
            ],
        );
        let live = tmp.path().join("home/test/.config/hypr");
        put(&live.join("hyprland.conf"), "x", 0o644);
        put(&live.join("noctalia.lua"), "x", 0o644);
        put(&live.join("cache/a/b"), "x", 0o644);
        symlink("nowhere", live.join("cache/link")).unwrap();
        put(
            &m.dir.join("files/home/.config/hypr/noctalia.lua"),
            "x",
            0o644,
        );
        put(&tmp.path().join("home/test/.config/gen-file"), "x", 0o644);

        let e = expand_module(&m, &t, &FakePrivileged::default()).unwrap();
        assert_eq!(tracked(&e), ["~/.config/hypr/hyprland.conf"]);
        // Nothing inside generated paths is reported, not even symlinks.
        assert!(e.warnings.is_empty(), "{:?}", e.warnings);
    }

    #[test]
    fn symlinks_are_skipped_with_warnings() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let m = module("m", tmp.path(), &["~/d", "~/top-link"], &[]);
        let live = tmp.path().join("home/test");
        put(&live.join("d/real"), "x", 0o644);
        symlink("real", live.join("d/link")).unwrap();
        fs::create_dir_all(live.join("d/realdir")).unwrap();
        put(&live.join("d/realdir/inner"), "x", 0o644);
        symlink(live.join("d/realdir"), live.join("d/dirlink")).unwrap();
        symlink("d/real", live.join("top-link")).unwrap();
        // A file in the repo that is a symlink live: skipped, not overwritten.
        put(&m.dir.join("files/home/d/link"), "x", 0o644);

        let e = expand_module(&m, &t, &FakePrivileged::default()).unwrap();
        assert_eq!(tracked(&e), ["~/d/real", "~/d/realdir/inner"]);
        let shown: Vec<String> = e.warnings.iter().map(ToString::to_string).collect();
        assert_eq!(
            shown,
            [
                "m: ~/d/dirlink is a symlink (live side), skipped; run `domus adopt` to \
                 replace it with a real file",
                "m: ~/d/link is a symlink (live side), skipped; run `domus adopt` to replace \
                 it with a real file",
                "m: ~/top-link is a symlink (live side), skipped; run `domus adopt` to \
                 replace it with a real file",
            ]
        );
    }

    #[test]
    fn kind_mismatch_and_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let m = module("m", tmp.path(), &["~/x", "~/d", "~/gone"], &[]);
        put(&m.dir.join("files/home/x"), "file", 0o644);
        put(&tmp.path().join("home/test/x/inner"), "dir", 0o644);
        put(&m.dir.join("files/home/d/sub"), "file", 0o644);
        put(&tmp.path().join("home/test/d/sub/inner"), "dir", 0o644);
        put(&tmp.path().join("home/test/d/ok"), "ok", 0o644);

        let e = expand_module(&m, &t, &FakePrivileged::default()).unwrap();
        assert_eq!(tracked(&e), ["~/d/ok"]);
        assert_eq!(
            e.warnings,
            [
                ExpandWarning::KindMismatch {
                    module: m.name.clone(),
                    tracked: TrackedPath::Home("x".into()),
                },
                ExpandWarning::KindMismatch {
                    module: m.name.clone(),
                    tracked: TrackedPath::Home("d/sub".into()),
                },
                ExpandWarning::Missing {
                    module: m.name.clone(),
                    tracked: TrackedPath::Home("gone".into()),
                },
            ]
        );
    }

    #[test]
    fn overlapping_tracks_in_one_module_are_deduplicated() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let m = module("m", tmp.path(), &["~/d", "~/d/a"], &[]);
        put(&tmp.path().join("home/test/d/a"), "x", 0o644);
        let e = expand_module(&m, &t, &FakePrivileged::default()).unwrap();
        assert_eq!(tracked(&e), ["~/d/a"]);
    }

    #[test]
    fn invalid_paths_are_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let m = module("m", tmp.path(), &["~/../escape"], &[]);
        assert!(matches!(
            expand_module(&m, &t, &FakePrivileged::default()),
            Err(FilesError::InvalidPath { .. })
        ));
    }

    #[test]
    fn ownership_conflict_names_both_modules() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let a = module("a", tmp.path(), &["~/.config"], &[]);
        let b = module("b", tmp.path(), &["~/.config/shared"], &[]);
        let c = module("c", tmp.path(), &["~/.config/other"], &[]);
        put(&tmp.path().join("home/test/.config/shared"), "x", 0o644);
        put(&tmp.path().join("home/test/.config/mine"), "x", 0o644);
        let fake = FakePrivileged::default();

        let err = expand_enabled([&a, &b], &t, &fake).unwrap_err();
        assert!(matches!(
            &err,
            FilesError::DuplicateOwner { first, second, .. }
                if first.0 == "a" && second.0 == "b"
        ));
        assert_eq!(
            err.to_string(),
            "~/.config/shared is tracked by both `a` and `b`"
        );

        // At this level, overlapping tracked dirs only fail when a file is claimed twice
        // (config loading already rejects any overlap between enabled modules).
        put(&c.dir.join("files/home/.config/other"), "x", 0o644);
        let ok = expand_enabled([&b, &c], &t, &fake).unwrap();
        assert_eq!(tracked(&ok), ["~/.config/shared", "~/.config/other"]);
        assert_eq!(fake.calls(), vec![]);
    }

    #[test]
    fn unit_files_are_tracked_from_the_repo_side_only() {
        use crate::model::{UnitFile, UnitScope};
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let mut m = module("m", tmp.path(), &[], &[]);
        for (scope, rel) in [
            (UnitScope::User, "backup.timer"),
            (UnitScope::User, "backup.service.d/override.conf"),
            (UnitScope::User, "linked.timer"),
            (UnitScope::System, "sddm.service.d/override.conf"),
        ] {
            put(
                &m.dir.join("units").join(scope.name()).join(rel),
                "x",
                0o644,
            );
            m.unit_files.push(UnitFile {
                scope,
                rel: rel.into(),
            });
        }
        let live = tmp.path().join("home/test/.config/systemd/user");
        put(&live.join("backup.timer"), "old", 0o644);
        // Live-only files around them are not picked up: enable links, other units.
        fs::create_dir_all(live.join("timers.target.wants")).unwrap();
        symlink(
            "../backup.timer",
            live.join("timers.target.wants/backup.timer"),
        )
        .unwrap();
        put(&live.join("other.service"), "x", 0o644);
        put(&live.join("backup.service.d/local.conf"), "x", 0o644);
        // A stow link where a unit file belongs: reported, adoptable.
        symlink("/nowhere", live.join("linked.timer")).unwrap();

        let e = expand_module(&m, &t, &FakePrivileged::default()).unwrap();
        assert_eq!(
            tracked(&e),
            [
                "~/.config/systemd/user/backup.service.d/override.conf",
                "~/.config/systemd/user/backup.timer",
                "/etc/systemd/system/sddm.service.d/override.conf",
            ]
        );
        assert_eq!(e.entries[1].repo, m.dir.join("units/user/backup.timer"));
        assert_eq!(e.entries[1].live, live.join("backup.timer"));
        assert_eq!(
            e.entries[2].repo,
            m.dir.join("units/system/sddm.service.d/override.conf")
        );
        assert_eq!(
            e.warnings,
            [ExpandWarning::Symlink {
                module: m.name.clone(),
                tracked: TrackedPath::Home(".config/systemd/user/linked.timer".into()),
                side: Side::Live,
            }]
        );
    }
}
