//! Package backends: pacman, AUR (through the configured helper), apt, dnf, zypper,
//! flatpak and Homebrew (formulae and casks), the desired-set computation, and
//! bootstrapping the AUR helper.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;

use crate::model::{FlatpakInstallation, Module, ModuleName, Profile, Source, Target};

use super::error::BackendError;
use super::runner::{Cmd, CmdOutput, CommandRunner, checked_interactive, checked_output};

/// The union of packages declared by `modules`, per source.
///
/// A name declared with two different sources is an error naming both modules (the first one
/// in `modules` order is reported as `first_module`).
pub fn desired_packages(
    modules: &[&Module],
) -> Result<BTreeMap<Source, BTreeSet<String>>, BackendError> {
    let mut seen: BTreeMap<&str, (Source, &ModuleName)> = BTreeMap::new();
    let mut desired: BTreeMap<Source, BTreeSet<String>> = BTreeMap::new();
    for module in modules {
        for package in &module.packages {
            match seen.get(package.name.as_str()) {
                Some(&(source, _)) if source == package.source => {}
                Some(&(source, first)) => {
                    return Err(BackendError::PackageSourceConflict {
                        name: package.name.clone(),
                        first_module: first.clone(),
                        first_source: source,
                        second_module: module.name.clone(),
                        second_source: package.source,
                    });
                }
                None => {
                    seen.insert(&package.name, (package.source, &module.name));
                    desired
                        .entry(package.source)
                        .or_default()
                        .insert(package.name.clone());
                }
            }
        }
    }
    Ok(desired)
}

/// A package manager domus can query and install with. Removal is out of scope.
pub trait PackageBackend {
    /// Names (or flatpak application IDs) currently installed.
    fn installed(&self) -> Result<BTreeSet<String>, BackendError>;

    /// Installs `names`, attached to the terminal so the tool can prompt. Does nothing when
    /// `names` is empty.
    fn install(&self, names: &[String]) -> Result<(), BackendError>;

    /// The subset of `wanted` that is not installed, sorted. Does not query anything when
    /// `wanted` is empty.
    fn missing(&self, wanted: &BTreeSet<String>) -> Result<Vec<String>, BackendError> {
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let installed = self.installed()?;
        Ok(wanted.difference(&installed).cloned().collect())
    }

    /// The program that this backend runs, when the system may lack it until `apply`
    /// installs it: from a `prepare` step or with an earlier package. `None` when the
    /// platform always has it.
    fn program(&self) -> Option<&'static str> {
        None
    }
}

const FLATPAK: &str = "flatpak";
const BREW: &str = "brew";

/// Fails with [`BackendError::ProgramNotFound`] when `program` is not in `PATH`.
fn require_program(runner: &dyn CommandRunner, program: &'static str) -> Result<(), BackendError> {
    if runner.has_program(program) {
        Ok(())
    } else {
        Err(BackendError::ProgramNotFound { program })
    }
}

/// The backend for `source`, with the settings of `profile` (domus.toml) that it uses to
/// install: `aur_helper` for the AUR backend, `flatpak` for the flatpak backend.
pub fn package_backend<'a>(
    source: Source,
    runner: &'a dyn CommandRunner,
    target: &'a Target,
    profile: &'a Profile,
) -> Box<dyn PackageBackend + 'a> {
    match source {
        Source::Pacman => Box::new(Pacman::new(runner, target)),
        Source::Aur => Box::new(Aur::new(runner, target, profile.aur_helper.as_deref())),
        Source::Flatpak => Box::new(Flatpak::new(runner, target, profile.flatpak)),
        Source::Apt => Box::new(Apt::new(runner, target)),
        Source::Dnf => Box::new(Dnf::new(runner, target)),
        Source::Zypper => Box::new(Zypper::new(runner, target)),
        Source::Brew => Box::new(Homebrew::new(runner, false)),
        Source::Cask => Box::new(Homebrew::new(runner, true)),
    }
}

/// Official repositories via `pacman`.
///
/// Live system: `pacman -Qq` / `sudo pacman -S --needed <names>`.
/// Other root: `pacman --root <root> -Qq` / `pacman --root <root> -S --needed <names>`
/// (no sudo: when targeting another root, domus is expected to already run as root).
#[derive(Clone, Copy)]
pub struct Pacman<'a> {
    runner: &'a dyn CommandRunner,
    target: &'a Target,
}

impl<'a> Pacman<'a> {
    /// A pacman backend operating on `target`.
    pub fn new(runner: &'a dyn CommandRunner, target: &'a Target) -> Self {
        Self { runner, target }
    }
}

impl PackageBackend for Pacman<'_> {
    fn installed(&self) -> Result<BTreeSet<String>, BackendError> {
        pacman_installed(self.runner, self.target)
    }

    fn install(&self, names: &[String]) -> Result<(), BackendError> {
        if names.is_empty() {
            return Ok(());
        }
        let cmd = if self.target.is_live_system() {
            Cmd::new(&self.target.sudo).arg("pacman")
        } else {
            Cmd::new("pacman").args(root_args(self.target))
        };
        let cmd = cmd.args(["-S", "--needed"]).args(names);
        checked_interactive(self.runner, &cmd)
    }
}

/// AUR packages via the configured helper. Foreign packages are in the pacman database, so
/// the installed list comes from `pacman -Qq` (`pacman --root <root> -Qq` for another root)
/// and needs no helper. Install: `<helper> -S --needed <names>` (pacman syntax, which paru,
/// yay and pikaur all accept); refused for a non-`/` root or without a helper.
#[derive(Clone, Copy)]
pub struct Aur<'a> {
    runner: &'a dyn CommandRunner,
    target: &'a Target,
    helper: Option<&'a str>,
}

impl<'a> Aur<'a> {
    /// An AUR backend operating on `target`, installing with `helper`.
    pub fn new(runner: &'a dyn CommandRunner, target: &'a Target, helper: Option<&'a str>) -> Self {
        Self {
            runner,
            target,
            helper,
        }
    }
}

impl PackageBackend for Aur<'_> {
    fn installed(&self) -> Result<BTreeSet<String>, BackendError> {
        pacman_installed(self.runner, self.target)
    }

    fn install(&self, names: &[String]) -> Result<(), BackendError> {
        if names.is_empty() {
            return Ok(());
        }
        if !self.target.is_live_system() {
            return Err(BackendError::UnsupportedRoot {
                message: "AUR installs need the live system",
                root: self.target.root.clone(),
            });
        }
        let helper = self.helper.ok_or(BackendError::NoAurHelper)?;
        let cmd = Cmd::new(helper).args(["-S", "--needed"]).args(names);
        checked_interactive(self.runner, &cmd)
    }
}

/// Packages needed to build an AUR package with `makepkg`.
pub const AUR_BUILD_DEPS: [&str; 2] = ["git", "base-devel"];

/// Builds and installs the AUR helper `helper` from the AUR, on the live system:
/// `sudo pacman -S --needed git base-devel`, then in a fresh temporary directory
/// `git clone https://aur.archlinux.org/<helper>.git` and `makepkg -si` in the clone. All
/// attached to the terminal, so pacman and makepkg can prompt. The temporary directory is
/// removed afterwards, also when a command failed.
pub fn bootstrap_aur_helper(
    runner: &dyn CommandRunner,
    target: &Target,
    helper: &str,
) -> Result<(), BackendError> {
    if !target.is_live_system() {
        return Err(BackendError::UnsupportedRoot {
            message: "AUR installs need the live system",
            root: target.root.clone(),
        });
    }
    let deps = Cmd::new(&target.sudo)
        .args(["pacman", "-S", "--needed"])
        .args(AUR_BUILD_DEPS);
    checked_interactive(runner, &deps)?;

    let tmp = tempfile::Builder::new()
        .prefix("domus-aur-")
        .tempdir()
        .map_err(|source| BackendError::TempDir { source })?;
    let clone_dir = tmp.path().join(helper);
    let clone = Cmd::new("git")
        .arg("clone")
        .arg(format!("https://aur.archlinux.org/{helper}.git"))
        .arg(&clone_dir);
    checked_interactive(runner, &clone)?;
    let build = Cmd::new("makepkg").arg("-si").current_dir(&clone_dir);
    checked_interactive(runner, &build)?;

    let path = tmp.path().to_path_buf();
    if let Err(e) = tmp.close() {
        tracing::warn!("cannot remove {}: {e}", path.display());
    }
    Ok(())
}

/// Flatpak applications from flathub.
///
/// `flatpak list --app --columns=application` (apps of every installation, so an app in
/// the other installation counts as installed) / `flatpak install --system|--user -y
/// flathub <ids>`. No root command: flatpak asks polkit for a system install. Not
/// supported with a non-`/` root.
#[derive(Clone, Copy)]
pub struct Flatpak<'a> {
    runner: &'a dyn CommandRunner,
    target: &'a Target,
    installation: FlatpakInstallation,
}

impl<'a> Flatpak<'a> {
    /// A flatpak backend operating on `target`, installing into `installation`.
    pub fn new(
        runner: &'a dyn CommandRunner,
        target: &'a Target,
        installation: FlatpakInstallation,
    ) -> Self {
        Self {
            runner,
            target,
            installation,
        }
    }

    fn require_live(&self) -> Result<(), BackendError> {
        if self.target.is_live_system() {
            Ok(())
        } else {
            Err(BackendError::UnsupportedRoot {
                message: "flatpak is not supported with --root",
                root: self.target.root.clone(),
            })
        }
    }
}

impl PackageBackend for Flatpak<'_> {
    fn installed(&self) -> Result<BTreeSet<String>, BackendError> {
        self.require_live()?;
        let cmd = Cmd::new(FLATPAK).args(["list", "--app", "--columns=application"]);
        let output = checked_output(self.runner, &cmd)?;
        Ok(parse_flatpak_list(&output.stdout))
    }

    fn install(&self, names: &[String]) -> Result<(), BackendError> {
        if names.is_empty() {
            return Ok(());
        }
        self.require_live()?;
        require_program(self.runner, FLATPAK)?;
        let cmd = Cmd::new(FLATPAK)
            .args(["install", self.installation.flag(), "-y", "flathub"])
            .args(names);
        checked_interactive(self.runner, &cmd)
    }

    fn program(&self) -> Option<&'static str> {
        Some(FLATPAK)
    }
}

/// Debian and Ubuntu repositories via `apt-get`, on the live system only.
///
/// `dpkg-query -W --showformat='${db:Status-Abbrev} ${Package}:${Architecture}\n'` (fully
/// installed packages: status `ii`) / `sudo apt-get update`, then
/// `sudo apt-get install --no-upgrade <names>`. Not supported with a non-`/` root.
#[derive(Clone, Copy)]
pub struct Apt<'a> {
    runner: &'a dyn CommandRunner,
    target: &'a Target,
}

impl<'a> Apt<'a> {
    /// An apt backend operating on `target`.
    pub fn new(runner: &'a dyn CommandRunner, target: &'a Target) -> Self {
        Self { runner, target }
    }

    fn require_live(&self) -> Result<(), BackendError> {
        if self.target.is_live_system() {
            Ok(())
        } else {
            Err(BackendError::UnsupportedRoot {
                message: "apt installs need the live system",
                root: self.target.root.clone(),
            })
        }
    }
}

impl PackageBackend for Apt<'_> {
    fn installed(&self) -> Result<BTreeSet<String>, BackendError> {
        self.require_live()?;
        let cmd = Cmd::new("dpkg-query").args([
            "-W",
            r"--showformat=${db:Status-Abbrev} ${Package}:${Architecture}\n",
        ]);
        let output = checked_output(self.runner, &cmd)?;
        Ok(parse_dpkg_query(&output.stdout))
    }

    fn install(&self, names: &[String]) -> Result<(), BackendError> {
        if names.is_empty() {
            return Ok(());
        }
        self.require_live()?;
        // A repository added by a `prepare` step is unknown to apt until its index is
        // fetched. Updating before every install that has work keeps the rule simple.
        let update = Cmd::new(&self.target.sudo).args(["apt-get", "update"]);
        checked_interactive(self.runner, &update)?;
        let cmd = Cmd::new(&self.target.sudo)
            .args(["apt-get", "install", "--no-upgrade"])
            .args(names);
        checked_interactive(self.runner, &cmd)
    }
}

/// Fedora repositories via `dnf`.
///
/// Live system: `rpm -qa --qf '%{NAME}\n'` / `sudo dnf install <names>`.
/// Other root: `rpm --root <root> -qa --qf '%{NAME}\n'` /
/// `dnf --installroot=<root> install <names>` (no sudo, as for pacman).
#[derive(Clone, Copy)]
pub struct Dnf<'a> {
    runner: &'a dyn CommandRunner,
    target: &'a Target,
}

impl<'a> Dnf<'a> {
    /// A dnf backend operating on `target`.
    pub fn new(runner: &'a dyn CommandRunner, target: &'a Target) -> Self {
        Self { runner, target }
    }
}

impl PackageBackend for Dnf<'_> {
    fn installed(&self) -> Result<BTreeSet<String>, BackendError> {
        rpm_installed(self.runner, self.target)
    }

    fn install(&self, names: &[String]) -> Result<(), BackendError> {
        if names.is_empty() {
            return Ok(());
        }
        let cmd = if self.target.is_live_system() {
            Cmd::new(&self.target.sudo).arg("dnf")
        } else {
            let mut installroot = OsString::from("--installroot=");
            installroot.push(&self.target.root);
            Cmd::new("dnf").arg(installroot)
        };
        let cmd = cmd.arg("install").args(names);
        checked_interactive(self.runner, &cmd)
    }
}

/// openSUSE repositories via `zypper`.
///
/// Live system: `rpm -qa --qf '%{NAME}\n'` / `sudo zypper install <names>`.
/// Other root: `rpm --root <root> -qa --qf '%{NAME}\n'` /
/// `zypper --root <root> install <names>` (no sudo, as for pacman).
#[derive(Clone, Copy)]
pub struct Zypper<'a> {
    runner: &'a dyn CommandRunner,
    target: &'a Target,
}

impl<'a> Zypper<'a> {
    /// A zypper backend operating on `target`.
    pub fn new(runner: &'a dyn CommandRunner, target: &'a Target) -> Self {
        Self { runner, target }
    }
}

impl PackageBackend for Zypper<'_> {
    fn installed(&self) -> Result<BTreeSet<String>, BackendError> {
        rpm_installed(self.runner, self.target)
    }

    fn install(&self, names: &[String]) -> Result<(), BackendError> {
        if names.is_empty() {
            return Ok(());
        }
        let cmd = if self.target.is_live_system() {
            Cmd::new(&self.target.sudo).arg("zypper")
        } else {
            Cmd::new("zypper").args(root_args(self.target))
        };
        let cmd = cmd.arg("install").args(names);
        checked_interactive(self.runner, &cmd)
    }
}

/// Homebrew formulae (`brew`) or casks (`cask`), on macOS. `brew` comes from `PATH` and
/// never runs under sudo (Homebrew refuses root).
///
/// `brew list --formula -1` / `brew install <names>`; for casks `brew list --cask -1` /
/// `brew install --cask <names>`. A tap-qualified name (`owner/tap/name`) counts as
/// installed when `brew list` shows `name`.
#[derive(Clone, Copy)]
pub struct Homebrew<'a> {
    runner: &'a dyn CommandRunner,
    cask: bool,
}

impl<'a> Homebrew<'a> {
    /// A Homebrew backend for casks (`cask`) or formulae.
    pub fn new(runner: &'a dyn CommandRunner, cask: bool) -> Self {
        Self { runner, cask }
    }
}

impl PackageBackend for Homebrew<'_> {
    fn installed(&self) -> Result<BTreeSet<String>, BackendError> {
        let kind = if self.cask { "--cask" } else { "--formula" };
        let cmd = Cmd::new(BREW).args(["list", kind, "-1"]);
        Ok(parse_lines(&checked_output(self.runner, &cmd)?.stdout))
    }

    fn install(&self, names: &[String]) -> Result<(), BackendError> {
        if names.is_empty() {
            return Ok(());
        }
        require_program(self.runner, BREW)?;
        let cmd = Cmd::new(BREW).arg("install");
        let cmd = if self.cask { cmd.arg("--cask") } else { cmd };
        checked_interactive(self.runner, &cmd.args(names))
    }

    fn missing(&self, wanted: &BTreeSet<String>) -> Result<Vec<String>, BackendError> {
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let installed = self.installed()?;
        Ok(wanted
            .iter()
            .filter(|name| {
                let short = name.rsplit('/').next().unwrap_or(name);
                !installed.contains(short)
            })
            .cloned()
            .collect())
    }

    fn program(&self) -> Option<&'static str> {
        Some(BREW)
    }
}

/// `--root <root>` for a non-live target, nothing otherwise.
fn root_args(target: &Target) -> Vec<OsString> {
    if target.is_live_system() {
        Vec::new()
    } else {
        vec!["--root".into(), target.root.clone().into_os_string()]
    }
}

fn pacman_installed(
    runner: &dyn CommandRunner,
    target: &Target,
) -> Result<BTreeSet<String>, BackendError> {
    let cmd = Cmd::new("pacman").args(root_args(target)).arg("-Qq");
    let output = runner.output(&cmd)?;
    if output.status.success() || pacman_db_empty(&output) {
        return Ok(parse_lines(&output.stdout));
    }
    Err(BackendError::command_failed(
        cmd.to_string(),
        output.status,
        &output.stderr,
    ))
}

/// `pacman -Qq` also exits 1 when nothing is installed (a fresh `--root`): no output, at
/// most warnings, where a real failure prints an `error:` line.
fn pacman_db_empty(output: &CmdOutput) -> bool {
    output.status.code == Some(1)
        && output.stdout.trim().is_empty()
        && !output.stderr.lines().any(|l| l.starts_with("error:"))
}

/// Installed rpm package names, for dnf and zypper (both keep their packages in the rpm
/// database).
fn rpm_installed(
    runner: &dyn CommandRunner,
    target: &Target,
) -> Result<BTreeSet<String>, BackendError> {
    let cmd = Cmd::new("rpm")
        .args(root_args(target))
        .args(["-qa", "--qf", r"%{NAME}\n"]);
    let output = checked_output(runner, &cmd)?;
    Ok(parse_lines(&output.stdout))
}

/// `<status> <name>:<arch>` lines from `dpkg-query`: the fully installed packages (status
/// `ii`), each both as `name` and as `name:arch`, so a module may list `libc6` or, for one
/// architecture, `libc6:i386`.
fn parse_dpkg_query(stdout: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for line in stdout.lines() {
        let mut fields = line.split_whitespace();
        let (Some("ii"), Some(qualified), None) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if let Some((name, _arch)) = qualified.split_once(':') {
            names.insert(name.to_owned());
        }
        names.insert(qualified.to_owned());
    }
    names
}

/// One name per line; blank lines and surrounding whitespace ignored.
fn parse_lines(stdout: &str) -> BTreeSet<String> {
    stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Like [`parse_lines`], also dropping the `Application ID` header flatpak prints when
/// attached to a terminal (application IDs never contain whitespace).
fn parse_flatpak_list(stdout: &str) -> BTreeSet<String> {
    let mut ids = parse_lines(stdout);
    ids.retain(|line| !line.contains(char::is_whitespace) && line != "Application");
    ids
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::backend::testutil::{FakeRunner, Reply};
    use crate::model::PackageSpec;

    /// A profile with `aur_helper` set to `name`.
    fn helper(name: &str) -> Profile {
        Profile {
            aur_helper: Some(name.into()),
            ..Profile::default()
        }
    }

    fn live() -> Target {
        Target {
            root: PathBuf::from("/"),
            home: PathBuf::from("/home/u"),
            sudo: "sudo".into(),
            ..Target::default()
        }
    }

    fn chroot() -> Target {
        Target {
            root: PathBuf::from("/mnt"),
            home: PathBuf::from("/home/u"),
            sudo: "sudo".into(),
            ..Target::default()
        }
    }

    fn module(name: &str, packages: &[(&str, Source)]) -> Module {
        Module {
            name: ModuleName(name.into()),
            dir: PathBuf::from(format!("/cfg/modules/{name}")),
            description: "test".into(),
            packages: packages
                .iter()
                .map(|&(name, source)| PackageSpec {
                    name: name.into(),
                    source,
                })
                .collect(),
            ..Module::default()
        }
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    fn set(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn desired_packages_unions_per_source() {
        let a = module("a", &[("git", Source::Pacman), ("paru-bin", Source::Aur)]);
        let b = module(
            "b",
            &[
                ("git", Source::Pacman),
                ("vim", Source::Pacman),
                ("app.zen_browser.zen", Source::Flatpak),
            ],
        );
        let desired = desired_packages(&[&a, &b]).unwrap();
        assert_eq!(desired.len(), 3);
        assert_eq!(desired[&Source::Pacman], set(&["git", "vim"]));
        assert_eq!(desired[&Source::Aur], set(&["paru-bin"]));
        assert_eq!(desired[&Source::Flatpak], set(&["app.zen_browser.zen"]));
        assert!(desired_packages(&[]).unwrap().is_empty());
    }

    #[test]
    fn desired_packages_conflicting_sources_name_both_modules() {
        let a = module("editor", &[("code", Source::Pacman)]);
        let b = module("work", &[("code", Source::Aur)]);
        let err = desired_packages(&[&a, &b]).unwrap_err();
        assert_eq!(
            err.to_string(),
            "package `code` is declared from pacman by module `editor` and from aur by module `work`"
        );
    }

    #[test]
    fn pacman_live_commands() {
        let target = live();
        let fake = FakeRunner::new().with("pacman -Qq", Reply::ok("git\n\nvim\n  base  \n"));
        let pacman = Pacman::new(&fake, &target);
        assert_eq!(pacman.installed().unwrap(), set(&["base", "git", "vim"]));
        pacman.install(&names(&["git", "htop"])).unwrap();
        assert_eq!(
            fake.command_lines(),
            ["pacman -Qq", "sudo pacman -S --needed git htop"]
        );
        let calls = fake.invocations();
        assert!(!calls[0].interactive);
        assert!(calls[1].interactive);
    }

    #[test]
    fn pacman_root_commands() {
        let target = chroot();
        let fake = FakeRunner::new();
        let pacman = Pacman::new(&fake, &target);
        pacman.installed().unwrap();
        pacman.install(&names(&["git"])).unwrap();
        assert_eq!(
            fake.command_lines(),
            [
                "pacman --root /mnt -Qq",
                "pacman --root /mnt -S --needed git"
            ]
        );
    }

    #[test]
    fn aur_live_commands() {
        let target = live();
        let fake = FakeRunner::new().with("pacman -Qq", Reply::ok("paru-bin\n"));
        let aur = Aur::new(&fake, &target, Some("paru"));
        assert_eq!(aur.installed().unwrap(), set(&["paru-bin"]));
        aur.install(&names(&["visual-studio-code-bin"])).unwrap();
        assert_eq!(
            fake.command_lines(),
            ["pacman -Qq", "paru -S --needed visual-studio-code-bin"]
        );
        assert!(fake.invocations()[1].interactive);
    }

    #[test]
    fn aur_installs_with_the_configured_helper() {
        let target = live();
        let fake = FakeRunner::new();
        let profile = helper("yay");
        let aur = package_backend(Source::Aur, &fake, &target, &profile);
        aur.install(&names(&["a", "b"])).unwrap();
        assert_eq!(fake.command_lines(), ["yay -S --needed a b"]);
    }

    #[test]
    fn aur_without_helper_queries_but_refuses_install() {
        let target = live();
        let fake = FakeRunner::new();
        let aur = Aur::new(&fake, &target, None);
        aur.installed().unwrap();
        assert_eq!(
            aur.install(&names(&["x"])).unwrap_err().to_string(),
            "no AUR helper configured: set `aur_helper` in domus.toml"
        );
        assert_eq!(fake.command_lines(), ["pacman -Qq"]);
    }

    /// The temporary directory the bootstrap cloned into, from the `git clone` call.
    fn clone_dir(fake: &FakeRunner) -> PathBuf {
        let clone = fake
            .invocations()
            .into_iter()
            .find(|i| i.cmd.program == "git")
            .unwrap();
        PathBuf::from(clone.cmd.args.last().unwrap())
    }

    #[test]
    fn bootstrap_builds_the_helper_in_a_temp_dir() {
        let target = live();
        let fake = FakeRunner::new();
        bootstrap_aur_helper(&fake, &target, "yay").unwrap();
        let dir = clone_dir(&fake);
        assert!(dir.ends_with("yay"));
        let lines = fake.command_lines();
        assert_eq!(
            lines,
            [
                "sudo pacman -S --needed git base-devel".to_owned(),
                format!(
                    "git clone https://aur.archlinux.org/yay.git {}",
                    dir.display()
                ),
                "makepkg -si".to_owned(),
            ]
        );
        let calls = fake.invocations();
        assert!(calls.iter().all(|c| c.interactive));
        assert_eq!(calls[2].cmd.cwd.as_deref(), Some(dir.as_path()));
        assert!(!dir.parent().unwrap().exists(), "temp dir left behind");
    }

    #[test]
    fn bootstrap_failure_removes_the_temp_dir() {
        let target = live();
        let fake = FakeRunner::new().with("makepkg -si", Reply::exit(1, "", ""));
        let err = bootstrap_aur_helper(&fake, &target, "paru").unwrap_err();
        assert_eq!(err.to_string(), "`makepkg -si` failed (exit code 1)");
        assert!(!clone_dir(&fake).parent().unwrap().exists());
    }

    #[test]
    fn bootstrap_stops_when_build_deps_fail() {
        let target = live();
        let fake = FakeRunner::new().with(
            "sudo pacman -S --needed git base-devel",
            Reply::exit(1, "", ""),
        );
        assert!(bootstrap_aur_helper(&fake, &target, "paru").is_err());
        assert_eq!(fake.command_lines().len(), 1);
    }

    #[test]
    fn bootstrap_refused_under_root() {
        let target = chroot();
        let fake = FakeRunner::new();
        let err = bootstrap_aur_helper(&fake, &target, "paru").unwrap_err();
        assert_eq!(
            err.to_string(),
            "AUR installs need the live system (target root: /mnt)"
        );
        assert_eq!(fake.command_lines(), Vec::<String>::new());
    }

    #[test]
    fn aur_root_queries_but_refuses_install() {
        let target = chroot();
        let fake = FakeRunner::new();
        let aur = Aur::new(&fake, &target, Some("paru"));
        aur.installed().unwrap();
        let err = aur.install(&names(&["x"])).unwrap_err();
        assert_eq!(
            err.to_string(),
            "AUR installs need the live system (target root: /mnt)"
        );
        assert_eq!(fake.command_lines(), ["pacman --root /mnt -Qq"]);
    }

    #[test]
    fn flatpak_live_commands_and_header_parsing() {
        let target = live();
        let fake = FakeRunner::new().with(
            "flatpak list --app --columns=application",
            Reply::ok("Application ID\n\napp.zen_browser.zen\ncom.github.tchx84.Flatseal\n\n"),
        );
        let profile = Profile::default();
        let flatpak = package_backend(Source::Flatpak, &fake, &target, &profile);
        assert_eq!(
            flatpak.installed().unwrap(),
            set(&["app.zen_browser.zen", "com.github.tchx84.Flatseal"])
        );
        flatpak
            .install(&names(&["com.obsproject.Studio", "org.gimp.GIMP"]))
            .unwrap();
        assert_eq!(
            fake.command_lines(),
            [
                "flatpak list --app --columns=application",
                "flatpak install --system -y flathub com.obsproject.Studio org.gimp.GIMP"
            ]
        );
        assert!(fake.invocations()[1].interactive);
    }

    #[test]
    fn flatpak_user_installation() {
        let target = live();
        let fake = FakeRunner::new();
        let profile = Profile {
            flatpak: FlatpakInstallation::User,
            ..Profile::default()
        };
        let flatpak = package_backend(Source::Flatpak, &fake, &target, &profile);
        flatpak.install(&names(&["org.gimp.GIMP"])).unwrap();
        assert_eq!(
            fake.command_lines(),
            ["flatpak install --user -y flathub org.gimp.GIMP"]
        );
    }

    #[test]
    fn install_fails_when_the_manager_is_not_in_path() {
        let target = live();
        for (source, program) in [
            (Source::Flatpak, "flatpak"),
            (Source::Brew, "brew"),
            (Source::Cask, "brew"),
        ] {
            let fake = FakeRunner::new().without_program(program);
            let profile = Profile::default();
            let backend = package_backend(source, &fake, &target, &profile);
            assert_eq!(backend.program(), Some(program));
            assert_eq!(
                backend.install(&names(&["x"])).unwrap_err().to_string(),
                format!("`{program}` is not in PATH: install it in a prepare step")
            );
            assert_eq!(fake.command_lines(), Vec::<String>::new());
        }
    }

    #[test]
    fn flatpak_root_unsupported() {
        let target = chroot();
        let fake = FakeRunner::new();
        let flatpak = Flatpak::new(&fake, &target, FlatpakInstallation::System);
        let err = flatpak.installed().unwrap_err();
        assert_eq!(
            err.to_string(),
            "flatpak is not supported with --root (target root: /mnt)"
        );
        assert!(flatpak.install(&names(&["x"])).is_err());
        // Nothing wanted: no query, no error.
        assert_eq!(
            flatpak.missing(&BTreeSet::new()).unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(fake.command_lines(), Vec::<String>::new());
    }

    #[test]
    fn missing_diffs_against_installed() {
        let target = live();
        let fake = FakeRunner::new().with("pacman -Qq", Reply::ok("git\nvim\n"));
        let profile = Profile::default();
        let pacman = package_backend(Source::Pacman, &fake, &target, &profile);
        let missing = pacman.missing(&set(&["htop", "git", "base"])).unwrap();
        assert_eq!(missing, names(&["base", "htop"]));
        assert_eq!(
            pacman.missing(&set(&["git"])).unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn empty_install_runs_nothing() {
        let target = live();
        let fake = FakeRunner::new();
        for source in [
            Source::Pacman,
            Source::Apt,
            Source::Dnf,
            Source::Zypper,
            Source::Aur,
            Source::Flatpak,
        ] {
            let profile = helper("paru");
            let backend = package_backend(source, &fake, &target, &profile);
            backend.install(&[]).unwrap();
        }
        assert_eq!(fake.command_lines(), Vec::<String>::new());
    }

    const DPKG_QUERY: &str =
        r"dpkg-query -W '--showformat=${db:Status-Abbrev} ${Package}:${Architecture}\n'";

    #[test]
    fn brew_commands() {
        let target = live();
        let fake = FakeRunner::new().with("brew list --formula -1", Reply::ok("git\nripgrep\n\n"));
        let profile = Profile::default();
        let brew = package_backend(Source::Brew, &fake, &target, &profile);
        assert_eq!(
            brew.missing(&set(&["git", "fd", "me/tap/ripgrep"]))
                .unwrap(),
            names(&["fd"])
        );
        brew.install(&names(&["fd", "jq"])).unwrap();
        assert_eq!(
            fake.command_lines(),
            ["brew list --formula -1", "brew install fd jq"]
        );
        let calls = fake.invocations();
        assert!(!calls[0].interactive);
        assert!(calls[1].interactive);
    }

    #[test]
    fn cask_commands() {
        let target = live();
        let fake = FakeRunner::new().with("brew list --cask -1", Reply::ok("kitty\n"));
        let profile = Profile::default();
        let cask = package_backend(Source::Cask, &fake, &target, &profile);
        assert_eq!(
            cask.missing(&set(&["kitty", "firefox"])).unwrap(),
            names(&["firefox"])
        );
        cask.install(&names(&["firefox"])).unwrap();
        cask.install(&[]).unwrap();
        assert_eq!(
            fake.command_lines(),
            ["brew list --cask -1", "brew install --cask firefox"]
        );
        assert!(fake.invocations()[1].interactive);
    }

    #[test]
    fn brew_failures_carry_command_and_stderr() {
        let target = live();
        let fake = FakeRunner::new()
            .with(
                "brew list --formula -1",
                Reply::exit(1, "", "Error: boom\n"),
            )
            .with("brew install nope", Reply::exit(1, "", ""));
        let profile = Profile::default();
        let brew = package_backend(Source::Brew, &fake, &target, &profile);
        assert_eq!(
            brew.missing(&set(&["git"])).unwrap_err().to_string(),
            "`brew list --formula -1` failed (exit code 1):\nError: boom"
        );
        assert_eq!(
            brew.install(&names(&["nope"])).unwrap_err().to_string(),
            "`brew install nope` failed (exit code 1)"
        );
    }

    #[test]
    fn apt_live_commands_and_status_parsing() {
        let target = live();
        let fake = FakeRunner::new().with(
            DPKG_QUERY,
            Reply::ok(
                "ii  bash:amd64\n\
                 rc  oldpkg:amd64\n\
                 iU  halfdone:amd64\n\
                 iiR broken:amd64\n\
                 ii  libc6:amd64\n\
                 ii  libc6:i386\n\
                 ii  tzdata:all\n\
                 \n",
            ),
        );
        let profile = Profile::default();
        let apt = package_backend(Source::Apt, &fake, &target, &profile);
        assert_eq!(
            apt.installed().unwrap(),
            set(&[
                "bash",
                "bash:amd64",
                "libc6",
                "libc6:amd64",
                "libc6:i386",
                "tzdata",
                "tzdata:all",
            ])
        );
        assert_eq!(
            apt.missing(&set(&["bash", "libc6:i386", "oldpkg", "zlib1g:i386"]))
                .unwrap(),
            names(&["oldpkg", "zlib1g:i386"])
        );
        apt.install(&names(&["kitty", "htop"])).unwrap();
        assert_eq!(
            fake.command_lines()[2..],
            [
                "sudo apt-get update",
                "sudo apt-get install --no-upgrade kitty htop"
            ]
        );
        let calls = fake.invocations();
        assert!(!calls[0].interactive);
        assert!(calls[2].interactive && calls[3].interactive);
    }

    #[test]
    fn apt_failed_update_stops_before_install() {
        let target = live();
        let fake = FakeRunner::new().with("sudo apt-get update", Reply::exit(100, "", ""));
        let apt = Apt::new(&fake, &target);
        assert_eq!(
            apt.install(&names(&["kitty"])).unwrap_err().to_string(),
            "`sudo apt-get update` failed (exit code 100)"
        );
        assert_eq!(fake.command_lines(), ["sudo apt-get update"]);
    }

    #[test]
    fn apt_root_unsupported() {
        let target = chroot();
        let fake = FakeRunner::new();
        let apt = Apt::new(&fake, &target);
        assert_eq!(
            apt.installed().unwrap_err().to_string(),
            "apt installs need the live system (target root: /mnt)"
        );
        assert!(apt.install(&names(&["x"])).is_err());
        assert_eq!(fake.command_lines(), Vec::<String>::new());
    }

    const RPM_QUERY: &str = r"rpm -qa --qf '%{NAME}\n'";

    #[test]
    fn root_commands_use_the_configured_sudo() {
        let target = Target {
            sudo: "doas".into(),
            ..live()
        };
        let fake = FakeRunner::new().with(RPM_QUERY, Reply::ok(""));
        package_backend(Source::Dnf, &fake, &target, &Profile::default())
            .install(&names(&["kitty"]))
            .unwrap();
        assert_eq!(fake.command_lines(), ["doas dnf install kitty"]);
    }

    #[test]
    fn dnf_live_commands() {
        let target = live();
        let fake = FakeRunner::new().with(RPM_QUERY, Reply::ok("bash\n\nkernel\nkernel\n"));
        let profile = Profile::default();
        let dnf = package_backend(Source::Dnf, &fake, &target, &profile);
        assert_eq!(dnf.installed().unwrap(), set(&["bash", "kernel"]));
        dnf.install(&names(&["kitty", "htop"])).unwrap();
        assert_eq!(
            fake.command_lines(),
            [RPM_QUERY, "sudo dnf install kitty htop"]
        );
        let calls = fake.invocations();
        assert!(!calls[0].interactive);
        assert!(calls[1].interactive);
    }

    #[test]
    fn dnf_root_commands() {
        let target = chroot();
        let fake = FakeRunner::new();
        let dnf = Dnf::new(&fake, &target);
        dnf.installed().unwrap();
        dnf.install(&names(&["kitty"])).unwrap();
        assert_eq!(
            fake.command_lines(),
            [
                r"rpm --root /mnt -qa --qf '%{NAME}\n'",
                "dnf --installroot=/mnt install kitty"
            ]
        );
    }

    #[test]
    fn zypper_live_commands() {
        let target = live();
        let fake = FakeRunner::new().with(RPM_QUERY, Reply::ok("bash\nzypper\n"));
        let profile = Profile::default();
        let zypper = package_backend(Source::Zypper, &fake, &target, &profile);
        assert_eq!(zypper.installed().unwrap(), set(&["bash", "zypper"]));
        zypper.install(&names(&["kitty", "htop"])).unwrap();
        assert_eq!(
            fake.command_lines(),
            [RPM_QUERY, "sudo zypper install kitty htop"]
        );
        assert!(fake.invocations()[1].interactive);
    }

    #[test]
    fn zypper_root_commands() {
        let target = chroot();
        let fake = FakeRunner::new();
        let zypper = Zypper::new(&fake, &target);
        zypper.installed().unwrap();
        zypper.install(&names(&["kitty"])).unwrap();
        assert_eq!(
            fake.command_lines(),
            [
                r"rpm --root /mnt -qa --qf '%{NAME}\n'",
                "zypper --root /mnt install kitty"
            ]
        );
    }

    #[test]
    fn pacman_empty_database_is_nothing_installed() {
        let target = live();
        let fake = FakeRunner::new().with(
            "pacman -Qq",
            Reply::exit(1, "", "warning: database file for 'core' does not exist\n"),
        );
        let pacman = Pacman::new(&fake, &target);
        assert!(pacman.installed().unwrap().is_empty());
    }

    #[test]
    fn failures_carry_command_and_stderr() {
        let target = live();
        let fake = FakeRunner::new()
            .with(
                "pacman -Qq",
                Reply::exit(1, "", "error: could not lock database\n"),
            )
            .with("sudo pacman -S --needed nope", Reply::exit(1, "", ""));
        let pacman = Pacman::new(&fake, &target);
        assert_eq!(
            pacman.installed().unwrap_err().to_string(),
            "`pacman -Qq` failed (exit code 1):\nerror: could not lock database"
        );
        assert_eq!(
            pacman.install(&names(&["nope"])).unwrap_err().to_string(),
            "`sudo pacman -S --needed nope` failed (exit code 1)"
        );
    }
}
