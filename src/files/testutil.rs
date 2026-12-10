//! Shared helpers for the files module's tests.

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::{EntryKind, FileContent, FilesError, Privileged, Result};
use crate::model::Target;

/// A target rooted at `root` with home `/home/test`.
pub(crate) fn target(root: &Path) -> Target {
    Target {
        root: root.to_path_buf(),
        home: "/home/test".into(),
        sudo: "sudo".into(),
        ..Target::default()
    }
}

/// Writes `data` at `path` (creating parents) with `mode`.
pub(crate) fn put(path: &Path, data: &str, mode: u32) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// A recorded privileged call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Call {
    Kind(PathBuf),
    List(PathBuf),
    Read(PathBuf),
    Install {
        dest: PathBuf,
        mode: u32,
        data: Vec<u8>,
    },
    MakeDir {
        dir: PathBuf,
        mode: u32,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
    Remove(PathBuf),
}

/// A [`Privileged`] that never touches the system: it records calls and serves canned
/// answers (`content` for reads, nothing for lists).
#[derive(Debug, Default)]
pub(crate) struct FakePrivileged {
    pub(crate) calls: RefCell<Vec<Call>>,
    pub(crate) content: Option<FileContent>,
}

impl FakePrivileged {
    pub(crate) fn calls(&self) -> Vec<Call> {
        self.calls.borrow().clone()
    }
}

impl Privileged for FakePrivileged {
    fn kind(&self, path: &Path) -> Result<Option<EntryKind>> {
        self.calls.borrow_mut().push(Call::Kind(path.to_path_buf()));
        Ok(self.content.as_ref().map(|_| EntryKind::File))
    }

    fn list(&self, dir: &Path) -> Result<Vec<(PathBuf, EntryKind)>> {
        self.calls.borrow_mut().push(Call::List(dir.to_path_buf()));
        Ok(Vec::new())
    }

    fn read(&self, path: &Path) -> Result<FileContent> {
        self.calls.borrow_mut().push(Call::Read(path.to_path_buf()));
        self.content.clone().ok_or_else(|| FilesError::Io {
            op: "read",
            path: path.to_path_buf(),
            source: std::io::ErrorKind::NotFound.into(),
        })
    }

    fn install(&self, src: &Path, dest: &Path, mode: u32) -> Result<()> {
        let data = fs::read(src).unwrap();
        self.calls.borrow_mut().push(Call::Install {
            dest: dest.to_path_buf(),
            mode,
            data,
        });
        Ok(())
    }

    fn make_dir(&self, dir: &Path, mode: u32) -> Result<()> {
        self.calls.borrow_mut().push(Call::MakeDir {
            dir: dir.to_path_buf(),
            mode,
        });
        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.calls.borrow_mut().push(Call::Rename {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
        });
        Ok(())
    }

    fn remove(&self, path: &Path) -> Result<()> {
        self.calls
            .borrow_mut()
            .push(Call::Remove(path.to_path_buf()));
        Ok(())
    }
}
