//! Package backends: pacman, AUR (paru) and flatpak, plus the desired-set computation.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;

use crate::model::{Module, ModuleName, Source, Target};

use super::error::BackendError;
use super::runner::{Cmd, CommandRunner, checked_interactive, checked_output};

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
    /// Which [`Source`] this backend serves.
    fn source(&self) -> Source;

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
}

/// The backend for `source`.
pub fn package_backend<'a>(
    source: Source,
    runner: &'a dyn CommandRunner,
    target: &'a Target,
) -> Box<dyn PackageBackend + 'a> {
    match source {
        Source::Pacman => Box::new(Pacman::new(runner, target)),
        Source::Aur => Box::new(Aur::new(runner, target)),
        Source::Flatpak => Box::new(Flatpak::new(runner, target)),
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
    fn source(&self) -> Source {
        Source::Pacman
    }

    fn installed(&self) -> Result<BTreeSet<String>, BackendError> {
        pacman_installed(self.runner, self.target)
    }

    fn install(&self, names: &[String]) -> Result<(), BackendError> {
        if names.is_empty() {
            return Ok(());
        }
        let cmd = if self.target.is_live_system() {
            Cmd::new("sudo").arg("pacman")
        } else {
            Cmd::new("pacman").args(root_args(self.target))
        };
        let cmd = cmd.args(["-S", "--needed"]).args(names);
        checked_interactive(self.runner, &cmd)
    }
}

/// AUR packages via `paru`. Foreign packages are in the pacman database, so the installed
/// list comes from `pacman -Qq` (`pacman --root <root> -Qq` for another root).
/// Install: `paru -S --needed <names>`; refused for a non-`/` root.
#[derive(Clone, Copy)]
pub struct Aur<'a> {
    runner: &'a dyn CommandRunner,
    target: &'a Target,
}

impl<'a> Aur<'a> {
    /// An AUR backend operating on `target`.
    pub fn new(runner: &'a dyn CommandRunner, target: &'a Target) -> Self {
        Self { runner, target }
    }
}

impl PackageBackend for Aur<'_> {
    fn source(&self) -> Source {
        Source::Aur
    }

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
        let cmd = Cmd::new("paru").args(["-S", "--needed"]).args(names);
        checked_interactive(self.runner, &cmd)
    }
}

/// Flatpak applications from flathub, installed per user.
///
/// `flatpak list --app --columns=application` /
/// `flatpak install --user -y flathub <ids>`. Not supported with a non-`/` root.
#[derive(Clone, Copy)]
pub struct Flatpak<'a> {
    runner: &'a dyn CommandRunner,
    target: &'a Target,
}

impl<'a> Flatpak<'a> {
    /// A flatpak backend operating on `target`.
    pub fn new(runner: &'a dyn CommandRunner, target: &'a Target) -> Self {
        Self { runner, target }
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
    fn source(&self) -> Source {
        Source::Flatpak
    }

    fn installed(&self) -> Result<BTreeSet<String>, BackendError> {
        self.require_live()?;
        let cmd = Cmd::new("flatpak").args(["list", "--app", "--columns=application"]);
        let output = checked_output(self.runner, &cmd)?;
        Ok(parse_flatpak_list(&output.stdout))
    }

    fn install(&self, names: &[String]) -> Result<(), BackendError> {
        if names.is_empty() {
            return Ok(());
        }
        self.require_live()?;
        let cmd = Cmd::new("flatpak")
            .args(["install", "--user", "-y", "flathub"])
            .args(names);
        checked_interactive(self.runner, &cmd)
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
    let output = checked_output(runner, &cmd)?;
    Ok(parse_lines(&output.stdout))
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
    use crate::backend::runner::{FakeRunner, Reply};
    use crate::model::PackageSpec;

    fn live() -> Target {
        Target {
            root: PathBuf::from("/"),
            home: PathBuf::from("/home/u"),
        }
    }

    fn chroot() -> Target {
        Target {
            root: PathBuf::from("/mnt"),
            home: PathBuf::from("/home/u"),
        }
    }

    fn module(name: &str, packages: &[(&str, Source)]) -> Module {
        Module {
            name: ModuleName(name.into()),
            dir: PathBuf::from(format!("/cfg/modules/{name}")),
            description: "test".into(),
            requires: vec![],
            after: vec![],
            packages: packages
                .iter()
                .map(|&(name, source)| PackageSpec {
                    name: name.into(),
                    source,
                })
                .collect(),
            track: vec![],
            generated: vec![],
            units: vec![],
            steps: BTreeMap::new(),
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
        assert_eq!(pacman.source(), Source::Pacman);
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
        let aur = Aur::new(&fake, &target);
        assert_eq!(aur.source(), Source::Aur);
        assert_eq!(aur.installed().unwrap(), set(&["paru-bin"]));
        aur.install(&names(&["visual-studio-code-bin"])).unwrap();
        assert_eq!(
            fake.command_lines(),
            ["pacman -Qq", "paru -S --needed visual-studio-code-bin"]
        );
        assert!(fake.invocations()[1].interactive);
    }

    #[test]
    fn aur_root_queries_but_refuses_install() {
        let target = chroot();
        let fake = FakeRunner::new();
        let aur = Aur::new(&fake, &target);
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
        let flatpak = Flatpak::new(&fake, &target);
        assert_eq!(flatpak.source(), Source::Flatpak);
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
                "flatpak install --user -y flathub com.obsproject.Studio org.gimp.GIMP"
            ]
        );
        assert!(fake.invocations()[1].interactive);
    }

    #[test]
    fn flatpak_root_unsupported() {
        let target = chroot();
        let fake = FakeRunner::new();
        let flatpak = Flatpak::new(&fake, &target);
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
        let pacman = package_backend(Source::Pacman, &fake, &target);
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
        for source in [Source::Pacman, Source::Aur, Source::Flatpak] {
            let backend = package_backend(source, &fake, &target);
            assert_eq!(backend.source(), source);
            backend.install(&[]).unwrap();
        }
        assert_eq!(fake.command_lines(), Vec::<String>::new());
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
