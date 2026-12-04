//! Path mapping between a [`TrackedPath`], its copy in the repo and its live location.
//!
//! - repo: `<module.dir>/files/home/<rel>` or `<module.dir>/files/root/<rel>`
//! - live: `<root><home>/<rel>` or `<root>/<rel>`
//!
//! Every relative part is checked to be a clean, downward-only path, so a mapped path can
//! never lexically escape its base directory.

use std::path::{Component, Path, PathBuf};

use super::{FilesError, Result};
use crate::model::{Module, Target, TrackedPath};

const FILES_DIR: &str = "files";
const HOME_DIR: &str = "home";
const ROOT_DIR: &str = "root";

impl TrackedPath {
    /// The path relative to `~` or `/`.
    pub fn rel(&self) -> &Path {
        match self {
            Self::Home(p) | Self::Root(p) => p,
        }
    }

    /// The same kind of path with `rel` appended (`~/.config` + `kitty/kitty.conf`).
    #[must_use]
    pub fn join(&self, rel: impl AsRef<Path>) -> Self {
        match self {
            Self::Home(p) => Self::Home(p.join(rel)),
            Self::Root(p) => Self::Root(p.join(rel)),
        }
    }

    /// Whether `self` is `other` or lies underneath it (component-wise).
    pub fn is_within(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Home(a), Self::Home(b)) | (Self::Root(a), Self::Root(b)) => a.starts_with(b),
            _ => false,
        }
    }

    /// Checks that the relative part is non-empty and made only of normal components
    /// (no `..`, `.`, or leading `/`).
    pub fn validate(&self) -> Result<()> {
        check_rel(self.rel(), || self.to_string())
    }
}

fn check_rel(rel: &Path, shown: impl Fn() -> String) -> Result<()> {
    let invalid = |reason| FilesError::InvalidPath {
        path: shown(),
        reason,
    };
    if rel.as_os_str().is_empty() {
        return Err(invalid("path is empty"));
    }
    for component in rel.components() {
        match component {
            Component::Normal(_) => {}
            Component::ParentDir => return Err(invalid("`..` is not allowed")),
            Component::CurDir => return Err(invalid("`.` is not allowed")),
            Component::RootDir | Component::Prefix(_) => {
                return Err(invalid("must be relative to `~/` or `/`"));
            }
        }
    }
    Ok(())
}

/// Where a tracked path's copy lives inside a module directory.
pub fn repo_path(module_dir: &Path, tracked: &TrackedPath) -> Result<PathBuf> {
    tracked.validate()?;
    let side = match tracked {
        TrackedPath::Home(_) => HOME_DIR,
        TrackedPath::Root(_) => ROOT_DIR,
    };
    Ok(module_dir.join(FILES_DIR).join(side).join(tracked.rel()))
}

/// Where the file-level path `tracked`, owned by `module`, is kept in the repo: the copy in
/// `units/<scope>/` for one of its unit files, otherwise [`repo_path`].
pub fn module_repo_path(module: &Module, tracked: &TrackedPath) -> Result<PathBuf> {
    tracked.validate()?;
    match module.unit_file(tracked) {
        Some(unit) => Ok(unit.repo(&module.dir)),
        None => repo_path(&module.dir, tracked),
    }
}

/// The user's home directory as a real path: `<root><home>`.
///
/// `target.home` must be absolute and contain no `.`/`..` components.
pub fn home_in_root(target: &Target) -> Result<PathBuf> {
    let shown = || target.home.display().to_string();
    let rel = target
        .home
        .strip_prefix("/")
        .map_err(|_| FilesError::InvalidPath {
            path: shown(),
            reason: "home must be absolute",
        })?;
    check_rel(rel, shown)?;
    Ok(target.root.join(rel))
}

/// Where a tracked path lives on the target system.
pub fn live_path(target: &Target, tracked: &TrackedPath) -> Result<PathBuf> {
    tracked.validate()?;
    Ok(match tracked {
        TrackedPath::Home(rel) => home_in_root(target)?.join(rel),
        TrackedPath::Root(rel) => target.root.join(rel),
    })
}

/// Inverse of [`live_path`]: classify a live path as `~/…` (under the home) or `/…`.
///
/// The path must be under `target.root` and must not contain `.`/`..` components.
pub fn tracked_from_live(target: &Target, live: &Path) -> Result<TrackedPath> {
    let outside = || FilesError::OutsideRoot {
        path: live.to_path_buf(),
        base: target.root.clone(),
    };
    let rel = live.strip_prefix(&target.root).map_err(|_| outside())?;
    check_rel(rel, || live.display().to_string())?;
    let home = home_in_root(target)?;
    let tracked = match live.strip_prefix(&home) {
        Ok(in_home) if !in_home.as_os_str().is_empty() => TrackedPath::Home(in_home.to_path_buf()),
        _ => TrackedPath::Root(rel.to_path_buf()),
    };
    tracked.validate()?;
    Ok(tracked)
}

/// Inverse of [`repo_path`]: the tracked path a file under `<module_dir>/files/` stands for.
pub fn tracked_from_repo(module_dir: &Path, repo: &Path) -> Result<TrackedPath> {
    let files = module_dir.join(FILES_DIR);
    let outside = || FilesError::OutsideRoot {
        path: repo.to_path_buf(),
        base: files.clone(),
    };
    let rel = repo.strip_prefix(&files).map_err(|_| outside())?;
    let tracked = if let Ok(p) = rel.strip_prefix(HOME_DIR) {
        TrackedPath::Home(p.to_path_buf())
    } else if let Ok(p) = rel.strip_prefix(ROOT_DIR) {
        TrackedPath::Root(p.to_path_buf())
    } else {
        return Err(outside());
    };
    tracked.validate()?;
    Ok(tracked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::testutil::target;

    fn home(p: &str) -> TrackedPath {
        TrackedPath::Home(p.into())
    }

    fn root(p: &str) -> TrackedPath {
        TrackedPath::Root(p.into())
    }

    #[test]
    fn maps_home_paths() {
        let t = target(Path::new("/r"));
        let tracked = home(".config/kitty/kitty.conf");
        assert_eq!(
            repo_path(Path::new("/cfg/modules/kitty"), &tracked).unwrap(),
            Path::new("/cfg/modules/kitty/files/home/.config/kitty/kitty.conf")
        );
        let live = live_path(&t, &tracked).unwrap();
        assert_eq!(live, Path::new("/r/home/test/.config/kitty/kitty.conf"));
        assert_eq!(tracked_from_live(&t, &live).unwrap(), tracked);
        assert_eq!(
            tracked_from_repo(
                Path::new("/cfg/modules/kitty"),
                Path::new("/cfg/modules/kitty/files/home/.config/kitty/kitty.conf")
            )
            .unwrap(),
            tracked
        );
    }

    #[test]
    fn maps_root_paths() {
        let t = target(Path::new("/r"));
        let tracked = root("etc/sysctl.d/99-sysrq.conf");
        assert_eq!(
            repo_path(Path::new("/m"), &tracked).unwrap(),
            Path::new("/m/files/root/etc/sysctl.d/99-sysrq.conf")
        );
        let live = live_path(&t, &tracked).unwrap();
        assert_eq!(live, Path::new("/r/etc/sysctl.d/99-sysrq.conf"));
        assert_eq!(tracked_from_live(&t, &live).unwrap(), tracked);
        assert_eq!(
            tracked_from_repo(
                Path::new("/m"),
                Path::new("/m/files/root/etc/sysctl.d/99-sysrq.conf")
            )
            .unwrap(),
            tracked
        );
    }

    #[test]
    fn live_system_root() {
        let t = Target {
            root: "/".into(),
            home: "/home/test".into(),
            sudo: "sudo".into(),
        };
        assert_eq!(live_path(&t, &root("etc/x")).unwrap(), Path::new("/etc/x"));
        assert_eq!(
            live_path(&t, &home("x")).unwrap(),
            Path::new("/home/test/x")
        );
        assert_eq!(
            tracked_from_live(&t, Path::new("/home/test/x")).unwrap(),
            home("x")
        );
        // The home directory itself is not a `~/…` path.
        assert_eq!(
            tracked_from_live(&t, Path::new("/home/test")).unwrap(),
            root("home/test")
        );
    }

    #[test]
    fn rejects_escapes() {
        let t = target(Path::new("/r"));
        for bad in [
            home("../x"),
            home("a/../../x"),
            root("../etc/passwd"),
            root("/etc/passwd"),
            home(""),
            root("./etc"),
        ] {
            assert!(live_path(&t, &bad).is_err(), "{bad:?} should be rejected");
            assert!(
                repo_path(Path::new("/m"), &bad).is_err(),
                "{bad:?} should be rejected"
            );
        }
        let evil_home = Target {
            root: "/r".into(),
            home: "/home/../../etc".into(),
            sudo: "sudo".into(),
        };
        assert!(live_path(&evil_home, &home("x")).is_err());
        let relative_home = Target {
            root: "/r".into(),
            home: "home/test".into(),
            sudo: "sudo".into(),
        };
        assert!(live_path(&relative_home, &home("x")).is_err());

        assert!(matches!(
            tracked_from_live(&t, Path::new("/etc/passwd")),
            Err(FilesError::OutsideRoot { .. })
        ));
        assert!(tracked_from_live(&t, Path::new("/r/../etc/passwd")).is_err());
        assert!(tracked_from_live(&t, Path::new("/r")).is_err());
        assert!(tracked_from_repo(Path::new("/m"), Path::new("/m/files/other/x")).is_err());
        assert!(tracked_from_repo(Path::new("/m"), Path::new("/m/files/root/../x")).is_err());
        assert!(tracked_from_repo(Path::new("/m"), Path::new("/elsewhere/x")).is_err());
    }

    #[test]
    fn within() {
        assert!(home(".config/x/a").is_within(&home(".config/x")));
        assert!(home(".config/x").is_within(&home(".config/x")));
        assert!(!home(".config/xy").is_within(&home(".config/x")));
        assert!(!root(".config/x/a").is_within(&home(".config/x")));
        assert_eq!(home(".config").join("x/y"), home(".config/x/y"));
    }
}
