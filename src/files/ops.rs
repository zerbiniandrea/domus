//! Reading and writing tracked files: atomic writes, mode preservation, and the
//! privileged fallbacks for system files.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::privileged::escalation_for;
use super::{EntryKind, FileContent, FileEntry, FileHash, FilesError, Privileged, Result};
use crate::model::Target;

/// Reads the repo copy of an entry; `None` when it does not exist.
pub fn read_repo(entry: &FileEntry) -> Result<Option<FileContent>> {
    read_file(&entry.repo, None)
}

/// Reads the live file of an entry; `None` when it does not exist.
///
/// On the live system, files outside the home that cannot be read directly are read
/// through `privileged`.
pub fn read_live(
    entry: &FileEntry,
    target: &Target,
    privileged: &dyn Privileged,
) -> Result<Option<FileContent>> {
    read_live_path(&entry.live, target, privileged)
}

/// Reads the live file at `live`; `None` when it does not exist. Escalates like
/// [`read_live`].
pub fn read_live_path(
    live: &Path,
    target: &Target,
    privileged: &dyn Privileged,
) -> Result<Option<FileContent>> {
    read_file(live, escalation_for(target, live, privileged))
}

/// Deletes the live file at `live`. On the live system, paths outside the home go
/// through [`Privileged::remove`].
pub fn remove_live(live: &Path, target: &Target, privileged: &dyn Privileged) -> Result<()> {
    match escalation_for(target, live, privileged) {
        Some(esc) => esc.remove(live),
        None => fs::remove_file(live).map_err(FilesError::io("delete", live)),
    }
}

/// `apply` for one entry: copies the repo file over the live one (repo → live) and
/// returns the new base hash to record in the state.
pub fn apply(entry: &FileEntry, target: &Target, privileged: &dyn Privileged) -> Result<FileHash> {
    let content = read_repo(entry)?.ok_or_else(|| FilesError::MissingSource {
        path: entry.repo.clone(),
    })?;
    write_live(entry, target, &content, privileged)
}

/// `fetch` for one entry: copies the live file over the repo copy (live → repo) and
/// returns the new base hash to record in the state.
pub fn fetch(entry: &FileEntry, target: &Target, privileged: &dyn Privileged) -> Result<FileHash> {
    let content =
        read_live(entry, target, privileged)?.ok_or_else(|| FilesError::MissingSource {
            path: entry.live.clone(),
        })?;
    write_repo(entry, &content)
}

/// Writes `content` to the live path of `entry` and returns its hash.
///
/// Atomic, creates parent directories and sets the mode exactly. On the live system,
/// paths outside the home go through [`Privileged::install`].
pub fn write_live(
    entry: &FileEntry,
    target: &Target,
    content: &FileContent,
    privileged: &dyn Privileged,
) -> Result<FileHash> {
    match escalation_for(target, &entry.live, privileged) {
        Some(esc) => write_privileged(&entry.live, content, esc)?,
        None => write_atomic(&entry.live, content)?,
    }
    Ok(content.hash())
}

/// Writes `content` to the repo path of `entry` and returns its hash. Never escalates.
pub fn write_repo(entry: &FileEntry, content: &FileContent) -> Result<FileHash> {
    write_atomic(&entry.repo, content)?;
    Ok(content.hash())
}

/// Reads a regular file. `None` when missing (or a parent is not a directory).
pub(crate) fn read_file(path: &Path, esc: Option<&dyn Privileged>) -> Result<Option<FileContent>> {
    let not_regular = || FilesError::NotRegularFile {
        path: path.to_path_buf(),
    };
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if is_missing(&e) => return Ok(None),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied && esc.is_some() => {
            return match esc.map(|p| p.kind(path)).transpose()?.flatten() {
                None => Ok(None),
                Some(EntryKind::File) => esc.map(|p| p.read(path)).transpose(),
                Some(_) => Err(not_regular()),
            };
        }
        Err(e) => return Err(FilesError::io("inspect", path)(e)),
    };
    if !meta.file_type().is_file() {
        return Err(not_regular());
    }
    match fs::read(path) {
        Ok(data) => Ok(Some(FileContent::new(data, meta.permissions().mode()))),
        Err(e) if is_missing(&e) => Ok(None),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied && esc.is_some() => {
            esc.map(|p| p.read(path)).transpose()
        }
        Err(e) => Err(FilesError::io("read", path)(e)),
    }
}

pub(crate) fn is_missing(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// Writes `content` to `dest` atomically: temp file in the same directory, fsync,
/// rename, fsync the directory. Creates parent directories; sets the mode exactly
/// (ignoring the umask). Leaves no temp file behind on failure.
pub(crate) fn write_atomic(dest: &Path, content: &FileContent) -> Result<()> {
    let parent = dest.parent().ok_or_else(|| FilesError::NotRegularFile {
        path: dest.to_path_buf(),
    })?;
    fs::create_dir_all(parent).map_err(FilesError::io("create directory", parent))?;
    let (tmp, file) = create_temp(parent, dest)?;
    let result = finish_temp(file, &tmp, &content.data, content.mode)
        .and_then(|()| fs::rename(&tmp, dest).map_err(FilesError::io("replace", dest)))
        .and_then(|()| sync_dir(parent));
    if result.is_err() {
        // Best effort: the original error is the one worth reporting.
        fs::remove_file(&tmp).ok();
    }
    result
}

/// Writes `content` to a private temp file, then `install`s it at `dest` via `esc`.
pub(crate) fn write_privileged(
    dest: &Path,
    content: &FileContent,
    esc: &dyn Privileged,
) -> Result<()> {
    let tmp_dir = std::env::temp_dir();
    let (tmp, file) = create_temp(&tmp_dir, dest)?;
    // Keep the staged copy private; the real mode is applied by `install`.
    let result = finish_temp(file, &tmp, &content.data, 0o600)
        .and_then(|()| esc.install(&tmp, dest, content.mode));
    fs::remove_file(&tmp).ok();
    result
}

fn finish_temp(mut file: File, tmp: &Path, data: &[u8], mode: u32) -> Result<()> {
    file.write_all(data).map_err(FilesError::io("write", tmp))?;
    file.set_permissions(fs::Permissions::from_mode(mode))
        .map_err(FilesError::io("set mode of", tmp))?;
    file.sync_all().map_err(FilesError::io("sync", tmp))
}

/// Creates a new, uniquely named temp file in `dir` for eventually replacing `dest`.
fn create_temp(dir: &Path, dest: &Path) -> Result<(PathBuf, File)> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let base = dest.file_name().unwrap_or(dest.as_os_str());
    loop {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut name = OsString::from(".");
        name.push(base);
        name.push(format!(".domus-tmp.{}.{n}", std::process::id()));
        let tmp = dir.join(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
        {
            Ok(file) => return Ok((tmp, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(FilesError::io("create", tmp)(e)),
        }
    }
}

fn sync_dir(dir: &Path) -> Result<()> {
    File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(FilesError::io("sync directory", dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::testutil::{Call, FakePrivileged, put, target};
    use crate::model::{ModuleName, TrackedPath};

    fn entry(root: &Path, tracked: TrackedPath) -> FileEntry {
        let t = target(root);
        FileEntry {
            module: ModuleName("m".into()),
            repo: crate::files::repo_path(&root.join("cfg/m"), &tracked).unwrap(),
            live: crate::files::live_path(&t, &tracked).unwrap(),
            tracked,
        }
    }

    fn mode_of(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    fn dir_listing(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn apply_creates_parents_and_preserves_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let e = entry(tmp.path(), TrackedPath::Home(".local/bin/tool".into()));
        put(&e.repo, "#!/bin/sh\n", 0o750);
        let fake = FakePrivileged::default();

        let hash = apply(&e, &t, &fake).unwrap();

        assert_eq!(fs::read_to_string(&e.live).unwrap(), "#!/bin/sh\n");
        assert_eq!(mode_of(&e.live), 0o750);
        assert_eq!(hash, read_live(&e, &t, &fake).unwrap().unwrap().hash());
        assert_eq!(dir_listing(e.live.parent().unwrap()), ["tool"]);
        assert_eq!(fake.calls(), vec![]);
    }

    #[test]
    fn apply_overwrites_and_changes_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let e = entry(tmp.path(), TrackedPath::Root("etc/x.conf".into()));
        put(&e.repo, "new\n", 0o600);
        put(&e.live, "old\n", 0o644);
        let fake = FakePrivileged::default();
        apply(&e, &t, &fake).unwrap();
        assert_eq!(fs::read_to_string(&e.live).unwrap(), "new\n");
        assert_eq!(mode_of(&e.live), 0o600);
        assert!(fake.calls().is_empty(), "root != / must never use sudo");
    }

    #[test]
    fn fetch_copies_live_to_repo_with_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let e = entry(tmp.path(), TrackedPath::Home(".config/app/conf".into()));
        put(&e.live, "live\n", 0o640);
        let fake = FakePrivileged::default();

        let hash = fetch(&e, &t, &fake).unwrap();

        assert_eq!(fs::read_to_string(&e.repo).unwrap(), "live\n");
        assert_eq!(mode_of(&e.repo), 0o640);
        assert_eq!(hash, read_repo(&e).unwrap().unwrap().hash());
    }

    #[test]
    fn missing_source_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let e = entry(tmp.path(), TrackedPath::Home("x".into()));
        let fake = FakePrivileged::default();
        assert!(matches!(
            apply(&e, &t, &fake),
            Err(FilesError::MissingSource { .. })
        ));
        assert!(matches!(
            fetch(&e, &t, &fake),
            Err(FilesError::MissingSource { .. })
        ));
    }

    #[test]
    fn read_missing_and_non_regular() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(read_file(&tmp.path().join("nope"), None).unwrap(), None);
        put(&tmp.path().join("file"), "x", 0o644);
        // A parent that is a file means "missing", not an error.
        assert_eq!(
            read_file(&tmp.path().join("file/child"), None).unwrap(),
            None
        );
        assert!(matches!(
            read_file(tmp.path(), None),
            Err(FilesError::NotRegularFile { .. })
        ));
        std::os::unix::fs::symlink("file", tmp.path().join("link")).unwrap();
        assert!(matches!(
            read_file(&tmp.path().join("link"), None),
            Err(FilesError::NotRegularFile { .. })
        ));
    }

    #[test]
    fn failed_write_leaves_no_temp_file() {
        let tmp = tempfile::tempdir().unwrap();
        // The destination is a non-empty directory, so the final rename fails.
        let dest = tmp.path().join("dest");
        put(&dest.join("inner"), "x", 0o644);
        let content = FileContent::new(b"data".to_vec(), 0o644);
        assert!(write_atomic(&dest, &content).is_err());
        assert_eq!(dir_listing(tmp.path()), ["dest"]);
    }

    #[test]
    fn remove_live_goes_through_privileged_outside_home_only() {
        let fake = FakePrivileged::default();
        let live_system = Target {
            root: "/".into(),
            home: "/home/test".into(),
            sudo: "sudo".into(),
        };
        let sys = Path::new("/nonexistent-domus-test/etc/x.conf");
        remove_live(sys, &live_system, &fake).unwrap();
        assert_eq!(fake.calls(), [Call::Remove(sys.to_path_buf())]);

        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("etc/x.conf");
        put(&file, "x", 0o644);
        remove_live(&file, &target(tmp.path()), &fake).unwrap();
        assert!(!file.exists());
        assert_eq!(fake.calls().len(), 1);
    }

    #[test]
    fn live_system_writes_outside_home_go_through_install() {
        let fake = FakePrivileged::default();
        let t = Target {
            root: "/".into(),
            home: "/home/test".into(),
            sudo: "sudo".into(),
        };
        let tmp = tempfile::tempdir().unwrap();
        let tracked = TrackedPath::Root("nonexistent-domus-test/etc/x.conf".into());
        let e = FileEntry {
            module: ModuleName("m".into()),
            repo: crate::files::repo_path(tmp.path(), &tracked).unwrap(),
            live: crate::files::live_path(&t, &tracked).unwrap(),
            tracked,
        };
        put(&e.repo, "sys\n", 0o644);

        let hash = apply(&e, &t, &fake).unwrap();

        assert_eq!(hash, FileContent::new(b"sys\n".to_vec(), 0o644).hash());
        assert_eq!(
            fake.calls(),
            [Call::Install {
                dest: "/nonexistent-domus-test/etc/x.conf".into(),
                mode: 0o644,
                data: b"sys\n".to_vec(),
            }]
        );
        assert!(!Path::new("/nonexistent-domus-test").exists());
    }

    #[test]
    fn unreadable_file_falls_back_to_privileged_read() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("secret");
        put(&path, "real", 0o000);
        let fake = FakePrivileged {
            content: Some(FileContent::new(b"real".to_vec(), 0o000)),
            ..FakePrivileged::default()
        };
        let got = read_file(&path, Some(&fake)).unwrap().unwrap();
        assert_eq!(got.data, b"real");
        // When running as root the direct read succeeds; otherwise sudo was used.
        assert!(fake.calls().is_empty() || fake.calls() == [Call::Read(path.clone())]);
        // Without escalation an unreadable file is an error (unless we are root).
        if fake.calls().is_empty() {
            return;
        }
        assert!(matches!(read_file(&path, None), Err(FilesError::Io { .. })));
    }
}
