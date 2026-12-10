//! Privilege escalation for live files outside the home directory.
//!
//! Only used when the target is the running system (`root == /`); see
//! [`escalation_for`].

use std::ffi::{OsStr, OsString};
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
    /// Removes the file or symlink at `path` (`rm <path>`; refuses directories).
    fn remove(&self, path: &Path) -> Result<()>;
}

/// The real [`Privileged`]: shells out to `sudo`, or the command set by `sudo` in
/// domus.toml (`test`, `find`, `stat`, `cat`, `install`, `mkdir`, `mv`, `rm`), with the
/// flags of the OS it runs on ([`Tools`]).
///
/// The command keeps the terminal as stdin so it can prompt for a password.
#[derive(Debug, Clone)]
pub struct Sudo {
    /// `sudo`, `doas`, `run0`…
    command: String,
}

/// The flavour of the command-line tools run under `sudo`: GNU on Linux, BSD on macOS.
/// BSD `find` has no `-printf`, `install` no `-D` and `mv` no `-T`, so the BSD commands
/// use `stat -f %p`, one `find -print0` per entry type, `mkdir -p` + `install` and
/// `mv -h` instead. Per-OS commands beat running domus itself under `sudo` (a hidden
/// subcommand): Linux keeps its commands, no protocol between two domus processes is
/// needed, and nothing has to trust the path of the running binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tools {
    Gnu,
    Bsd,
}

/// One command line, run under `sudo`.
type Argv = Vec<OsString>;

fn argv(parts: &[&OsStr]) -> Argv {
    parts.iter().map(|&p| p.to_owned()).collect()
}

/// The kinds the BSD listing commands of [`Tools::list`] select, in order.
const BSD_LIST_KINDS: [EntryKind; 4] = [
    EntryKind::File,
    EntryKind::Dir,
    EntryKind::Symlink,
    EntryKind::Other,
];

impl Tools {
    /// The tools of the OS named `os` (as in [`std::env::consts::OS`]).
    fn of(os: &str) -> Self {
        if os == "macos" { Self::Bsd } else { Self::Gnu }
    }

    fn current() -> Self {
        Self::of(std::env::consts::OS)
    }

    /// `stat -f %p`: the full `st_mode` in octal (`100644`), of a symlink itself.
    fn stat(path: &Path) -> Argv {
        argv(&[
            "stat".as_ref(),
            "-f".as_ref(),
            "%p".as_ref(),
            path.as_os_str(),
        ])
    }

    /// Prints the type letter (GNU: `f`, `d`, `l`, …) or the `st_mode` (BSD) of `path`,
    /// without following a symlink.
    fn kind(self, path: &Path) -> Argv {
        match self {
            Self::Gnu => argv(&[
                "find".as_ref(),
                path.as_os_str(),
                "-maxdepth".as_ref(),
                "0".as_ref(),
                "-printf".as_ref(),
                "%y".as_ref(),
            ]),
            Self::Bsd => Self::stat(path),
        }
    }

    /// GNU: one `find` printing `<type>\t<rel>\0` per entry. BSD: one `find -print0` per
    /// entry type, in [`BSD_LIST_KINDS`] order.
    fn list(self, dir: &Path) -> Vec<Argv> {
        let d = dir.as_os_str();
        let find = |tail: &[&str]| {
            let mut a = argv(&["find".as_ref(), d, "-mindepth".as_ref(), "1".as_ref()]);
            a.extend(tail.iter().map(OsString::from));
            a
        };
        match self {
            Self::Gnu => vec![find(&["-printf", "%y\\t%P\\0"])],
            Self::Bsd => vec![
                find(&["-type", "f", "-print0"]),
                find(&["-type", "d", "-print0"]),
                find(&["-type", "l", "-print0"]),
                find(&[
                    "!", "-type", "f", "!", "-type", "d", "!", "-type", "l", "-print0",
                ]),
            ],
        }
    }

    /// Prints the permission bits of `path` if it is a regular file (GNU: `%m`, nothing
    /// for another type) or its full `st_mode` (BSD, checked by the caller).
    fn mode(self, path: &Path) -> Argv {
        match self {
            Self::Gnu => argv(&[
                "find".as_ref(),
                path.as_os_str(),
                "-maxdepth".as_ref(),
                "0".as_ref(),
                "-type".as_ref(),
                "f".as_ref(),
                "-printf".as_ref(),
                "%m".as_ref(),
            ]),
            Self::Bsd => Self::stat(path),
        }
    }

    /// Installs `src` at `dest` with `mode`, creating missing parents. BSD `install` has
    /// no `-D`: `mkdir -p` first, which leaves existing parents (and their modes) alone.
    fn install(self, src: &Path, dest: &Path, mode: u32) -> Vec<Argv> {
        let mode = OsString::from(format!("{mode:o}"));
        let (s, d) = (src.as_os_str(), dest.as_os_str());
        match self {
            Self::Gnu => vec![argv(&[
                "install".as_ref(),
                "-D".as_ref(),
                "-m".as_ref(),
                &mode,
                "--".as_ref(),
                s,
                d,
            ])],
            Self::Bsd => {
                let parent = dest.parent().unwrap_or_else(|| Path::new("/"));
                vec![
                    argv(&[
                        "mkdir".as_ref(),
                        "-p".as_ref(),
                        "--".as_ref(),
                        parent.as_os_str(),
                    ]),
                    argv(&[
                        "install".as_ref(),
                        "-m".as_ref(),
                        &mode,
                        "--".as_ref(),
                        s,
                        d,
                    ]),
                ]
            }
        }
    }

    /// Renames `from` to `to`, never into `to` when it is a symlink to a directory (GNU
    /// `mv -T`, BSD `mv -h`).
    fn rename(self, from: &Path, to: &Path) -> Argv {
        let flag = match self {
            Self::Gnu => "-T",
            Self::Bsd => "-h",
        };
        argv(&[
            "mv".as_ref(),
            flag.as_ref(),
            "--".as_ref(),
            from.as_os_str(),
            to.as_os_str(),
        ])
    }
}

impl Sudo {
    /// Runs commands as root with `command`.
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            command: command.into(),
        }
    }

    fn shown(&self, args: &[OsString]) -> String {
        std::iter::once(self.command.as_str().into())
            .chain(args.iter().map(|a| a.to_string_lossy()))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn run(&self, args: &[OsString]) -> Result<std::process::Output> {
        Command::new(&self.command)
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::inherit())
            .output()
            .map_err(|e| FilesError::Command {
                command: self.shown(args),
                message: e.to_string(),
            })
    }

    /// The octal number printed by `command` (`find -printf %m`, `stat -f %p`).
    fn parse_octal(&self, raw: &[u8], command: &[OsString]) -> Result<u32> {
        std::str::from_utf8(raw)
            .ok()
            .and_then(|s| u32::from_str_radix(s.trim(), 8).ok())
            .ok_or_else(|| FilesError::Command {
                command: self.shown(command),
                message: format!("unexpected output {:?}", String::from_utf8_lossy(raw)),
            })
    }

    fn checked(&self, args: &[OsString]) -> Result<Vec<u8>> {
        let out = self.run(args)?;
        if out.status.success() {
            return Ok(out.stdout);
        }
        Err(FilesError::Command {
            command: self.shown(args),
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

/// The kind encoded in the file-type bits of an `st_mode`.
fn kind_from_mode(mode: u32) -> EntryKind {
    match mode & 0o170_000 {
        0o100_000 => EntryKind::File,
        0o040_000 => EntryKind::Dir,
        0o120_000 => EntryKind::Symlink,
        _ => EntryKind::Other,
    }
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

/// Parses `find <dir> … -print0` output into paths relative to `dir`, all of `kind`.
fn parse_print0(raw: &[u8], dir: &Path, kind: EntryKind) -> Vec<(PathBuf, EntryKind)> {
    raw.split(|&b| b == 0)
        .filter_map(|path| Path::new(OsStr::from_bytes(path)).strip_prefix(dir).ok())
        .filter(|rel| !rel.as_os_str().is_empty())
        .map(|rel| (rel.to_path_buf(), kind))
        .collect()
}

impl Privileged for Sudo {
    fn kind(&self, path: &Path) -> Result<Option<EntryKind>> {
        let p = path.as_os_str();
        let exists = self.run(&argv(&[
            "test".as_ref(),
            "-e".as_ref(),
            p,
            "-o".as_ref(),
            "-L".as_ref(),
            p,
        ]))?;
        if !exists.status.success() {
            return Ok(None);
        }
        let tools = Tools::current();
        let cmd = tools.kind(path);
        let out = self.checked(&cmd)?;
        Ok(match tools {
            Tools::Gnu => out.first().map(|&c| kind_from_find(c)),
            Tools::Bsd => Some(kind_from_mode(self.parse_octal(&out, &cmd)?)),
        })
    }

    fn list(&self, dir: &Path) -> Result<Vec<(PathBuf, EntryKind)>> {
        let tools = Tools::current();
        let cmds = tools.list(dir);
        if tools == Tools::Gnu {
            return cmds
                .iter()
                .map(|cmd| Ok(parse_listing(&self.checked(cmd)?)))
                .collect::<Result<Vec<_>>>()
                .map(|lists| lists.concat());
        }
        let mut all = Vec::new();
        for (cmd, kind) in cmds.iter().zip(BSD_LIST_KINDS) {
            all.extend(parse_print0(&self.checked(cmd)?, dir, kind));
        }
        all.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(all)
    }

    fn read(&self, path: &Path) -> Result<FileContent> {
        let tools = Tools::current();
        let cmd = tools.mode(path);
        let raw = self.checked(&cmd)?;
        let mode = match tools {
            Tools::Gnu if raw.is_empty() => None,
            Tools::Gnu => Some(self.parse_octal(&raw, &cmd)?),
            Tools::Bsd => {
                let st_mode = self.parse_octal(&raw, &cmd)?;
                (kind_from_mode(st_mode) == EntryKind::File).then_some(st_mode & 0o7777)
            }
        };
        let Some(mode) = mode else {
            return Err(FilesError::NotRegularFile {
                path: path.to_path_buf(),
            });
        };
        let data = self.checked(&argv(&["cat".as_ref(), "--".as_ref(), path.as_os_str()]))?;
        Ok(FileContent::new(data, mode))
    }

    fn install(&self, src: &Path, dest: &Path, mode: u32) -> Result<()> {
        for cmd in Tools::current().install(src, dest, mode) {
            self.checked(&cmd)?;
        }
        Ok(())
    }

    fn make_dir(&self, dir: &Path, mode: u32) -> Result<()> {
        let mode = OsString::from(format!("{mode:o}"));
        self.checked(&argv(&[
            "install".as_ref(),
            "-d".as_ref(),
            "-m".as_ref(),
            &mode,
            "--".as_ref(),
            dir.as_os_str(),
        ]))
        .map(drop)
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.checked(&Tools::current().rename(from, to)).map(drop)
    }

    fn remove(&self, path: &Path) -> Result<()> {
        self.checked(&argv(&["rm".as_ref(), "--".as_ref(), path.as_os_str()]))
            .map(drop)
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
            sudo: "sudo".into(),
            ..Target::default()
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
        let cmd = Tools::Gnu.mode(Path::new("/x"));
        assert_eq!(
            Sudo::new("sudo").parse_octal(b"4755\n", &cmd).unwrap(),
            0o4755
        );
        assert_eq!(
            Sudo::new("sudo")
                .parse_octal(b"zz", &cmd)
                .unwrap_err()
                .to_string(),
            "`sudo find /x -maxdepth 0 -type f -printf %m` failed: unexpected output \"zz\""
        );
    }

    #[test]
    fn parses_bsd_stat_and_find() {
        let cmd = Tools::Bsd.mode(Path::new("/x"));
        let st_mode = Sudo::new("sudo").parse_octal(b"104755\n", &cmd).unwrap();
        assert_eq!(kind_from_mode(st_mode), EntryKind::File);
        assert_eq!(st_mode & 0o7777, 0o4755);
        assert_eq!(kind_from_mode(0o40_755), EntryKind::Dir);
        assert_eq!(kind_from_mode(0o120_755), EntryKind::Symlink);
        assert_eq!(kind_from_mode(0o10_644), EntryKind::Other);
        let raw = b"/etc/ssh/a b\0/etc/ssh/sub/c\0";
        assert_eq!(
            parse_print0(raw, Path::new("/etc/ssh"), EntryKind::File),
            vec![
                (PathBuf::from("a b"), EntryKind::File),
                (PathBuf::from("sub/c"), EntryKind::File),
            ]
        );
        assert_eq!(parse_print0(b"", Path::new("/d"), EntryKind::Dir), vec![]);
    }

    fn lines(cmds: &[Argv]) -> Vec<String> {
        cmds.iter().map(|c| Sudo::new("sudo").shown(c)).collect()
    }

    #[test]
    fn runs_under_the_configured_command() {
        let cmd = Tools::Gnu.rename(Path::new("/tmp/s"), Path::new("/etc/x"));
        assert_eq!(Sudo::new("doas").shown(&cmd), "doas mv -T -- /tmp/s /etc/x");
    }

    #[test]
    fn command_choice_per_os() {
        assert_eq!(Tools::of("linux"), Tools::Gnu);
        assert_eq!(Tools::of("macos"), Tools::Bsd);
        let (src, dest, dir) = (
            Path::new("/tmp/s"),
            Path::new("/etc/a/b"),
            Path::new("/etc/d"),
        );

        let gnu = Tools::Gnu;
        assert_eq!(
            lines(&[gnu.kind(dest), gnu.mode(dest), gnu.rename(src, dest)]),
            [
                "sudo find /etc/a/b -maxdepth 0 -printf %y",
                "sudo find /etc/a/b -maxdepth 0 -type f -printf %m",
                "sudo mv -T -- /tmp/s /etc/a/b",
            ]
        );
        assert_eq!(
            lines(&gnu.list(dir)),
            ["sudo find /etc/d -mindepth 1 -printf %y\\t%P\\0"]
        );
        assert_eq!(
            lines(&gnu.install(src, dest, 0o644)),
            ["sudo install -D -m 644 -- /tmp/s /etc/a/b"]
        );

        let bsd = Tools::Bsd;
        assert_eq!(
            lines(&[bsd.kind(dest), bsd.mode(dest), bsd.rename(src, dest)]),
            [
                "sudo stat -f %p /etc/a/b",
                "sudo stat -f %p /etc/a/b",
                "sudo mv -h -- /tmp/s /etc/a/b",
            ]
        );
        assert_eq!(
            lines(&bsd.list(dir)),
            [
                "sudo find /etc/d -mindepth 1 -type f -print0",
                "sudo find /etc/d -mindepth 1 -type d -print0",
                "sudo find /etc/d -mindepth 1 -type l -print0",
                "sudo find /etc/d -mindepth 1 ! -type f ! -type d ! -type l -print0",
            ]
        );
        assert_eq!(
            lines(&bsd.install(src, dest, 0o4755)),
            [
                "sudo mkdir -p -- /etc/a",
                "sudo install -m 4755 -- /tmp/s /etc/a/b",
            ]
        );
    }
}
