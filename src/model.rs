//! Shared types: the contract between config parsing, resolution, resources and the CLI.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// A module's identity: its folder name under `modules/`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(Default))]
#[serde(transparent)]
pub struct ModuleName(pub String);

impl fmt::Display for ModuleName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An operating system family domus knows. Detected, never configured (see
/// [`crate::platform::detect`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Arch,
    Debian,
    Fedora,
    Opensuse,
    Macos,
}

impl Platform {
    pub const ALL: [Self; 5] = [
        Self::Arch,
        Self::Debian,
        Self::Fedora,
        Self::Opensuse,
        Self::Macos,
    ];

    /// The name used in `platforms`, `[platform.<name>]` and messages.
    pub fn name(self) -> &'static str {
        match self {
            Self::Arch => "arch",
            Self::Debian => "debian",
            Self::Fedora => "fedora",
            Self::Opensuse => "opensuse",
            Self::Macos => "macos",
        }
    }

    /// The package sources that exist here.
    pub fn sources(self) -> Vec<Source> {
        Source::ALL
            .into_iter()
            .filter(|s| s.platforms().contains(&self))
            .collect()
    }

    /// The unit scopes that exist here.
    pub fn scopes(self) -> Vec<UnitScope> {
        UnitScope::ALL
            .into_iter()
            .filter(|s| s.platforms().contains(&self))
            .collect()
    }
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The Linux platforms: those with systemd and flatpak.
const LINUX: &[Platform] = &[
    Platform::Arch,
    Platform::Debian,
    Platform::Fedora,
    Platform::Opensuse,
];

/// Where a package comes from. The order is the install order within the packages phase:
/// the platform's own manager first, then AUR, then flatpak.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    #[default]
    Pacman,
    Apt,
    Dnf,
    Zypper,
    Brew,
    Cask,
    Aur,
    Flatpak,
}

impl Source {
    pub const ALL: [Self; 8] = [
        Self::Pacman,
        Self::Apt,
        Self::Dnf,
        Self::Zypper,
        Self::Brew,
        Self::Cask,
        Self::Aur,
        Self::Flatpak,
    ];

    /// The platforms this source exists on.
    pub fn platforms(self) -> &'static [Platform] {
        match self {
            Self::Pacman | Self::Aur => &[Platform::Arch],
            Self::Apt => &[Platform::Debian],
            Self::Dnf => &[Platform::Fedora],
            Self::Zypper => &[Platform::Opensuse],
            Self::Brew | Self::Cask => &[Platform::Macos],
            Self::Flatpak => LINUX,
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Pacman => "pacman",
            Self::Apt => "apt",
            Self::Dnf => "dnf",
            Self::Zypper => "zypper",
            Self::Brew => "brew",
            Self::Cask => "cask",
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

/// The name of the token that the path component `part` is, if it is one: `{profile}` is
/// the token `profile`. A token is always a whole component.
pub fn token_name(part: &str) -> Option<&str> {
    part.strip_prefix('{')?.strip_suffix('}')
}

/// Where the value of a token comes from: `[tokens]` in module.toml.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenSource {
    /// `command = "…"`: bash runs it in the module folder, and what it prints is the value.
    Command(String),
    /// `glob = "~/…/*.default-release"`: the value is the name of the one path that matches.
    Glob(TrackedPath),
}

impl fmt::Display for TokenSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command(command) => write!(f, "command `{command}`"),
            Self::Glob(glob) => write!(f, "glob {glob}"),
        }
    }
}

/// The value of each token of the enabled modules, by name, or why it has none. Built by
/// [`crate::tokens::resolve`]; a token missing here has no enabled module defining it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tokens(BTreeMap<String, TokenValue>);

/// What a token stands for on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenValue {
    /// The folder or file name.
    Found(String),
    /// No value: the paths that use the token are skipped.
    Missing {
        /// Why, for the warning.
        reason: String,
    },
}

impl Tokens {
    /// Records what `name` stands for.
    pub fn insert(&mut self, name: impl Into<String>, value: TokenValue) {
        self.0.insert(name.into(), value);
    }

    /// The value of `name`, or why it has none.
    pub fn value(&self, name: &str) -> Result<&str, String> {
        match self.0.get(name) {
            Some(TokenValue::Found(value)) => Ok(value),
            Some(TokenValue::Missing { reason }) => Err(reason.clone()),
            None => Err("no module that runs here defines it".to_owned()),
        }
    }
}

/// The phases that run steps, in order. Packages, files and units have phases of their own
/// between them (see docs/src/commands.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StepPhase {
    /// Steps that must run before package installs (repos, flatpak remotes).
    Prepare,
    System,
    Session,
}

impl fmt::Display for StepPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Prepare => "prepare",
            Self::System => "system",
            Self::Session => "session",
        })
    }
}

/// A shell hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// What the step runs.
    pub command: StepCommand,
    /// Run only when `apply` writes a tracked file of the module. Never set on a `prepare`
    /// step, which runs before the files.
    pub on_change: bool,
}

/// What a step runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepCommand {
    /// Run with `bash -euo pipefail -c <command>`.
    Inline(String),
    /// Script path relative to the module directory.
    Script(PathBuf),
}

/// Scope of a unit: systemd's system and user managers, launchd's daemons and agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UnitScope {
    System,
    User,
    Daemon,
    Agent,
}

/// A unit to enable.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnitSpec {
    pub name: String,
    pub scope: UnitScope,
}

/// Name of a module's unit-file folder: `units/user/…`, `units/system/…`, ….
pub const UNITS_DIR: &str = "units";

impl UnitScope {
    pub const ALL: [Self; 4] = [Self::System, Self::User, Self::Daemon, Self::Agent];

    /// `system` / `user` / `daemon` / `agent`: the subfolder of `units/`, the `[units]` key
    /// and the word used in messages.
    pub fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Daemon => "daemon",
            Self::Agent => "agent",
        }
    }

    /// The platforms this scope exists on: systemd's on Linux, launchd's on macOS.
    pub fn platforms(self) -> &'static [Platform] {
        match self {
            Self::System | Self::User => LINUX,
            Self::Daemon | Self::Agent => &[Platform::Macos],
        }
    }

    /// Where unit files of this scope live on the target (`~/.config/systemd/user`); the
    /// unit backend decides (see [`crate::backend::UnitNaming::unit_dir`]).
    pub fn unit_dir(self) -> TrackedPath {
        crate::backend::naming(self).unit_dir(self)
    }
}

impl fmt::Display for UnitScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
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

    /// The unit this file defines (`backup.timer`) or belongs to
    /// (`sddm.service.d/override.conf` → `sddm.service`); `None` for anything else. See
    /// [`crate::backend::UnitNaming::unit_of`].
    pub fn unit(&self) -> Option<String> {
        crate::backend::naming(self.scope).unit_of(&self.rel)
    }
}

/// The keys a module can set at its top level and in a `[platform.<name>]` block.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Items {
    pub requires: Vec<ModuleName>,
    pub after: Vec<ModuleName>,
    /// In [`Source`] order, then list order.
    pub packages: Vec<PackageSpec>,
    pub track: Vec<TrackedPath>,
    pub generated: Vec<TrackedPath>,
    /// In [`UnitScope`] order, then list order.
    pub units: Vec<UnitSpec>,
    pub steps: BTreeMap<StepPhase, Step>,
}

impl Items {
    /// What applies on `platform`: everything but packages and units of sources and scopes
    /// that `platform` does not have.
    #[must_use]
    pub fn on(&self, platform: Platform) -> Self {
        Self {
            packages: self
                .packages
                .iter()
                .filter(|p| p.source.platforms().contains(&platform))
                .cloned()
                .collect(),
            units: self
                .units
                .iter()
                .filter(|u| u.scope.platforms().contains(&platform))
                .cloned()
                .collect(),
            ..self.clone()
        }
    }
}

/// A module as written, on every platform: what `domus why` shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Declared {
    /// The top-level keys, all sources and scopes included.
    pub top: Items,
    /// The `[platform.<name>]` blocks.
    pub blocks: BTreeMap<Platform, Items>,
    /// Every file in the module's `units/` folder, all scopes included, sorted.
    pub unit_files: Vec<UnitFile>,
}

impl Declared {
    /// The effective items on `platform`: the top level (what applies there), then the
    /// platform's block.
    pub fn effective(&self, platform: Platform) -> Items {
        let mut items = self.top.on(platform);
        if let Some(block) = self.blocks.get(&platform) {
            items.requires.extend(block.requires.iter().cloned());
            items.after.extend(block.after.iter().cloned());
            items.packages.extend(block.packages.iter().cloned());
            items.track.extend(block.track.iter().cloned());
            items.generated.extend(block.generated.iter().cloned());
            items.units.extend(block.units.iter().cloned());
            items
                .steps
                .extend(block.steps.iter().map(|(p, s)| (*p, s.clone())));
        }
        items
    }

    /// The unit files tracked on `platform`: those of the scopes it has.
    pub fn unit_files_on(&self, platform: Platform) -> Vec<UnitFile> {
        self.unit_files
            .iter()
            .filter(|f| f.scope.platforms().contains(&platform))
            .cloned()
            .collect()
    }
}

/// A fully parsed and validated module. The flat resource fields are the *effective* ones
/// for the platform of the [`Config`] it was loaded for; [`Module::declared`] keeps every
/// platform's.
#[derive(Debug, Clone, PartialEq, Eq)]
// Tests fill in only the fields they look at.
#[cfg_attr(test, derive(Default))]
pub struct Module {
    pub name: ModuleName,
    /// Absolute path of the module directory.
    pub dir: PathBuf,
    /// Why the module exists (`description` in module.toml).
    pub description: String,
    /// `disabled = true` in module.toml: the module is not applied.
    pub disabled: bool,
    /// `platforms` in module.toml: the module is applied only there. `None`: everywhere.
    pub platforms: Option<Vec<Platform>>,
    /// `machines` in module.toml, lowercase: the module is applied only on the machines
    /// with these names. `None`: on every machine.
    pub machines: Option<Vec<String>>,
    /// The module as written, for every platform.
    pub declared: Declared,
    pub requires: Vec<ModuleName>,
    pub after: Vec<ModuleName>,
    pub packages: Vec<PackageSpec>,
    pub track: Vec<TrackedPath>,
    pub generated: Vec<TrackedPath>,
    pub units: Vec<UnitSpec>,
    /// Files found in the module's `units/` folder for the scopes of the platform, sorted;
    /// tracked like `track` files.
    pub unit_files: Vec<UnitFile>,
    /// Only `Prepare`, `System` and `Session` are valid keys.
    pub steps: BTreeMap<StepPhase, Step>,
    /// `[tokens]` in module.toml, by name: the same on every platform.
    pub tokens: BTreeMap<String, TokenSource>,
}

/// The Flatpak installation that domus installs apps into: `flatpak` in domus.toml.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FlatpakInstallation {
    /// Shared by all users, in `/var/lib/flatpak`: the default of flatpak itself.
    #[default]
    System,
    /// For the current user only, in `~/.local/share/flatpak`.
    User,
}

impl FlatpakInstallation {
    /// The `flatpak` option that selects this installation.
    pub fn flag(self) -> &'static str {
        match self {
            Self::System => "--system",
            Self::User => "--user",
        }
    }
}

/// The machine profile (`domus.toml`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Profile {
    /// The AUR helper command (`paru`, `yay`, …); required when an enabled module lists
    /// AUR packages.
    pub aur_helper: Option<String>,
    /// The command that runs a command as root (`sudo`, `doas`, `run0`); `None` means
    /// `sudo`.
    pub sudo: Option<String>,
    /// The merge tool command line, with `{live}` and `{repo}`; `None` means `$DIFFPROG`,
    /// else `vimdiff`.
    pub merge: Option<String>,
    /// Commit the repo copies that `fetch`, `merge` and `adopt` write.
    pub commit: bool,
    /// The Flatpak installation for flatpak installs.
    pub flatpak: FlatpakInstallation,
}

/// Everything loaded from a config directory.
#[derive(Debug, Clone)]
pub struct Config {
    /// Absolute path of the config directory.
    pub dir: PathBuf,
    pub profile: Profile,
    /// The platform the modules' effective fields are for: the detected one.
    pub platform: Platform,
    /// The name of this machine (`--machine`, else the short hostname, lowercase); `None`
    /// when unknown, and then modules with `machines` are not applied.
    pub machine: Option<String>,
    pub modules: BTreeMap<ModuleName, Module>,
}

impl Module {
    /// The unit file tracked at `tracked`, if `tracked` is one of this module's.
    pub fn unit_file(&self, tracked: &TrackedPath) -> Option<&UnitFile> {
        self.unit_files.iter().find(|u| u.tracked() == *tracked)
    }

    /// Whether `platforms` (unset: every platform) includes `platform`.
    pub fn runs_on(&self, platform: Platform) -> bool {
        self.platforms
            .as_ref()
            .is_none_or(|list| list.contains(&platform))
    }

    /// Whether `machines` (unset: every machine) includes `machine`.
    pub fn runs_on_machine(&self, machine: Option<&str>) -> bool {
        self.machines
            .as_ref()
            .is_none_or(|list| machine.is_some_and(|m| list.iter().any(|x| x == m)))
    }

    /// Whether some machine runs both modules, as far as `machines` says.
    pub fn shares_a_machine(&self, other: &Self) -> bool {
        match (&self.machines, &other.machines) {
            (Some(a), Some(b)) => a.iter().any(|m| b.contains(m)),
            _ => true,
        }
    }

    /// The platforms the module runs on, in [`Platform::ALL`] order.
    pub fn targets(&self) -> impl Iterator<Item = Platform> + '_ {
        Platform::ALL.into_iter().filter(|p| self.runs_on(*p))
    }
}

impl Config {
    /// Whether module `name` exists and has `disabled = true`.
    pub fn is_disabled(&self, name: &ModuleName) -> bool {
        self.modules.get(name).is_some_and(|m| m.disabled)
    }

    /// Whether module `name` exists, is not disabled and runs on this platform and machine.
    pub fn is_applied(&self, name: &ModuleName) -> bool {
        self.modules.get(name).is_some_and(|m| {
            !m.disabled && m.runs_on(self.platform) && m.runs_on_machine(self.machine.as_deref())
        })
    }

    /// The disabled modules, by name.
    pub fn disabled(&self) -> impl Iterator<Item = &ModuleName> {
        self.modules
            .values()
            .filter(|m| m.disabled)
            .map(|m| &m.name)
    }

    /// The modules skipped because `platforms` leaves this platform out (disabled ones
    /// excluded: they are listed as disabled), by name.
    pub fn other_platforms(&self) -> impl Iterator<Item = &ModuleName> {
        self.modules
            .values()
            .filter(|m| !m.disabled && !m.runs_on(self.platform))
            .map(|m| &m.name)
    }

    /// The modules skipped because `machines` leaves this machine out (disabled ones and
    /// those of other platforms excluded: they are listed as such), by name.
    pub fn other_machines(&self) -> impl Iterator<Item = &ModuleName> {
        self.modules
            .values()
            .filter(|m| {
                !m.disabled
                    && m.runs_on(self.platform)
                    && !m.runs_on_machine(self.machine.as_deref())
            })
            .map(|m| &m.name)
    }
}

/// Where domus operates: `/` normally, a temp dir in tests, `/mnt` from an install ISO.
#[derive(Debug, Clone)]
#[cfg_attr(test, derive(Default))]
pub struct Target {
    /// The root all live paths are resolved under.
    pub root: PathBuf,
    /// The user's home directory *as seen inside root* (e.g. `/home/zerbi`).
    pub home: PathBuf,
    /// The command that runs a command as root on the live system: `sudo` in domus.toml,
    /// else [`Target::DEFAULT_SUDO`].
    pub sudo: String,
    /// The values of the tokens that tracked paths use, for their live location.
    pub tokens: Tokens,
}

impl Target {
    /// The root command when domus.toml sets no `sudo`.
    pub const DEFAULT_SUDO: &str = "sudo";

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
        assert_eq!(unit_file(UnitScope::User, "README").unit(), None);
    }
}
