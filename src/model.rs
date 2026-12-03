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

/// A fully parsed and validated module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module {
    pub name: ModuleName,
    /// Absolute path of the module directory.
    pub dir: PathBuf,
    /// Why the module exists (`description` in module.toml).
    pub description: String,
    pub requires: Vec<ModuleName>,
    pub after: Vec<ModuleName>,
    pub packages: Vec<PackageSpec>,
    pub track: Vec<TrackedPath>,
    pub generated: Vec<TrackedPath>,
    pub units: Vec<UnitSpec>,
    /// Only `Prepare`, `System` and `Session` are valid keys.
    pub steps: BTreeMap<Phase, Step>,
}

/// The machine profile (`domus.toml`). Every module is enabled except those listed here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Profile {
    /// Modules turned off on this machine; each names an existing module.
    pub disabled: Vec<ModuleName>,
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

impl Config {
    /// Whether `name` is listed in the profile's `disabled`.
    pub fn is_disabled(&self, name: &ModuleName) -> bool {
        self.profile.disabled.contains(name)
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
