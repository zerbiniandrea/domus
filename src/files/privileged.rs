//! Privilege escalation for live files outside the home directory.
//!
//! Only used when the target is the running system (`root == /`); see
//! [`escalation_for`].

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::paths::home_in_root;
use super::{FileContent, FilesError, Result};
use crate::model::Target;

/// What kind of filesystem entry a path is (without following symlinks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// A regular file.
    File,
    /// A directory.
    Dir,
    /// A symbolic link.
    Symlink,
    /// Anything else (fifo, socket, device).
    Other,
}

/// Operations that need root. Implemented by [`Sudo`]; tests use fakes so they never
/// run `sudo`.
pub trait Privileged {
    /// The kind of `path`, or `None` when it does not exist.
    fn kind(&self, path: &Path) -> Result<Option<EntryKind>>;
    /// Every entry below `dir` (recursively, not following symlinks), as paths relative
    /// to `dir` with their kind.
    fn list(&self, dir: &Path) -> Result<Vec<(PathBuf, EntryKind)>>;
    /// Content and permission bits of the regular file at `path`.
    fn read(&self, path: &Path) -> Result<FileContent>;
    /// Installs `src` at `dest` with `mode`, creating parent directories
    /// (`install -D -m <mode> <src> <dest>`).
    fn install(&self, src: &Path, dest: &Path, mode: u32) -> Result<()>;
    /// Creates the directory `dir` (and missing parents) with `mode`
    /// (`install -d -m <mode> <dir>`).
    fn make_dir(&self, dir: &Path, mode: u32) -> Result<()>;
    /// Renames `from` to `to`, replacing `to` itself if it is a file or symlink, never
    /// moving into it (`mv -T <from> <to>`).
    fn rename(&self, from: &Path, to: &Path) -> Result<()>;
    /// Removes the symlink at `path` (`rm <path>`; refuses directories).
    fn remove_symlink(&self, path: &Path) -> Result<()>;
}

/// The real [`Privileged`]: shells out to `sudo` (`find`, `cat`, `install`, `test`).
///
/// `sudo` keeps the terminal as stdin so it can prompt for a password.
#[derive(Debug, Default, Clone, Copy)]
pub struct Sudo;

impl Sudo {
    fn shown(args: &[&OsStr]) -> String {
        std::iter::once("sudo".into())
            .chain(args.iter().map(|a| a.to_string_lossy()))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn run(args: &[&OsStr]) -> Result<std::process::Output> {
        Command::new("sudo")
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::inherit())
            .output()
            .map_err(|e| FilesError::Command {
                command: Self::shown(args),
                message: e.to_string(),
            })
    }

    fn checked(args: &[&OsStr]) -> Result<Vec<u8>> {
        let out = Self::run(args)?;
        if out.status.success() {
            return Ok(out.stdout);
        }
        Err(FilesError::Command {
            command: Self::shown(args),
            message: format!(
                "{}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        })
    }
}

fn kind_from_find(c: u8) -> EntryKind {
    match c {
        b'f' => EntryKind::File,
        b'd' => EntryKind::Dir,
        b'l' => EntryKind::Symlink,
        _ => EntryKind::Other,
    }
}

fn parse_mode(raw: &[u8], path: &Path) -> Result<u32> {
    std::str::from_utf8(raw)
        .ok()
        .and_then(|s| u32::from_str_radix(s.trim(), 8).ok())
        .ok_or_else(|| FilesError::Command {
            command: format!("sudo find {} -printf %m", path.display()),
            message: format!("unexpected output {:?}", String::from_utf8_lossy(raw)),
        })
}

/// Parses `find -printf '%y\t%P\0'` output.
fn parse_listing(raw: &[u8]) -> Vec<(PathBuf, EntryKind)> {
    raw.split(|&b| b == 0)
        .filter_map(|record| match record {
            [kind, b'\t', rel @ ..] if !rel.is_empty() => {
                Some((PathBuf::from(OsStr::from_bytes(rel)), kind_from_find(*kind)))
            }
            _ => None,
        })
        .collect()
}

impl Privileged for Sudo {
    fn kind(&self, path: &Path) -> Result<Option<EntryKind>> {
        let p = path.as_os_str();
        let exists = Self::run(&[
            "test".as_ref(),
            "-e".as_ref(),
            p,
            "-o".as_ref(),
            "-L".as_ref(),
            p,
        ])?;
        if !exists.status.success() {
            return Ok(None);
        }
        let out = Self::checked(&[
            "find".as_ref(),
            p,
            "-maxdepth".as_ref(),
            "0".as_ref(),
            "-printf".as_ref(),
            "%y".as_ref(),
        ])?;
        Ok(out.first().map(|&c| kind_from_find(c)))
    }

    fn list(&self, dir: &Path) -> Result<Vec<(PathBuf, EntryKind)>> {
        let out = Self::checked(&[
            "find".as_ref(),
            dir.as_os_str(),
            "-mindepth".as_ref(),
            "1".as_ref(),
            "-printf".as_ref(),
            "%y\\t%P\\0".as_ref(),
        ])?;
        Ok(parse_listing(&out))
    }

    fn read(&self, path: &Path) -> Result<FileContent> {
        let p = path.as_os_str();
        let mode = Self::checked(&[
            "find".as_ref(),
            p,
            "-maxdepth".as_ref(),
            "0".as_ref(),
            "-type".as_ref(),
            "f".as_ref(),
            "-printf".as_ref(),
            "%m".as_ref(),
        ])?;
        if mode.is_empty() {
            return Err(FilesError::NotRegularFile {
                path: path.to_path_buf(),
            });
        }
        let mode = parse_mode(&mode, path)?;
        let data = Self::checked(&["cat".as_ref(), "--".as_ref(), p])?;
        Ok(FileContent::new(data, mode))
    }

    fn install(&self, src: &Path, dest: &Path, mode: u32) -> Result<()> {
        let mode = format!("{mode:o}");
        Self::checked(&[
            "install".as_ref(),
            "-D".as_ref(),
            "-m".as_ref(),
            mode.as_ref(),
            "--".as_ref(),
            src.as_os_str(),
            dest.as_os_str(),
        ])
        .map(drop)
    }

    fn make_dir(&self, dir: &Path, mode: u32) -> Result<()> {
        let mode = format!("{mode:o}");
        Self::checked(&[
            "install".as_ref(),
            "-d".as_ref(),
            "-m".as_ref(),
            mode.as_ref(),
            "--".as_ref(),
            dir.as_os_str(),
        ])
        .map(drop)
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        Self::checked(&[
            "mv".as_ref(),
            "-T".as_ref(),
            "--".as_ref(),
            from.as_os_str(),
            to.as_os_str(),
        ])
        .map(drop)
    }

    fn remove_symlink(&self, path: &Path) -> Result<()> {
        Self::checked(&["rm".as_ref(), "--".as_ref(), path.as_os_str()]).map(drop)
    }
}

/// Returns `privileged` when `live` may be accessed through it: the target is the live
/// system and `live` is outside the user's home. Otherwise `None` (never escalate).
pub(crate) fn escalation_for<'p>(
    target: &Target,
    live: &Path,
    privileged: &'p dyn Privileged,
) -> Option<&'p dyn Privileged> {
    if !target.is_live_system() {
        return None;
    }
    match home_in_root(target) {
        Ok(home) if live.starts_with(&home) => None,
        _ => Some(privileged),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::testutil::{FakePrivileged, target};

    #[test]
    fn escalates_only_on_live_system_outside_home() {
        let fake = FakePrivileged::default();
        let live = Target {
            root: "/".into(),
            home: "/home/test".into(),
        };
        assert!(escalation_for(&live, Path::new("/etc/x"), &fake).is_some());
        assert!(escalation_for(&live, Path::new("/home/test/.config/x"), &fake).is_none());
        assert!(escalation_for(&live, Path::new("/home/testing/x"), &fake).is_some());
        let chroot = target(Path::new("/mnt"));
        assert!(escalation_for(&chroot, Path::new("/mnt/etc/x"), &fake).is_none());
    }

    #[test]
    fn parses_find_listing() {
        let raw = b"f\ta/b.conf\0d\ta\0l\tlink\0p\tfifo\0\0";
        assert_eq!(
            parse_listing(raw),
            vec![
                (PathBuf::from("a/b.conf"), EntryKind::File),
                (PathBuf::from("a"), EntryKind::Dir),
                (PathBuf::from("link"), EntryKind::Symlink),
                (PathBuf::from("fifo"), EntryKind::Other),
            ]
        );
        assert_eq!(parse_mode(b"4755\n", Path::new("/x")).unwrap(), 0o4755);
        assert!(parse_mode(b"zz", Path::new("/x")).is_err());
    }
}
