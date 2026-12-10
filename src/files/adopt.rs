//! `adopt`: replace live symlinks (a GNU stow farm) at or under tracked paths with real
//! copies of what they point to. See docs/src/stow.md.
//!
//! Two steps, so that `--dry-run` shows exactly what would happen:
//!
//! 1. [`scan`] finds the symlinks, resolves them *inside the target root* and reads the
//!    content they stand for into an [`Adoption`] (or reports an [`AdoptSkip`]).
//! 2. [`materialize`] replaces one symlink with that content: a file is written next to
//!    the link and renamed over it; a directory is built in a temp directory next to the
//!    link, then the link is removed and the temp directory renamed in its place.
//!
//! Symlink targets are only ever read, never modified.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::expand::kind_of;
use super::ops::{is_missing, read_file, write_atomic, write_privileged};
use super::privileged::escalation_for;
use super::{EntryKind, FileContent, FilesError, Privileged, Result};
use crate::model::{Module, ModuleName, Target, TrackedPath};

/// Symlinks followed while resolving one path before giving up (like the kernel's limit).
const MAX_HOPS: usize = 40;

/// One symlink to replace, with the content that replaces it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adoption {
    /// The module whose tracked path contains the symlink.
    pub module: ModuleName,
    /// The tracked path of the symlink itself.
    pub tracked: TrackedPath,
    /// Its live location.
    pub link: PathBuf,
    /// What the link points to, as stored in the link.
    pub link_target: PathBuf,
    /// The fully resolved target (no symlinks), under the target root.
    pub source: PathBuf,
    /// What will stand in place of the link.
    pub content: Materialized,
}

/// The real content that replaces a symlink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Materialized {
    /// A regular file.
    File(FileContent),
    /// A directory: its mode and everything below it, parents before children.
    Dir {
        /// Permission bits of the directory.
        mode: u32,
        /// Subdirectories and files, relative to the directory.
        items: Vec<DirItem>,
    },
}

/// An entry of a materialised directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirItem {
    /// A subdirectory.
    Dir {
        /// Relative to the materialised directory.
        rel: PathBuf,
        /// Permission bits.
        mode: u32,
    },
    /// A regular file.
    File {
        /// Relative to the materialised directory.
        rel: PathBuf,
        /// Content and mode.
        content: FileContent,
    },
}

impl Adoption {
    /// Every regular file this adoption produces, with its tracked path.
    pub fn files(&self) -> Vec<(TrackedPath, &FileContent)> {
        match &self.content {
            Materialized::File(c) => vec![(self.tracked.clone(), c)],
            Materialized::Dir { items, .. } => items
                .iter()
                .filter_map(|i| match i {
                    DirItem::File { rel, content } => Some((self.tracked.join(rel), content)),
                    DirItem::Dir { .. } => None,
                })
                .collect(),
        }
    }
}

/// Why a symlink (or a tracked path) was left alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// The link points to something that does not exist.
    Dangling {
        /// What the link points to, as stored in the link.
        target: PathBuf,
    },
    /// Resolving the link never ends, or it points to a directory being copied.
    Loop {
        /// What the link points to, as stored in the link.
        target: PathBuf,
    },
    /// The link (or an entry being copied) is a fifo, socket or device.
    NotRegular,
    /// A directory above the tracked path is a symlink: replacing it would also copy
    /// files domus does not track, so it is left to the user.
    AncestorSymlink {
        /// The symlinked directory.
        ancestor: TrackedPath,
    },
}

impl fmt::Display for SkipReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dangling { target } => {
                write!(f, "dangling symlink to {}", target.display())
            }
            Self::Loop { target } => write!(f, "symlink loop through {}", target.display()),
            Self::NotRegular => f.write_str("not a regular file, directory or symlink to one"),
            Self::AncestorSymlink { ancestor } => write!(
                f,
                "{ancestor} is a symlink above the tracked path; replace it by hand"
            ),
        }
    }
}

/// Something [`scan`] left alone, to report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptSkip {
    /// The module whose tracked path it is in.
    pub module: ModuleName,
    /// The affected tracked path.
    pub tracked: TrackedPath,
    /// Why.
    pub reason: SkipReason,
}

/// What [`scan`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdoptScan {
    /// Symlinks to replace, in path order per scanned path.
    pub adoptions: Vec<Adoption>,
    /// Things left alone.
    pub skipped: Vec<AdoptSkip>,
}

/// Finds the symlinks to adopt at or below `at`, which lies within `track`, one of
/// `module`'s `track` entries.
///
/// Considered: every component from `track` down to `at`, and, when `at` is a real
/// directory, every symlink below it (except in `generated` paths). A symlinked directory
/// *above* `track` is reported ([`SkipReason::AncestorSymlink`]) and nothing is adopted.
pub fn scan(
    module: &Module,
    track: &TrackedPath,
    at: &TrackedPath,
    target: &Target,
    privileged: &dyn Privileged,
    out: &mut AdoptScan,
) -> Result<()> {
    track.validate()?;
    at.validate()?;
    let ctx = Ctx {
        module,
        target,
        privileged,
    };
    if ctx.is_generated(at) {
        return Ok(());
    }
    // A token without a value: the plan already warns that the path is skipped.
    let Ok(resolved) = at.resolve(&target.tokens) else {
        return Ok(());
    };
    let base = at.base(target)?;
    let track_len = track.rel().components().count();
    let total = at.rel().components().count();
    // The tracked path keeps its tokens; the live one has their values.
    let mut rel = PathBuf::new();
    let mut live = base;
    for (i, (c, value)) in at
        .rel()
        .components()
        .zip(resolved.rel().components())
        .enumerate()
    {
        rel.push(c);
        live.push(value);
        let tracked = at.with_rel(rel.clone());
        match kind_of(&live, escalation_for(target, &live, privileged))? {
            Some(EntryKind::Symlink) if i + 1 < track_len && is_private_alias(at, i, &live) => {}
            Some(EntryKind::Symlink) if i + 1 < track_len => {
                out.skipped.push(AdoptSkip {
                    module: module.name.clone(),
                    tracked: at.clone(),
                    reason: SkipReason::AncestorSymlink { ancestor: tracked },
                });
                return Ok(());
            }
            Some(EntryKind::Symlink) => return ctx.adopt_link(&tracked, &live, out),
            Some(EntryKind::Dir) if i + 1 == total => return ctx.walk(&tracked, &live, out),
            Some(EntryKind::Dir) => {}
            // Missing, or a file: nothing (more) to look at.
            _ => return Ok(()),
        }
    }
    Ok(())
}

/// Whether `live`, component `i` of `at`, is one of macOS's system aliases: a top-level
/// `/<name>` symlink to `private/<name>` (`/etc`, `/var`, `/tmp`). It is followed like a
/// directory instead of being reported, so `/etc/…` paths work as written.
fn is_private_alias(at: &TrackedPath, i: usize, live: &Path) -> bool {
    let (TrackedPath::Root(rel), 0) = (at, i) else {
        return false;
    };
    let Some(name) = rel.components().next() else {
        return false;
    };
    let alias = Path::new("private").join(name);
    fs::read_link(live).is_ok_and(|t| t == alias || t == Path::new("/").join(&alias))
}

struct Ctx<'a> {
    module: &'a Module,
    target: &'a Target,
    privileged: &'a dyn Privileged,
}

impl Ctx<'_> {
    fn is_generated(&self, tracked: &TrackedPath) -> bool {
        let tokens = &self.target.tokens;
        let tracked = tracked.resolve_or_keep(tokens);
        self.module
            .generated
            .iter()
            .any(|g| tracked.is_within(&g.resolve_or_keep(tokens)))
    }

    fn esc(&self, path: &Path) -> Option<&dyn Privileged> {
        escalation_for(self.target, path, self.privileged)
    }

    fn skip(&self, out: &mut AdoptScan, tracked: TrackedPath, reason: SkipReason) {
        out.skipped.push(AdoptSkip {
            module: self.module.name.clone(),
            tracked,
            reason,
        });
    }

    /// Looks for symlinks below the real directory `dir`.
    fn walk(&self, tracked: &TrackedPath, dir: &Path, out: &mut AdoptScan) -> Result<()> {
        for (name, kind) in read_dir_kinds(dir, self.esc(dir))? {
            let child = tracked.join(&name);
            if self.is_generated(&child) {
                continue;
            }
            let path = dir.join(&name);
            match kind {
                EntryKind::Symlink => self.adopt_link(&child, &path, out)?,
                EntryKind::Dir => self.walk(&child, &path, out)?,
                EntryKind::File | EntryKind::Other => {}
            }
        }
        Ok(())
    }

    /// Resolves the symlink `link` and reads what it stands for.
    fn adopt_link(&self, tracked: &TrackedPath, link: &Path, out: &mut AdoptScan) -> Result<()> {
        let link_target = fs::read_link(link).map_err(FilesError::io("read link", link))?;
        let (source, kind) = match self.resolve_link(link, &link_target)? {
            Ok(resolved) => resolved,
            Err(reason) => {
                self.skip(out, tracked.clone(), reason);
                return Ok(());
            }
        };
        let content = if kind == EntryKind::Dir {
            let mut items = Vec::new();
            let mut chain = vec![source.clone()];
            let mut nested = Vec::new();
            self.collect_dir(&source, Path::new(""), &mut chain, &mut items, &mut nested)?;
            for (rel, reason) in nested {
                self.skip(out, tracked.join(rel), reason);
            }
            Materialized::Dir {
                mode: dir_mode(&source)?,
                items,
            }
        } else if let Some(c) = read_file(&source, self.esc(&source))? {
            Materialized::File(c)
        } else {
            // Vanished since it was resolved.
            let reason = SkipReason::Dangling {
                target: link_target,
            };
            self.skip(out, tracked.clone(), reason);
            return Ok(());
        };
        out.adoptions.push(Adoption {
            module: self.module.name.clone(),
            tracked: tracked.clone(),
            link: link.to_path_buf(),
            link_target,
            source,
            content,
        });
        Ok(())
    }

    /// Resolves the symlink `link` (pointing to `link_target`) to a real file or
    /// directory, or says why it cannot be adopted.
    fn resolve_link(
        &self,
        link: &Path,
        link_target: &Path,
    ) -> Result<Result<(PathBuf, EntryKind), SkipReason>> {
        let dangling = || SkipReason::Dangling {
            target: link_target.to_path_buf(),
        };
        let real = match resolve_in_root(&self.target.root, link)? {
            Resolution::Real(p) => p,
            Resolution::Dangling => return Ok(Err(dangling())),
            Resolution::Loop => {
                return Ok(Err(SkipReason::Loop {
                    target: link_target.to_path_buf(),
                }));
            }
        };
        Ok(match kind_of(&real, self.esc(&real))? {
            Some(kind @ (EntryKind::File | EntryKind::Dir)) => Ok((real, kind)),
            None => Err(dangling()),
            Some(EntryKind::Symlink | EntryKind::Other) => Err(SkipReason::NotRegular),
        })
    }

    /// Reads the real directory `dir` recursively into `items` (paths relative to the
    /// materialised directory, prefixed by `prefix`), following symlinks to files and
    /// directories. `chain` holds the real directories being copied, to detect loops.
    fn collect_dir(
        &self,
        dir: &Path,
        prefix: &Path,
        chain: &mut Vec<PathBuf>,
        items: &mut Vec<DirItem>,
        skipped: &mut Vec<(PathBuf, SkipReason)>,
    ) -> Result<()> {
        for (name, kind) in read_dir_kinds(dir, self.esc(dir))? {
            let path = dir.join(&name);
            let rel = prefix.join(&name);
            let (real, kind) = if kind == EntryKind::Symlink {
                let link_target =
                    fs::read_link(&path).map_err(FilesError::io("read link", &path))?;
                match self.resolve_link(&path, &link_target)? {
                    Ok((real, EntryKind::Dir)) if chain.iter().any(|c| c.starts_with(&real)) => {
                        let reason = SkipReason::Loop {
                            target: link_target,
                        };
                        skipped.push((rel, reason));
                        continue;
                    }
                    Ok(resolved) => resolved,
                    Err(reason) => {
                        skipped.push((rel, reason));
                        continue;
                    }
                }
            } else {
                (path, kind)
            };
            match kind {
                EntryKind::File => {
                    // Vanished since listing: nothing to copy.
                    if let Some(content) = read_file(&real, self.esc(&real))? {
                        items.push(DirItem::File { rel, content });
                    }
                }
                EntryKind::Dir => {
                    items.push(DirItem::Dir {
                        rel: rel.clone(),
                        mode: dir_mode(&real)?,
                    });
                    chain.push(real.clone());
                    let r = self.collect_dir(&real, &rel, chain, items, skipped);
                    chain.pop();
                    r?;
                }
                EntryKind::Symlink | EntryKind::Other => {
                    skipped.push((rel, SkipReason::NotRegular));
                }
            }
        }
        Ok(())
    }
}

fn dir_mode(dir: &Path) -> Result<u32> {
    fs::metadata(dir)
        .map(|m| m.permissions().mode() & 0o7777)
        .map_err(FilesError::io("inspect", dir))
}

/// The entries directly in `dir` with their kinds (not following symlinks), sorted by
/// name. Falls back to `esc` when the directory cannot be read.
fn read_dir_kinds(dir: &Path, esc: Option<&dyn Privileged>) -> Result<Vec<(OsString, EntryKind)>> {
    let mut out = Vec::new();
    match fs::read_dir(dir) {
        Ok(entries) => {
            for e in entries {
                let e = e.map_err(FilesError::io("read directory", dir))?;
                let ft = e.file_type().map_err(FilesError::io("inspect", e.path()))?;
                let kind = if ft.is_symlink() {
                    EntryKind::Symlink
                } else if ft.is_dir() {
                    EntryKind::Dir
                } else if ft.is_file() {
                    EntryKind::File
                } else {
                    EntryKind::Other
                };
                out.push((e.file_name(), kind));
            }
        }
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied && esc.is_some() => {
            for (rel, kind) in esc.map(|p| p.list(dir)).transpose()?.unwrap_or_default() {
                let mut comps = rel.components();
                if let (Some(Component::Normal(name)), None) = (comps.next(), comps.next()) {
                    out.push((name.to_os_string(), kind));
                }
            }
        }
        Err(e) => return Err(FilesError::io("read directory", dir)(e)),
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// The outcome of resolving a path inside a root.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Resolution {
    /// The resolved path, free of symlinks, under the root.
    Real(PathBuf),
    /// Some component does not exist (or is not a directory).
    Dangling,
    /// Too many symlinks.
    Loop,
}

enum Part {
    Up,
    Name(OsString),
}

fn parts(path: &Path) -> Vec<Part> {
    path.components()
        .filter_map(|c| match c {
            Component::ParentDir => Some(Part::Up),
            Component::Normal(n) => Some(Part::Name(n.to_os_string())),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => None,
        })
        .collect()
}

/// Resolves every symlink in `path` (which must be under `root`) as if `root` were `/`:
/// absolute link targets and `..` never leave the root. With root `/` this is ordinary
/// path resolution.
fn resolve_in_root(root: &Path, path: &Path) -> Result<Resolution> {
    let rel = path
        .strip_prefix(root)
        .map_err(|_| FilesError::OutsideRoot {
            path: path.to_path_buf(),
            base: root.to_path_buf(),
        })?;
    let mut queue: VecDeque<Part> = parts(rel).into();
    let mut cur = root.to_path_buf();
    let mut hops = 0;
    while let Some(part) = queue.pop_front() {
        let name = match part {
            Part::Up => {
                if cur != root {
                    cur.pop();
                }
                continue;
            }
            Part::Name(n) => n,
        };
        let next = cur.join(&name);
        let meta = match fs::symlink_metadata(&next) {
            Ok(m) => m,
            Err(e) if is_missing(&e) => return Ok(Resolution::Dangling),
            Err(e) => return Err(FilesError::io("inspect", &next)(e)),
        };
        if meta.file_type().is_symlink() {
            hops += 1;
            if hops > MAX_HOPS {
                return Ok(Resolution::Loop);
            }
            let target = fs::read_link(&next).map_err(FilesError::io("read link", &next))?;
            if target.is_absolute() {
                cur = root.to_path_buf();
            }
            for p in parts(&target).into_iter().rev() {
                queue.push_front(p);
            }
        } else if !queue.is_empty() && !meta.is_dir() {
            return Ok(Resolution::Dangling);
        } else {
            cur = next;
        }
    }
    Ok(Resolution::Real(cur))
}

/// Replaces the symlink of `adoption` with its content.
///
/// Refuses if the link is no longer a symlink. On the live system, links outside the
/// home go through `privileged`.
pub fn materialize(
    adoption: &Adoption,
    target: &Target,
    privileged: &dyn Privileged,
) -> Result<()> {
    let link = &adoption.link;
    let still_link = fs::symlink_metadata(link)
        .map_err(FilesError::io("inspect", link))?
        .file_type()
        .is_symlink();
    if !still_link {
        return Err(FilesError::NotSymlink { path: link.clone() });
    }
    let esc = escalation_for(target, link, privileged);
    match (&adoption.content, esc) {
        // `rename` replaces the link itself, never what it points to.
        (Materialized::File(content), None) => write_atomic(link, content),
        (Materialized::File(content), Some(p)) => {
            let tmp = temp_sibling(link);
            write_privileged(&tmp, content, p)?;
            p.rename(&tmp, link)
        }
        (Materialized::Dir { mode, items }, None) => swap_dir(adoption, *mode, items),
        (Materialized::Dir { mode, items }, Some(p)) => {
            let tmp = temp_sibling(link);
            p.make_dir(&tmp, *mode)?;
            for item in items {
                match item {
                    DirItem::Dir { rel, mode } => p.make_dir(&tmp.join(rel), *mode)?,
                    DirItem::File { rel, content } => {
                        write_privileged(&tmp.join(rel), content, p)?;
                    }
                }
            }
            p.remove(link)?;
            p.rename(&tmp, link)
        }
    }
}

/// Builds the directory in a temp directory next to the link, then swaps it in. A
/// failure before the swap removes the temp directory; a failed final rename puts the
/// link back.
fn swap_dir(adoption: &Adoption, mode: u32, items: &[DirItem]) -> Result<()> {
    let link = &adoption.link;
    let parent = link
        .parent()
        .ok_or_else(|| FilesError::NotSymlink { path: link.clone() })?;
    let tmp = loop {
        let tmp = temp_sibling(link);
        match DirBuilder::new().mode(0o700).create(&tmp) {
            Ok(()) => break tmp,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(FilesError::io("create directory", tmp)(e)),
        }
    };
    let built = populate(&tmp, mode, items);
    if let Err(e) = built {
        fs::remove_dir_all(&tmp).ok();
        return Err(e);
    }
    if let Err(e) = fs::remove_file(link) {
        fs::remove_dir_all(&tmp).ok();
        return Err(FilesError::io("remove symlink", link)(e));
    }
    if let Err(e) = fs::rename(&tmp, link) {
        // Best effort: put the link back so nothing is lost.
        std::os::unix::fs::symlink(&adoption.link_target, link).ok();
        fs::remove_dir_all(&tmp).ok();
        return Err(FilesError::io("replace", link)(e));
    }
    fs::File::open(parent)
        .and_then(|d| d.sync_all())
        .map_err(FilesError::io("sync directory", parent))
}

fn populate(tmp: &Path, mode: u32, items: &[DirItem]) -> Result<()> {
    let mut dirs = Vec::new();
    for item in items {
        match item {
            DirItem::Dir { rel, mode } => {
                let path = tmp.join(rel);
                DirBuilder::new()
                    .mode(0o700)
                    .create(&path)
                    .map_err(FilesError::io("create directory", &path))?;
                dirs.push((path, *mode));
            }
            DirItem::File { rel, content } => {
                let path = tmp.join(rel);
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&path)
                    .map_err(FilesError::io("create", &path))?;
                file.write_all(&content.data)
                    .map_err(FilesError::io("write", &path))?;
                file.set_permissions(fs::Permissions::from_mode(content.mode))
                    .map_err(FilesError::io("set mode of", &path))?;
                file.sync_all().map_err(FilesError::io("sync", &path))?;
            }
        }
    }
    // Directory modes last (deepest first), so read-only directories can be filled.
    dirs.push((tmp.to_path_buf(), mode));
    for (path, mode) in dirs.iter().rev() {
        fs::set_permissions(path, fs::Permissions::from_mode(*mode))
            .map_err(FilesError::io("set mode of", path))?;
    }
    Ok(())
}

/// A fresh name next to `dest` for building its replacement.
fn temp_sibling(dest: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut name = OsString::from(".");
    name.push(dest.file_name().unwrap_or(dest.as_os_str()));
    name.push(format!(".domus-adopt.{}.{n}", std::process::id()));
    dest.with_file_name(name)
}

#[cfg(test)]
mod tests {

    use std::os::unix::fs::symlink;

    use super::*;
    use crate::files::testutil::{Call, FakePrivileged, put, target};

    fn module(dir: &Path, track: &[&str], generated: &[&str]) -> Module {
        let parse = |s: &&str| TrackedPath::Home(s.trim_start_matches("~/").into());
        Module {
            name: ModuleName("m".into()),
            dir: dir.join("cfg/modules/m"),
            description: "test".into(),
            track: track.iter().map(parse).collect(),
            generated: generated.iter().map(parse).collect(),
            ..Module::default()
        }
    }

    fn home(rel: &str) -> TrackedPath {
        TrackedPath::Home(rel.into())
    }

    fn scan_all(m: &Module, t: &Target) -> AdoptScan {
        let mut out = AdoptScan::default();
        for track in &m.track {
            scan(m, track, track, t, &FakePrivileged::default(), &mut out).unwrap();
        }
        out
    }

    fn mode_of(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn resolves_inside_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        put(&root.join("stow/a/file"), "x", 0o644);
        fs::create_dir_all(root.join("home")).unwrap();
        // Absolute targets are inside the root.
        symlink("/stow/a", root.join("home/abs")).unwrap();
        symlink("../stow/a/file", root.join("home/rel")).unwrap();
        // `..` cannot climb above the root.
        symlink("../../../../../stow", root.join("home/up")).unwrap();
        symlink("loop2", root.join("home/loop1")).unwrap();
        symlink("loop1", root.join("home/loop2")).unwrap();
        symlink("missing", root.join("home/dangling")).unwrap();
        let r = |p: &str| resolve_in_root(root, &root.join(p)).unwrap();
        assert_eq!(
            r("home/abs/file"),
            Resolution::Real(root.join("stow/a/file"))
        );
        assert_eq!(r("home/rel"), Resolution::Real(root.join("stow/a/file")));
        assert_eq!(r("home/up/a"), Resolution::Real(root.join("stow/a")));
        assert_eq!(r("home/loop1"), Resolution::Loop);
        assert_eq!(r("home/dangling"), Resolution::Dangling);
        assert_eq!(r("home/rel/below"), Resolution::Dangling);
    }

    #[test]
    fn file_and_dir_links_are_materialised() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let stow = tmp.path().join("home/test/dotfiles");
        let live = tmp.path().join("home/test");
        put(&stow.join("kitty.conf"), "font\n", 0o640);
        put(&stow.join("noctalia/settings.json"), "{}\n", 0o644);
        put(&stow.join("noctalia/sub/x.sh"), "#!\n", 0o755);
        fs::set_permissions(stow.join("noctalia/sub"), fs::Permissions::from_mode(0o750)).unwrap();
        put(&stow.join("shared.conf"), "shared\n", 0o644);
        symlink("../../shared.conf", stow.join("noctalia/sub/nested")).unwrap();
        symlink("nowhere", stow.join("noctalia/dangling")).unwrap();
        symlink("..", stow.join("noctalia/loop")).unwrap();
        fs::create_dir_all(live.join(".config/kitty")).unwrap();
        symlink(
            "../../dotfiles/kitty.conf",
            live.join(".config/kitty/kitty.conf"),
        )
        .unwrap();
        symlink("../dotfiles/noctalia", live.join(".config/noctalia")).unwrap();
        let m = module(tmp.path(), &["~/.config/kitty", "~/.config/noctalia"], &[]);

        let scanned = scan_all(&m, &t);
        let adopted: Vec<String> = scanned
            .adoptions
            .iter()
            .map(|a| a.tracked.to_string())
            .collect();
        assert_eq!(
            adopted,
            ["~/.config/kitty/kitty.conf", "~/.config/noctalia"]
        );
        let skipped: Vec<String> = scanned
            .skipped
            .iter()
            .map(|s| format!("{}: {}", s.tracked, s.reason))
            .collect();
        assert_eq!(
            skipped,
            [
                "~/.config/noctalia/dangling: dangling symlink to nowhere",
                "~/.config/noctalia/loop: symlink loop through ..",
            ]
        );
        let files: Vec<String> = scanned.adoptions[1]
            .files()
            .iter()
            .map(|(p, _)| p.to_string())
            .collect();
        assert_eq!(
            files,
            [
                "~/.config/noctalia/settings.json",
                "~/.config/noctalia/sub/nested",
                "~/.config/noctalia/sub/x.sh",
            ]
        );

        let fake = FakePrivileged::default();
        for a in &scanned.adoptions {
            materialize(a, &t, &fake).unwrap();
        }
        assert_eq!(fake.calls(), []);
        let kitty = live.join(".config/kitty/kitty.conf");
        assert!(fs::symlink_metadata(&kitty).unwrap().is_file());
        assert_eq!(fs::read_to_string(&kitty).unwrap(), "font\n");
        assert_eq!(mode_of(&kitty), 0o640);
        let noctalia = live.join(".config/noctalia");
        assert!(fs::symlink_metadata(&noctalia).unwrap().is_dir());
        assert_eq!(mode_of(&noctalia.join("sub")), 0o750);
        assert_eq!(mode_of(&noctalia.join("sub/x.sh")), 0o755);
        assert_eq!(
            fs::read_to_string(noctalia.join("sub/nested")).unwrap(),
            "shared\n"
        );
        assert!(!noctalia.join("dangling").exists());
        // No temp leftovers, targets untouched.
        let names: Vec<_> = fs::read_dir(live.join(".config"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(
            fs::symlink_metadata(stow.join("noctalia/dangling"))
                .unwrap()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(stow.join("kitty.conf")).unwrap(),
            "font\n"
        );
    }

    #[test]
    fn links_inside_tracked_dirs_and_generated_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let live = tmp.path().join("home/test");
        put(&live.join("src/a"), "a", 0o644);
        put(&live.join("d/real"), "r", 0o644);
        symlink("../src/a", live.join("d/link")).unwrap();
        symlink("../src/a", live.join("d/gen")).unwrap();
        let m = module(tmp.path(), &["~/d"], &["~/d/gen"]);
        let scanned = scan_all(&m, &t);
        assert_eq!(scanned.adoptions.len(), 1);
        assert_eq!(scanned.adoptions[0].tracked, home("d/link"));
        assert_eq!(scanned.adoptions[0].source, live.join("src/a"));
    }

    #[test]
    fn links_under_a_token_are_found_at_its_value() {
        let tmp = tempfile::tempdir().unwrap();
        let mut t = target(tmp.path());
        t.tokens
            .insert("p", crate::model::TokenValue::Found("abc".into()));
        let live = tmp.path().join("home/test");
        put(&live.join("src/a"), "a", 0o644);
        fs::create_dir_all(live.join("ff/abc/chrome")).unwrap();
        symlink("../../../src/a", live.join("ff/abc/chrome/link")).unwrap();
        symlink("../../../src/a", live.join("ff/abc/chrome/gen")).unwrap();
        let m = module(tmp.path(), &["~/ff/{p}/chrome"], &["~/ff/abc/chrome/gen"]);
        let scanned = scan_all(&m, &t);
        assert_eq!(scanned.adoptions.len(), 1);
        assert_eq!(scanned.adoptions[0].tracked, home("ff/{p}/chrome/link"));
        assert_eq!(scanned.adoptions[0].link, live.join("ff/abc/chrome/link"));
    }

    #[test]
    fn ancestor_symlinks_are_reported_not_touched() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let live = tmp.path().join("home/test");
        put(&live.join("elsewhere/app/conf"), "x", 0o644);
        symlink("elsewhere", live.join(".config")).unwrap();
        let m = module(tmp.path(), &["~/.config/app"], &[]);
        let scanned = scan_all(&m, &t);
        assert_eq!(scanned.adoptions, []);
        assert_eq!(
            scanned.skipped[0].reason.to_string(),
            "~/.config is a symlink above the tracked path; replace it by hand"
        );
        assert!(
            fs::symlink_metadata(live.join(".config"))
                .unwrap()
                .is_symlink()
        );
    }

    #[test]
    fn macos_private_aliases_are_followed() {
        // macOS: `/etc -> private/etc`; a stow link below it is adopted as usual.
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        put(&tmp.path().join("private/etc/stow/hosts"), "h\n", 0o644);
        symlink("private/etc", tmp.path().join("etc")).unwrap();
        symlink("/private/var", tmp.path().join("var")).unwrap();
        fs::create_dir_all(tmp.path().join("private/var")).unwrap();
        symlink("stow/hosts", tmp.path().join("private/etc/hosts")).unwrap();
        symlink("elsewhere", tmp.path().join("opt")).unwrap();
        let mut m = module(tmp.path(), &[], &[]);
        m.track = ["etc/hosts", "var/x", "opt/y"]
            .map(|p| TrackedPath::Root(p.into()))
            .to_vec();
        let scanned = scan_all(&m, &t);
        assert_eq!(scanned.adoptions.len(), 1);
        assert_eq!(
            scanned.adoptions[0].tracked,
            TrackedPath::Root("etc/hosts".into())
        );
        // Any other symlink above a tracked path is still reported.
        assert_eq!(scanned.skipped.len(), 1);
        assert_eq!(
            scanned.skipped[0].reason.to_string(),
            "/opt is a symlink above the tracked path; replace it by hand"
        );
    }

    #[test]
    fn selecting_below_a_tracked_dir_adopts_the_symlinked_component() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let live = tmp.path().join("home/test");
        put(&live.join("stow/sub/f"), "x", 0o644);
        fs::create_dir_all(live.join("d")).unwrap();
        symlink("../stow/sub", live.join("d/sub")).unwrap();
        let m = module(tmp.path(), &["~/d"], &[]);
        let mut out = AdoptScan::default();
        scan(
            &m,
            &home("d"),
            &home("d/sub/f"),
            &t,
            &FakePrivileged::default(),
            &mut out,
        )
        .unwrap();
        assert_eq!(out.adoptions.len(), 1);
        assert_eq!(out.adoptions[0].tracked, home("d/sub"));
    }

    #[test]
    fn live_system_outside_home_goes_through_privileged() {
        // Root `/`: the link lives in a temp dir outside the (fake) home, so every write
        // must be a privileged call; the fake performs none of them.
        let tmp = tempfile::tempdir().unwrap();
        let t = Target {
            root: "/".into(),
            home: "/nonexistent-domus-home".into(),
            sudo: "sudo".into(),
            ..Target::default()
        };
        put(&tmp.path().join("stow/f"), "data\n", 0o600);
        put(&tmp.path().join("stow/d/g"), "g\n", 0o644);
        symlink(tmp.path().join("stow/f"), tmp.path().join("f")).unwrap();
        symlink(tmp.path().join("stow/d"), tmp.path().join("d")).unwrap();
        let tracked = |p: &str| {
            TrackedPath::Root(tmp.path().join(p).strip_prefix("/").unwrap().to_path_buf())
        };
        let mut m = module(tmp.path(), &[], &[]);
        m.track = vec![tracked("f"), tracked("d")];
        let fake = FakePrivileged::default();
        let mut out = AdoptScan::default();
        for tr in &m.track {
            scan(&m, tr, tr, &t, &fake, &mut out).unwrap();
        }
        assert_eq!(out.adoptions.len(), 2);
        for a in &out.adoptions {
            materialize(a, &t, &fake).unwrap();
        }
        let calls = fake.calls();
        let link_f = tmp.path().join("f");
        let link_d = tmp.path().join("d");
        assert!(matches!(&calls[0], Call::Install { mode: 0o600, data, .. } if data == b"data\n"));
        assert!(matches!(&calls[1], Call::Rename { to, .. } if *to == link_f));
        assert!(matches!(&calls[2], Call::MakeDir { .. }));
        assert!(matches!(&calls[3], Call::Install { data, .. } if data == b"g\n"));
        assert_eq!(calls[4], Call::Remove(link_d.clone()));
        assert!(matches!(&calls[5], Call::Rename { to, .. } if *to == link_d));
        assert!(fs::symlink_metadata(&link_f).unwrap().is_symlink());
    }

    #[test]
    fn refuses_when_no_longer_a_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let live = tmp.path().join("home/test");
        put(&live.join("src"), "x", 0o644);
        symlink("src", live.join("link")).unwrap();
        let m = module(tmp.path(), &["~/link"], &[]);
        let scanned = scan_all(&m, &t);
        fs::remove_file(live.join("link")).unwrap();
        put(&live.join("link"), "changed", 0o644);
        assert!(matches!(
            materialize(&scanned.adoptions[0], &t, &FakePrivileged::default()),
            Err(FilesError::NotSymlink { .. })
        ));
        assert_eq!(fs::read_to_string(live.join("link")).unwrap(), "changed");
    }
}
