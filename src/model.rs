//! Shared types: the contract between config parsing, resolution, resources and the CLI.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// A module's identity: its folder name under `modules/`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModuleName(pub String);

impl fmt::Display for ModuleName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where a package comes from.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    #[default]
    Pacman,
    Aur,
    Flatpak,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Pacman => "pacman",
            Self::Aur => "aur",
            Self::Flatpak => "flatpak",
        })
    }
}

/// A package declared by a module.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PackageSpec {
    pub name: String,
    pub source: Source,
}

/// A path as written in `module.toml`: either under the user's home (`~/…`) or absolute.
/// Stored without the leading `~/` or `/`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TrackedPath {
    Home(PathBuf),
    Root(PathBuf),
}

impl fmt::Display for TrackedPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Home(p) => write!(f, "~/{}", p.display()),
            Self::Root(p) => write!(f, "/{}", p.display()),
        }
    }
}

/// Execution phases, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Phase {
    /// Steps that must run before package installs (repos, flatpak remotes).
    Prepare,
    Packages,
    Files,
    System,
    Units,
    Session,
}

impl Phase {
    pub const ALL: [Self; 6] = [
        Self::Prepare,
        Self::Packages,
        Self::Files,
        Self::System,
        Self::Units,
        Self::Session,
    ];
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Prepare => "prepare",
            Self::Packages => "packages",
            Self::Files => "files",
            Self::System => "system",
            Self::Units => "units",
            Self::Session => "session",
        })
    }
}

/// A shell hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Run with `bash -euo pipefail -c <command>`.
    Inline(String),
    /// Script path relative to the module directory.
    Script(PathBuf),
}

/// Systemd scope of a unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UnitScope {
    System,
    User,
}

/// A unit to enable.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnitSpec {
    pub name: String,
    pub scope: UnitScope,
}

/// Name of a module's unit-file folder: `units/user/…` and `units/system/…`.
pub const UNITS_DIR: &str = "units";

impl UnitScope {
    /// `user` / `system`: the subfolder of `units/` and the word used in messages.
    pub fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
        }
    }

    /// Where unit files of this scope live on the target: `~/.config/systemd/user` or
    /// `/etc/systemd/system`.
    pub fn unit_dir(self) -> TrackedPath {
        match self {
            Self::System => TrackedPath::Root("etc/systemd/system".into()),
            Self::User => TrackedPath::Home(".config/systemd/user".into()),
        }
    }
}

impl fmt::Display for UnitScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Unit types `apply` restarts (when active) after their files change. Other types
/// (`.socket`, `.mount`, `.target`, …) only get a `daemon-reload`.
pub const RESTARTED_UNIT_TYPES: [&str; 3] = ["service", "timer", "path"];

/// Every systemd unit type suffix.
const UNIT_TYPES: [&str; 11] = [
    "service",
    "socket",
    "device",
    "mount",
    "automount",
    "swap",
    "target",
    "path",
    "timer",
    "slice",
    "scope",
];

/// The type suffix of a unit name (`backup.timer` → `timer`), if it is a known type and the
/// name before it is non-empty.
pub fn unit_type(name: &str) -> Option<&str> {
    let (stem, ty) = name.rsplit_once('.')?;
    (!stem.is_empty() && UNIT_TYPES.contains(&ty)).then_some(ty)
}

/// Whether `name` is a template (`backup@.timer`).
pub fn is_template(name: &str) -> bool {
    unit_type(name).is_some()
        && name
            .rsplit_once('.')
            .is_some_and(|(stem, _)| stem.ends_with('@'))
}

/// The template an instance name belongs to (`backup@wow.timer` → `backup@.timer`); `None`
/// for non-instances and templates themselves.
pub fn template_of(name: &str) -> Option<String> {
    let ty = unit_type(name)?;
    let stem = &name[..name.len() - ty.len() - 1];
    let (prefix, instance) = stem.split_once('@')?;
    (!prefix.is_empty() && !instance.is_empty()).then(|| format!("{prefix}@.{ty}"))
}

/// A file from a module's `units/<scope>/` folder, tracked at the same relative path under
/// the scope's unit directory (see [`UnitScope::unit_dir`]).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnitFile {
    pub scope: UnitScope,
    /// Path below `units/<scope>/` (`backup.timer`, `sddm.service.d/override.conf`).
    pub rel: PathBuf,
}

impl UnitFile {
    /// The tracked path: `~/.config/systemd/user/<rel>` or `/etc/systemd/system/<rel>`.
    pub fn tracked(&self) -> TrackedPath {
        match self.scope.unit_dir() {
            TrackedPath::Home(p) => TrackedPath::Home(p.join(&self.rel)),
            TrackedPath::Root(p) => TrackedPath::Root(p.join(&self.rel)),
        }
    }

    /// The repo copy: `<module_dir>/units/<scope>/<rel>`.
    pub fn repo(&self, module_dir: &std::path::Path) -> PathBuf {
        module_dir
            .join(UNITS_DIR)
            .join(self.scope.name())
            .join(&self.rel)
    }

    /// `units/<scope>/<rel>`, for messages.
    pub fn shown(&self) -> String {
        format!("{UNITS_DIR}/{}/{}", self.scope.name(), self.rel.display())
    }

    /// The unit this file defines (`backup.timer`) or is a drop-in for
    /// (`sddm.service.d/override.conf` → `sddm.service`); `None` for anything else.
    pub fn unit(&self) -> Option<String> {
        let mut parts = self.rel.components();
        let first = parts.next()?.as_os_str().to_str()?;
        let rest = parts.count();
        let name = match rest {
            0 => first,
            1 => first.strip_suffix(".d")?,
            _ => return None,
        };
        unit_type(name).map(|_| name.to_owned())
    }
}

/// A fully parsed and validated module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module {
    pub name: ModuleName,
    /// Absolute path of the module directory.
    pub dir: PathBuf,
    /// Why the module exists (`description` in module.toml).
    pub description: String,
    /// `disabled = true` in module.toml: the module is not applied.
    pub disabled: bool,
    pub requires: Vec<ModuleName>,
    pub after: Vec<ModuleName>,
    pub packages: Vec<PackageSpec>,
    pub track: Vec<TrackedPath>,
    pub generated: Vec<TrackedPath>,
    pub units: Vec<UnitSpec>,
    /// Files found in the module's `units/` folder, sorted; tracked like `track` files.
    pub unit_files: Vec<UnitFile>,
    /// Only `Prepare`, `System` and `Session` are valid keys.
    pub steps: BTreeMap<Phase, Step>,
}

/// The machine profile (`domus.toml`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Profile {
    /// The AUR helper command (`paru`, `yay`, …); required when an enabled module lists
    /// AUR packages.
    pub aur_helper: Option<String>,
}

/// Everything loaded from a config directory.
#[derive(Debug, Clone)]
pub struct Config {
    /// Absolute path of the config directory.
    pub dir: PathBuf,
    pub profile: Profile,
    pub modules: BTreeMap<ModuleName, Module>,
}

impl Module {
    /// The unit file tracked at `tracked`, if `tracked` is one of this module's.
    pub fn unit_file(&self, tracked: &TrackedPath) -> Option<&UnitFile> {
        self.unit_files.iter().find(|u| u.tracked() == *tracked)
    }
}

impl Config {
    /// Whether module `name` exists and has `disabled = true`.
    pub fn is_disabled(&self, name: &ModuleName) -> bool {
        self.modules.get(name).is_some_and(|m| m.disabled)
    }

    /// The disabled modules, by name.
    pub fn disabled(&self) -> impl Iterator<Item = &ModuleName> {
        self.modules
            .values()
            .filter(|m| m.disabled)
            .map(|m| &m.name)
    }
}

/// Where domus operates: `/` normally, a temp dir in tests, `/mnt` from an install ISO.
#[derive(Debug, Clone)]
pub struct Target {
    /// The root all live paths are resolved under.
    pub root: PathBuf,
    /// The user's home directory *as seen inside root* (e.g. `/home/zerbi`).
    pub home: PathBuf,
}

impl Target {
    /// Whether this run targets the real running system (sudo and `--now` allowed).
    pub fn is_live_system(&self) -> bool {
        self.root == std::path::Path::new("/")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit_file(scope: UnitScope, rel: &str) -> UnitFile {
        UnitFile {
            scope,
            rel: rel.into(),
        }
    }

    #[test]
    fn unit_names() {
        assert_eq!(unit_type("backup.timer"), Some("timer"));
        assert_eq!(unit_type(".timer"), None);
        assert_eq!(unit_type("notes.txt"), None);
        assert!(is_template("backup@.timer"));
        assert!(!is_template("backup@x.timer"));
        assert!(!is_template("backup.timer"));
        assert_eq!(
            template_of("backup@wow.timer").as_deref(),
            Some("backup@.timer")
        );
        assert_eq!(template_of("backup@.timer"), None);
        assert_eq!(template_of("backup.timer"), None);
        assert_eq!(template_of("@x.timer"), None);
    }

    #[test]
    fn unit_file_paths_and_units() {
        let u = unit_file(UnitScope::User, "backup@.timer");
        assert_eq!(
            u.tracked(),
            TrackedPath::Home(".config/systemd/user/backup@.timer".into())
        );
        assert_eq!(
            u.repo(std::path::Path::new("/m")),
            PathBuf::from("/m/units/user/backup@.timer")
        );
        assert_eq!(u.unit().as_deref(), Some("backup@.timer"));

        let d = unit_file(UnitScope::System, "sddm.service.d/override.conf");
        assert_eq!(
            d.tracked(),
            TrackedPath::Root("etc/systemd/system/sddm.service.d/override.conf".into())
        );
        assert_eq!(d.unit().as_deref(), Some("sddm.service"));
        assert_eq!(d.shown(), "units/system/sddm.service.d/override.conf");

        for other in [
            "service.d/all.conf",
            "scripts/run.sh",
            "a.service.d/x/y.conf",
            "README",
        ] {
            assert_eq!(unit_file(UnitScope::User, other).unit(), None, "{other}");
        }
    }
}
