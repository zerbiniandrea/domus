//! Path mapping between a [`TrackedPath`], its copy in the repo and its live location.
//!
//! - repo: `<module.dir>/files/home/<rel>` or `<module.dir>/files/root/<rel>`
//! - live: `<root><home>/<rel>` or `<root>/<rel>`, each `{token}` part replaced by its value
//!
//! The repo copy keeps the `{token}` parts, so it is the same on every machine.
//!
//! Every relative part is checked to be a clean, downward-only path, so a mapped path can
//! never lexically escape its base directory.

use std::path::{Component, Path, PathBuf};

use super::{FilesError, Result};
use crate::model::{Module, Target, Tokens, TrackedPath, token_name};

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

    /// The same kind of path with `rel` in place of its own.
    #[must_use]
    pub fn with_rel(&self, rel: PathBuf) -> Self {
        match self {
            Self::Home(_) => Self::Home(rel),
            Self::Root(_) => Self::Root(rel),
        }
    }

    /// The real folder that [`TrackedPath::rel`] is relative to: the home in the root, or
    /// the root.
    pub fn base(&self, target: &Target) -> Result<PathBuf> {
        match self {
            Self::Home(_) => home_in_root(target),
            Self::Root(_) => Ok(target.root.clone()),
        }
    }

    /// Each part of the path, with the name of the token it is, if it is one.
    pub fn parts(&self) -> impl Iterator<Item = (Component<'_>, Option<String>)> {
        self.rel().components().map(|c| {
            let token = token_name(&c.as_os_str().to_string_lossy()).map(str::to_owned);
            (c, token)
        })
    }

    /// Whether some part of the path is a `{token}`.
    pub fn has_tokens(&self) -> bool {
        self.parts().any(|(_, token)| token.is_some())
    }

    /// [`TrackedPath::resolve`], or the path as written when a token has no value: for
    /// comparing paths, where a path with a token without value matches nothing real.
    #[must_use]
    pub fn resolve_or_keep(&self, tokens: &Tokens) -> Self {
        self.resolve(tokens).unwrap_or_else(|_| self.clone())
    }

    /// The same path with each `{token}` part replaced by the token's value. Fails with
    /// [`FilesError::Unresolved`] on the first token without one.
    pub fn resolve(&self, tokens: &Tokens) -> Result<Self> {
        let mut rel = PathBuf::new();
        for (part, token) in self.parts() {
            let Some(name) = token else {
                rel.push(part);
                continue;
            };
            let value = tokens
                .value(&name)
                .map_err(|reason| FilesError::Unresolved {
                    path: self.clone(),
                    token: name.clone(),
                    reason,
                })?;
            rel.push(value);
        }
        Ok(self.with_rel(rel))
    }
}

/// `path`, a path given on the command line, as the modules write it: where it runs through
/// the live location of one of `entries` (`track` or `generated` entries), the parts that
/// tokens stand for become `{token}` again. Other paths come back unchanged.
pub fn with_tokens<'a>(
    tokens: &Tokens,
    entries: impl IntoIterator<Item = &'a TrackedPath>,
    path: TrackedPath,
) -> TrackedPath {
    for entry in entries.into_iter().filter(|e| e.has_tokens()) {
        let Ok(resolved) = entry.resolve(tokens) else {
            continue;
        };
        if std::mem::discriminant(&resolved) != std::mem::discriminant(&path) {
            continue;
        }
        let written: Vec<Component<'_>> = entry.rel().components().collect();
        let resolved: Vec<Component<'_>> = resolved.rel().components().collect();
        let given: Vec<Component<'_>> = path.rel().components().collect();
        let shared = resolved.len().min(given.len());
        if resolved.get(..shared) != given.get(..shared) {
            continue;
        }
        let rel: PathBuf = written
            .iter()
            .take(shared)
            .chain(given.iter().skip(shared))
            .collect();
        return path.with_rel(rel);
    }
    path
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

/// Where a tracked path lives on the target system, its tokens replaced by their values
/// ([`FilesError::Unresolved`] when one has none).
pub fn live_path(target: &Target, tracked: &TrackedPath) -> Result<PathBuf> {
    tracked.validate()?;
    let resolved = tracked.resolve(&target.tokens)?;
    // Values are checked when they are found; this keeps a bad one from leaving the root.
    resolved.validate()?;
    Ok(resolved.base(target)?.join(resolved.rel()))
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
    fn tokens_in_live_paths() {
        let mut t = target(Path::new("/r"));
        t.tokens
            .insert("p", crate::model::TokenValue::Found("abc".into()));
        t.tokens.insert(
            "none",
            crate::model::TokenValue::Missing {
                reason: "no profile".into(),
            },
        );
        let tracked = home("ff/{p}/user.js");
        assert_eq!(
            live_path(&t, &tracked).unwrap(),
            Path::new("/r/home/test/ff/abc/user.js")
        );
        assert_eq!(
            repo_path(Path::new("/m"), &tracked).unwrap(),
            Path::new("/m/files/home/ff/{p}/user.js")
        );
        let err = live_path(&t, &home("ff/{none}/x")).unwrap_err();
        assert_eq!(
            err.to_string(),
            "~/ff/{none}/x: `{none}` has no value: no profile"
        );
        let err = live_path(&t, &home("ff/{other}/x")).unwrap_err();
        assert!(
            err.to_string()
                .contains("no module that runs here defines it"),
            "{err}"
        );
    }

    #[test]
    fn concrete_paths_get_their_tokens_back() {
        let mut t = target(Path::new("/r"));
        t.tokens
            .insert("p", crate::model::TokenValue::Found("abc".into()));
        let entries = [home("ff/{p}/chrome"), home("other")];
        let map = |p: TrackedPath| with_tokens(&t.tokens, &entries, p);
        assert_eq!(
            map(home("ff/abc/chrome/a.css")),
            home("ff/{p}/chrome/a.css")
        );
        assert_eq!(map(home("ff/abc")), home("ff/{p}"));
        assert_eq!(map(home("ff")), home("ff"));
        assert_eq!(map(home("ff/xyz/chrome")), home("ff/xyz/chrome"));
        assert_eq!(map(root("ff/abc/chrome")), root("ff/abc/chrome"));
        assert_eq!(map(home("ff/{p}/chrome")), home("ff/{p}/chrome"));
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
    }

    #[test]
    fn live_system_root() {
        let t = Target {
            root: "/".into(),
            home: "/home/test".into(),
            sudo: "sudo".into(),
            ..Target::default()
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
            ..Target::default()
        };
        assert!(live_path(&evil_home, &home("x")).is_err());
        let relative_home = Target {
            root: "/r".into(),
            home: "home/test".into(),
            sudo: "sudo".into(),
            ..Target::default()
        };
        assert!(live_path(&relative_home, &home("x")).is_err());

        assert!(matches!(
            tracked_from_live(&t, Path::new("/etc/passwd")),
            Err(FilesError::OutsideRoot { .. })
        ));
        assert!(tracked_from_live(&t, Path::new("/r/../etc/passwd")).is_err());
        assert!(tracked_from_live(&t, Path::new("/r")).is_err());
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
