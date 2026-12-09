//! Building the plan: everything `apply` would do, as plain data (no I/O beyond the
//! queries needed to compute it, no rendering). See docs/src/commands.md.
//!
//! The plan is computed per phase (`packages → files → system → units → session`) and,
//! within a phase, per module in resolved order. Rendering lives in the CLI; execution in
//! [`crate::apply`].

use std::collections::BTreeSet;
use std::ffi::OsString;

use anyhow::{Context as _, Result};

use crate::backend::{
    CommandRunner, StepContext, desired_packages, naming, package_backend, unit_backend,
};
use crate::files::{
    ConflictReason, ExpandWarning, FileContent, FileEntry, FileHash, Inspection, Leftovers,
    Privileged, State, Status, expand_enabled, find_leftovers, inspect,
};
use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::model::{
    Config, Module, ModuleName, Source, Step, StepPhase, Target, UnitScope, UnitSpec,
};

/// Everything [`build`] needs.
#[derive(Clone)]
pub struct PlanInput<'a> {
    /// The loaded config.
    pub config: &'a Config,
    /// Enabled modules in resolved order (from [`crate::graph::resolve`]).
    pub order: &'a [ModuleName],
    /// Where domus operates.
    pub target: &'a Target,
    /// Base hashes from the last sync.
    pub state: &'a State,
    /// Runs the package and unit queries.
    pub runner: &'a dyn CommandRunner,
    /// Escalation for reading system files on the live system.
    pub privileged: &'a dyn Privileged,
    /// `WAYLAND_DISPLAY` of the environment domus runs in (decides `session` steps).
    pub wayland_display: Option<OsString>,
    /// `--force`: conflicting files are planned as repo-over-live writes.
    pub force: bool,
}

/// What `apply` would do. Built by [`build`], executed by [`crate::apply::execute`].
#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// Prepare phase steps (before package installs), module order.
    pub prepare: Vec<StepPlan>,
    /// Packages phase: one entry per source with missing (or skipped) packages.
    pub packages: Vec<PackagePlan>,
    /// Packages phase: build the AUR helper, after the pacman installs and before the AUR
    /// ones (see [`Plan::package_steps`]). Set only when AUR packages are to be installed and the helper is not on
    /// `PATH` (or, under a non-`/` root, skipped whenever AUR packages are missing).
    pub aur_bootstrap: Option<AurBootstrap>,
    /// Files phase: every tracked file, module order then path order.
    pub files: Vec<FilePlan>,
    /// Things skipped while expanding tracked paths.
    pub file_warnings: Vec<ExpandWarning>,
    /// Files synced once that no enabled module tracks anymore: listed while the live
    /// file exists, forgotten by `apply` once it is gone.
    pub leftovers: Leftovers,
    /// System phase steps, module order.
    pub system: Vec<StepPlan>,
    /// Units phase, first: managers to reload because unit files are written (system,
    /// then user), with the units to restart.
    pub reloads: Vec<ReloadPlan>,
    /// Units phase, after the reloads: units to enable, module order.
    pub units: Vec<UnitPlan>,
    /// Session phase steps, module order.
    pub session: Vec<StepPlan>,
    /// Modules with `disabled = true`, by name: not applied, listed so they are not
    /// forgotten.
    pub disabled: Vec<ModuleName>,
    /// Enabled modules whose `platforms` leave this platform out, by name: not applied,
    /// listed like the disabled ones.
    pub other_platforms: Vec<ModuleName>,
    /// Enabled modules of this platform whose `machines` leave this machine out, by name.
    pub other_machines: Vec<ModuleName>,
    /// This machine's name, shown next to [`Plan::other_machines`].
    pub machine: Option<String>,
}

/// Missing packages from one source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackagePlan {
    /// The package source.
    pub source: Source,
    /// Missing packages, sorted. When `skip` is set and the source could not be queried,
    /// every wanted package.
    pub names: Vec<String>,
    /// Why these packages will not be installed for this target, if they won't.
    pub skip: Option<String>,
    /// The program of `source`, for example `flatpak`, when it is not in `PATH`. `names` is
    /// then every wanted package, and an earlier phase of `apply` must install the program.
    pub missing_program: Option<&'static str>,
}

/// Building the AUR helper from the AUR (see [`crate::backend::bootstrap_aur_helper`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AurBootstrap {
    /// The helper (`aur_helper` in domus.toml), also the AUR package built.
    pub helper: String,
    /// Why it will not be built for this target, if it won't.
    pub skip: Option<String>,
}

/// One item of the packages phase, see [`Plan::package_steps`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageStep<'p> {
    Install(&'p PackagePlan),
    AurBootstrap(&'p AurBootstrap),
}

impl PackageStep<'_> {
    /// Position in the packages phase: the platform's own manager, then the AUR helper
    /// build, then AUR, then flatpak.
    fn rank(self) -> u8 {
        match self {
            Self::Install(p) => match p.source {
                Source::Pacman
                | Source::Apt
                | Source::Dnf
                | Source::Zypper
                | Source::Brew
                | Source::Cask => 0,
                Source::Aur => 2,
                Source::Flatpak => 3,
            },
            Self::AurBootstrap(_) => 1,
        }
    }
}

impl Plan {
    /// The packages phase in execution order (skipped items included): the platform's own
    /// manager, the AUR helper build, AUR, flatpak. `apply` runs it, `plan` shows it.
    pub fn package_steps(&self) -> Vec<PackageStep<'_>> {
        let mut steps: Vec<PackageStep<'_>> = self
            .packages
            .iter()
            .map(PackageStep::Install)
            .chain(self.aur_bootstrap.iter().map(PackageStep::AurBootstrap))
            .collect();
        // Stable: brew stays before cask.
        steps.sort_by_key(|s| s.rank());
        steps
    }
}

/// One tracked file.
#[derive(Debug, Clone)]
pub struct FilePlan {
    /// The file.
    pub entry: FileEntry,
    /// Both sides as read while planning, plus the base and the classification.
    pub inspection: Inspection,
    /// What `apply` does with it.
    pub action: FileAction,
}

/// What `apply` does with a tracked file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileAction {
    /// Nothing to write; `record` is the base to store when it is missing or stale.
    InSync {
        /// The base hash to record, if any.
        record: Option<FileHash>,
    },
    /// Write exactly `content` to the live path (repo-changed, or a conflict with
    /// `--force`).
    Write {
        /// The repo content read while planning.
        content: FileContent,
        /// Whether this overwrites a conflict because of `--force`.
        forced: bool,
    },
    /// Only the live file changed: nothing is written, the user should `domus fetch`.
    LiveChanged,
    /// Both sides diverged: `apply` refuses (without `--force`).
    Conflict {
        /// Which conflict it is.
        reason: ConflictReason,
    },
}

/// A step hook at the `system` or `session` phase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepPlan {
    /// The module owning the step.
    pub module: ModuleName,
    /// `System` or `Session`.
    pub phase: StepPhase,
    /// The hook.
    pub step: Step,
    /// Why it will not run, if it won't.
    pub skip: Option<String>,
}

/// A unit to enable (or not).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitPlan {
    /// The module declaring the unit.
    pub module: ModuleName,
    /// The unit.
    pub unit: UnitSpec,
    /// What `apply` does with it.
    pub action: UnitAction,
}

/// A reload of one service manager (`daemon-reload` for systemd, nothing for launchd)
/// because the files phase writes unit files of its scope, followed by restarts of the
/// affected units that are active (launchd: loaded).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReloadPlan {
    /// Which manager.
    pub scope: UnitScope,
    /// The unit files written, relative to the scope's unit directory, in plan order.
    pub files: Vec<PathBuf>,
    /// Units to restart if active, deduplicated, in plan order. A template
    /// (`backup@.timer`) stands for its active instances.
    pub restarts: Vec<String>,
    /// Units whose files change but whose type is not restarted (`.socket`, `.target`, …).
    pub not_restarted: Vec<String>,
    /// Why nothing will be reloaded for this target, if it won't (non-`/` root).
    pub skip: Option<String>,
}

/// What `apply` does with a unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnitAction {
    /// Already enabled: nothing to do.
    Enabled,
    /// Not enabled: `apply` enables it.
    Enable,
    /// Cannot be handled for this target.
    Skip {
        /// Why.
        reason: String,
    },
}

/// Counters over a plan, for summaries and exit codes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Summary {
    /// Packages to install.
    pub packages: usize,
    /// Whether the AUR helper is built.
    pub aur_helper: bool,
    /// Files to write (including forced conflicts).
    pub writes: usize,
    /// Units to enable.
    pub units: usize,
    /// Steps that will run.
    pub steps: usize,
    /// Unforced conflicts (blocking).
    pub conflicts: usize,
    /// Live-changed files (apply leaves them alone).
    pub live_changed: usize,
    /// Leftover files still on the system (apply leaves them alone).
    pub leftovers: usize,
    /// Files already in sync.
    pub in_sync: usize,
    /// Skipped packages, units and steps.
    pub skipped: usize,
}

impl Summary {
    /// Whether the plan changes the system or needs attention: packages to install, the
    /// AUR helper to build, files to write, units to enable, or blocking conflicts. Steps
    /// (which run on every apply) and live-changed files (which `apply` leaves alone) do not
    /// count.
    pub fn has_changes(&self) -> bool {
        self.aur_helper || self.packages + self.writes + self.units + self.conflicts > 0
    }

    /// Whether `apply` would execute anything (including steps).
    pub fn has_work(&self) -> bool {
        self.aur_helper || self.packages + self.writes + self.units + self.steps > 0
    }
}

impl Plan {
    /// Counts what the plan contains.
    pub fn summary(&self) -> Summary {
        let mut s = Summary::default();
        for p in &self.packages {
            if p.skip.is_some() {
                s.skipped += p.names.len();
            } else {
                s.packages += p.names.len();
            }
        }
        match &self.aur_bootstrap {
            Some(AurBootstrap { skip: None, .. }) => s.aur_helper = true,
            Some(AurBootstrap { skip: Some(_), .. }) => s.skipped += 1,
            None => {}
        }
        for f in &self.files {
            match f.action {
                FileAction::InSync { .. } => s.in_sync += 1,
                FileAction::Write { .. } => s.writes += 1,
                FileAction::LiveChanged => s.live_changed += 1,
                FileAction::Conflict { .. } => s.conflicts += 1,
            }
        }
        for step in self.prepare.iter().chain(&self.system).chain(&self.session) {
            if step.skip.is_some() {
                s.skipped += 1;
            } else {
                s.steps += 1;
            }
        }
        s.leftovers = self.leftovers.present.len();
        s.skipped += self.reloads.iter().filter(|r| r.skip.is_some()).count();
        for u in &self.units {
            match u.action {
                UnitAction::Enabled => {}
                UnitAction::Enable => s.units += 1,
                UnitAction::Skip { .. } => s.skipped += 1,
            }
        }
        s
    }

    /// Files whose conflict blocks `apply` (none when planned with `--force`).
    pub fn conflicts(&self) -> impl Iterator<Item = &FilePlan> {
        self.files
            .iter()
            .filter(|f| matches!(f.action, FileAction::Conflict { .. }))
    }
}

/// Why a step of `phase` will not run for `target`, if it won't.
///
/// `session` steps need both the live system (never under `--root`, whatever
/// `WAYLAND_DISPLAY` says) and a graphical session.
pub fn step_skip_reason(
    phase: StepPhase,
    target: &Target,
    ctx: &StepContext<'_>,
) -> Option<String> {
    if phase == StepPhase::Session && !target.is_live_system() {
        return Some(format!(
            "target is not the live system (--root {})",
            target.root.display()
        ));
    }
    ctx.skip_reason(phase)
}

/// Why packages from `source` cannot be installed for `target`, if they can't.
fn package_skip_reason(source: Source, target: &Target) -> Option<String> {
    if target.is_live_system() {
        return None;
    }
    let what = match source {
        // Brew and cask have no backend yet: their `--root` behaviour comes with it.
        Source::Pacman | Source::Dnf | Source::Zypper | Source::Brew | Source::Cask => {
            return None;
        }
        Source::Apt => "apt installs need the live system",
        Source::Aur => "AUR installs need the live system",
        Source::Flatpak => "flatpak is not supported",
    };
    Some(format!("{what} (--root {})", target.root.display()))
}

/// Whether the installed packages of `source` can be listed for a non-`/` root (pacman and
/// rpm take `--root`; dpkg and flatpak are not driven inside another root).
fn queryable_under_root(source: Source) -> bool {
    !matches!(source, Source::Apt | Source::Flatpak)
}

/// Builds the plan. Queries installed packages and unit states through `input.runner`
/// and reads both sides of every tracked file.
pub fn build(input: &PlanInput<'_>) -> Result<Plan> {
    let modules = enabled_modules(input.config, input.order)?;
    let (files, file_warnings) = plan_files(&modules, input)?;
    let leftovers = find_leftovers(&modules, input.target, input.state, input.privileged)
        .context("cannot look for leftover files")?;
    let step_ctx = StepContext {
        runner: input.runner,
        target: input.target,
        config_dir: &input.config.dir,
        platform: input.config.platform,
        wayland_display: input.wayland_display.clone(),
    };
    let packages = plan_packages(&modules, input)?;
    let aur_bootstrap = plan_aur_bootstrap(&packages, input)?;
    let reloads = plan_reloads(&modules, &files, input);
    let [prepare, system, session] = [StepPhase::Prepare, StepPhase::System, StepPhase::Session]
        .map(|phase| plan_steps(&modules, phase, &files, input.target, &step_ctx));
    Ok(Plan {
        prepare,
        packages,
        aur_bootstrap,
        files,
        file_warnings,
        leftovers,
        system,
        reloads,
        units: plan_units(&modules, input)?,
        session,
        disabled: input.config.disabled().cloned().collect(),
        other_platforms: input.config.other_platforms().cloned().collect(),
        other_machines: input.config.other_machines().cloned().collect(),
        machine: input.config.machine.clone(),
    })
}

/// The modules named in `order`, looked up in `config`.
pub fn enabled_modules<'c>(config: &'c Config, order: &[ModuleName]) -> Result<Vec<&'c Module>> {
    order
        .iter()
        .map(|name| {
            config
                .modules
                .get(name)
                .with_context(|| format!("module `{name}` is not in the config"))
        })
        .collect()
}

fn plan_packages(modules: &[&Module], input: &PlanInput<'_>) -> Result<Vec<PackagePlan>> {
    let desired = desired_packages(modules)?;
    let mut out = Vec::new();
    for (source, wanted) in desired {
        if wanted.is_empty() {
            continue;
        }
        let skip = package_skip_reason(source, input.target);
        let backend = package_backend(source, input.runner, input.target, None);
        let missing_program = backend
            .program()
            .filter(|program| skip.is_none() && !input.runner.has_program(program));
        let names =
            if missing_program.is_some() || (skip.is_some() && !queryable_under_root(source)) {
                // Nothing to query: every wanted package is missing.
                wanted.into_iter().collect()
            } else {
                backend
                    .missing(&wanted)
                    .with_context(|| format!("cannot list installed {source} packages"))?
            };
        if !names.is_empty() {
            out.push(PackagePlan {
                source,
                names,
                skip,
                missing_program,
            });
        }
    }
    Ok(out)
}

/// Whether the AUR helper must be built first: only when AUR packages are to be installed
/// (a helper nobody will use this run is not built) and it is not on `PATH`. Under a non-`/`
/// root `PATH` says nothing about the target, so it is not checked: the build is shown as
/// skipped, like the AUR packages.
fn plan_aur_bootstrap(
    packages: &[PackagePlan],
    input: &PlanInput<'_>,
) -> Result<Option<AurBootstrap>> {
    let Some(aur) = packages.iter().find(|p| p.source == Source::Aur) else {
        return Ok(None);
    };
    let helper = input
        .config
        .profile
        .aur_helper
        .clone()
        .ok_or(crate::backend::BackendError::NoAurHelper)?;
    if aur.skip.is_some() {
        return Ok(Some(AurBootstrap {
            helper,
            skip: aur.skip.clone(),
        }));
    }
    Ok((!input.runner.has_program(&helper)).then_some(AurBootstrap { helper, skip: None }))
}

/// Every tracked file of the enabled modules, inspected.
#[derive(Debug, Clone)]
pub struct Inspected {
    /// Each file with both sides read and classified, module order then path order.
    pub files: Vec<(FileEntry, Inspection)>,
    /// Things skipped while expanding tracked paths.
    pub warnings: Vec<ExpandWarning>,
}

/// Expands every enabled module's tracked paths and inspects each file.
pub fn inspect_all(
    modules: &[&Module],
    target: &Target,
    state: &State,
    privileged: &dyn Privileged,
) -> Result<Inspected> {
    let expansion = expand_enabled(modules.iter().copied(), target, privileged)
        .context("cannot expand tracked files")?;
    let mut files = Vec::with_capacity(expansion.entries.len());
    for entry in expansion.entries {
        let inspection = inspect(&entry, target, state, privileged)
            .with_context(|| format!("cannot inspect {}", entry.tracked))?;
        files.push((entry, inspection));
    }
    Ok(Inspected {
        files,
        warnings: expansion.warnings,
    })
}

fn plan_files(
    modules: &[&Module],
    input: &PlanInput<'_>,
) -> Result<(Vec<FilePlan>, Vec<ExpandWarning>)> {
    let Inspected { files, warnings } =
        inspect_all(modules, input.target, input.state, input.privileged)?;
    let files = files
        .into_iter()
        .map(|(entry, inspection)| FilePlan {
            action: file_action(&inspection, input.force),
            entry,
            inspection,
        })
        .collect();
    Ok((files, warnings))
}

fn file_action(inspection: &Inspection, force: bool) -> FileAction {
    let write = |forced| match &inspection.repo {
        Some(content) => FileAction::Write {
            content: content.clone(),
            forced,
        },
        // Unreachable by the classification table (repo-changed and conflicts always
        // have a repo side); treat as nothing to do rather than panic.
        None => FileAction::InSync { record: None },
    };
    match inspection.status {
        Status::InSync => FileAction::InSync {
            record: inspection.base_to_record(),
        },
        Status::RepoChanged => write(false),
        Status::LiveChanged => FileAction::LiveChanged,
        Status::Conflict { .. } if force => write(true),
        Status::Conflict { reason } => FileAction::Conflict { reason },
    }
}

fn plan_steps(
    modules: &[&Module],
    phase: StepPhase,
    files: &[FilePlan],
    target: &Target,
    ctx: &StepContext<'_>,
) -> Vec<StepPlan> {
    let skip = step_skip_reason(phase, target, ctx);
    modules
        .iter()
        .filter_map(|m| {
            m.steps.get(&phase).map(|step| StepPlan {
                module: m.name.clone(),
                phase,
                step: step.clone(),
                skip: skip
                    .clone()
                    .or_else(|| on_change_skip_reason(m, step, files)),
            })
        })
        .collect()
}

/// Why an `on_change` step of `module` will not run: the plan writes no tracked file of
/// the module.
fn on_change_skip_reason(module: &Module, step: &Step, files: &[FilePlan]) -> Option<String> {
    let writes = files
        .iter()
        .any(|f| f.entry.module == module.name && matches!(f.action, FileAction::Write { .. }));
    (step.on_change && !writes).then(|| "no tracked file of the module changes".to_owned())
}

/// One [`ReloadPlan`] per scope with unit files to write.
fn plan_reloads(modules: &[&Module], files: &[FilePlan], input: &PlanInput<'_>) -> Vec<ReloadPlan> {
    let mut by_scope: BTreeMap<UnitScope, ReloadPlan> = BTreeMap::new();
    for f in files {
        if !matches!(f.action, FileAction::Write { .. }) {
            continue;
        }
        let Some(unit_file) = modules
            .iter()
            .find(|m| m.name == f.entry.module)
            .and_then(|m| m.unit_file(&f.entry.tracked))
        else {
            continue;
        };
        let reload = by_scope
            .entry(unit_file.scope)
            .or_insert_with(|| ReloadPlan {
                scope: unit_file.scope,
                files: Vec::new(),
                restarts: Vec::new(),
                not_restarted: Vec::new(),
                skip: unit_backend(unit_file.scope, input.runner, input.target)
                    .reload_skip_reason(unit_file.scope),
            });
        reload.files.push(unit_file.rel.clone());
        let Some(unit) = unit_file.unit() else {
            continue;
        };
        let list = if naming(unit_file.scope).is_restarted(&unit) {
            &mut reload.restarts
        } else {
            &mut reload.not_restarted
        };
        if !list.contains(&unit) {
            list.push(unit);
        }
    }
    // Without a reload step (launchd) and nothing to restart there is nothing to do.
    by_scope
        .into_values()
        .filter(|r| naming(r.scope).reload_name().is_some() || !r.restarts.is_empty())
        .collect()
}

fn plan_units(modules: &[&Module], input: &PlanInput<'_>) -> Result<Vec<UnitPlan>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for module in modules {
        for unit in &module.units {
            if !seen.insert(unit.clone()) {
                continue;
            }
            let backend = unit_backend(unit.scope, input.runner, input.target);
            let action = if let Some(reason) = backend.skip_reason(unit) {
                UnitAction::Skip { reason }
            } else if backend
                .is_enabled(unit)
                .with_context(|| format!("cannot check unit `{}`", unit.name))?
            {
                UnitAction::Enabled
            } else {
                UnitAction::Enable
            };
            out.push(UnitPlan {
                module: module.name.clone(),
                unit: unit.clone(),
                action,
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod testutil {
    //! Fixtures shared by the plan and apply tests.

    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};

    use crate::backend::{FakeRunner, Reply};
    use crate::files::{EntryKind, FileContent, FilesError, Privileged, Result};
    use crate::model::{
        Config, Module, ModuleName, Profile, Step, StepCommand, StepPhase, Target, TrackedPath,
        UnitFile, UnitScope, UnitSpec,
    };

    /// A [`Privileged`] that must never be called (non-`/` roots never escalate).
    #[derive(Debug, Default)]
    pub(crate) struct NoPrivileged {
        pub(crate) calls: RefCell<usize>,
    }

    impl NoPrivileged {
        fn fail(&self, path: &Path) -> FilesError {
            *self.calls.borrow_mut() += 1;
            FilesError::Command {
                command: format!("privileged access to {}", path.display()),
                message: "not allowed in tests".into(),
            }
        }
    }

    impl Privileged for NoPrivileged {
        fn kind(&self, path: &Path) -> Result<Option<EntryKind>> {
            Err(self.fail(path))
        }
        fn list(&self, dir: &Path) -> Result<Vec<(PathBuf, EntryKind)>> {
            Err(self.fail(dir))
        }
        fn read(&self, path: &Path) -> Result<FileContent> {
            Err(self.fail(path))
        }
        fn install(&self, _src: &Path, dest: &Path, _mode: u32) -> Result<()> {
            Err(self.fail(dest))
        }
        fn make_dir(&self, dir: &Path, _mode: u32) -> Result<()> {
            Err(self.fail(dir))
        }
        fn rename(&self, _from: &Path, to: &Path) -> Result<()> {
            Err(self.fail(to))
        }
        fn remove(&self, path: &Path) -> Result<()> {
            Err(self.fail(path))
        }
    }

    /// A temp dir holding a config (`cfg/`) and a target root (`root/`, home `/home/test`).
    pub(crate) struct World {
        pub(crate) tmp: tempfile::TempDir,
        pub(crate) config: Config,
    }

    impl World {
        pub(crate) fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            fs::create_dir_all(tmp.path().join("cfg")).unwrap();
            fs::create_dir_all(tmp.path().join("root/home/test")).unwrap();
            let config = Config {
                dir: tmp.path().join("cfg"),
                profile: Profile::default(),
                platform: crate::model::Platform::Arch,
                machine: None,
                modules: BTreeMap::new(),
            };
            Self { tmp, config }
        }

        pub(crate) fn root(&self) -> PathBuf {
            self.tmp.path().join("root")
        }

        pub(crate) fn target(&self) -> Target {
            Target {
                root: self.root(),
                home: "/home/test".into(),
                sudo: "sudo".into(),
            }
        }

        /// Adds an empty module and returns it for customisation.
        pub(crate) fn module(&mut self, name: &str) -> &mut Module {
            let dir = self.config.dir.join("modules").join(name);
            fs::create_dir_all(&dir).unwrap();
            let name = ModuleName(name.into());
            self.config.modules.entry(name.clone()).or_insert(Module {
                name,
                dir,
                description: "test".into(),
                requires: Vec::new(),
                after: Vec::new(),
                packages: Vec::new(),
                track: Vec::new(),
                generated: Vec::new(),
                units: Vec::new(),
                unit_files: Vec::new(),
                disabled: false,
                platforms: None,
                machines: None,
                declared: crate::model::Declared::default(),
                steps: BTreeMap::new(),
            })
        }

        pub(crate) fn order(&self) -> Vec<ModuleName> {
            crate::graph::resolve(&self.config).unwrap()
        }

        /// Writes the repo copy of `~/<rel>` in module `m`.
        pub(crate) fn repo(&self, m: &str, rel: &str, data: &str, mode: u32) -> PathBuf {
            let path = self.config.modules[&ModuleName(m.into())]
                .dir
                .join("files/home")
                .join(rel);
            put(&path, data, mode);
            path
        }

        /// Writes the live file `~/<rel>`.
        pub(crate) fn live(&self, rel: &str, data: &str, mode: u32) -> PathBuf {
            let path = self.live_path(rel);
            put(&path, data, mode);
            path
        }

        pub(crate) fn live_path(&self, rel: &str) -> PathBuf {
            self.root().join("home/test").join(rel)
        }
    }

    /// Adds `units/<scope>/<rel>` with `data` to module `m`.
    pub(crate) fn unit_file(w: &mut World, m: &str, scope: UnitScope, rel: &str, data: &str) {
        let module = w.module(m);
        let unit = UnitFile {
            scope,
            rel: rel.into(),
        };
        put(&unit.repo(&module.dir), data, 0o644);
        module.unit_files.push(unit);
        module.unit_files.sort();
    }

    /// launchd jobs of module `jobs`: agents `com.me.a` (loaded) and `com.me.b` (not
    /// loaded, to enable), daemon `com.me.d` (loaded), and a stray `notes.txt` among the
    /// agents. The runner answers uid 501.
    pub(crate) fn launchd_world() -> (World, FakeRunner) {
        let mut w = World::new();
        w.config.platform = crate::model::Platform::Macos;
        for (scope, rel) in [
            (UnitScope::Agent, "com.me.a.plist"),
            (UnitScope::Agent, "com.me.b.plist"),
            (UnitScope::Agent, "notes.txt"),
            (UnitScope::Daemon, "com.me.d.plist"),
        ] {
            unit_file(&mut w, "jobs", scope, rel, "<plist/>\n");
        }
        w.module("jobs").units.push(UnitSpec {
            name: "com.me.b".into(),
            scope: UnitScope::Agent,
        });
        let runner = FakeRunner::new().with("id -u", Reply::ok("501\n")).with(
            "launchctl print gui/501/com.me.b",
            Reply::exit(113, "", "Could not find service\n"),
        );
        (w, runner)
    }

    pub(crate) fn track_home(m: &mut Module, rel: &str) {
        m.track.push(TrackedPath::Home(rel.into()));
    }

    pub(crate) fn step(m: &mut Module, phase: StepPhase, cmd: &str) {
        m.steps.insert(
            phase,
            Step {
                command: StepCommand::Inline(cmd.into()),
                on_change: false,
            },
        );
    }

    pub(crate) fn put(path: &Path, data: &str, mode: u32) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::{NoPrivileged, World, launchd_world, step, track_home, unit_file};
    use super::*;
    use crate::backend::{FakeRunner, Reply};
    use crate::model::{PackageSpec, TrackedPath};

    fn plan_with(w: &World, runner: &FakeRunner, wayland: Option<&str>, force: bool) -> Plan {
        let order = w.order();
        let target = w.target();
        let state = State::load(&target).unwrap();
        let privileged = NoPrivileged::default();
        build(&PlanInput {
            config: &w.config,
            order: &order,
            target: &target,
            state: &state,
            runner,
            privileged: &privileged,
            wayland_display: wayland.map(Into::into),
            force,
        })
        .unwrap()
    }

    fn plan(w: &World) -> Plan {
        plan_with(w, &FakeRunner::new(), None, false)
    }

    fn live_target(w: &World) -> Target {
        Target {
            root: "/".into(),
            home: w.target().home,
            sudo: "sudo".into(),
        }
    }

    #[test]
    fn empty_config_has_nothing_to_do() {
        let w = World::new();
        let p = plan(&w);
        assert_eq!(p.summary(), Summary::default());
        assert!(!p.summary().has_changes());
    }

    #[test]
    fn disabled_modules_are_listed_not_planned() {
        let mut w = World::new();
        for name in ["niri", "alacritty"] {
            let m = w.module(name);
            m.disabled = true;
            step(m, StepPhase::System, "true");
        }
        step(w.module("kitty"), StepPhase::System, "true");
        let p = plan(&w);
        let names: Vec<&str> = p.disabled.iter().map(|n| n.0.as_str()).collect();
        assert_eq!(names, ["alacritty", "niri"]);
        let planned: Vec<&str> = p.system.iter().map(|s| s.module.0.as_str()).collect();
        assert_eq!(planned, ["kitty"]);
        // Listing them is not a change.
        assert!(!p.summary().has_changes());
    }

    #[test]
    fn packages_missing_and_installed() {
        let mut w = World::new();
        let m = w.module("m");
        for name in ["a", "b", "c"] {
            m.packages.push(PackageSpec {
                name: name.into(),
                source: Source::Pacman,
            });
        }
        m.packages.push(PackageSpec {
            name: "x".into(),
            source: Source::Aur,
        });
        let root = w.root().display().to_string();
        let runner = FakeRunner::new().with(
            format!("pacman --root {root} -Qq"),
            Reply::ok("a\nc\nx\nother\n"),
        );
        let p = plan_with(&w, &runner, None, false);
        assert_eq!(
            p.packages,
            vec![PackagePlan {
                source: Source::Pacman,
                names: vec!["b".into()],
                skip: None,
                missing_program: None,
            }]
        );
        assert_eq!(p.summary().packages, 1);
        assert!(p.summary().has_changes());
        // No flatpak query: nothing wanted from flatpak.
        assert!(
            runner
                .command_lines()
                .iter()
                .all(|l| !l.contains("flatpak"))
        );
    }

    #[test]
    fn package_shared_by_modules_is_planned_once() {
        // Self-contained modules: both list `git` (same source), so it is wanted once.
        let mut w = World::new();
        for m in ["dev", "shell"] {
            w.module(m).packages.push(PackageSpec {
                name: "git".into(),
                source: Source::Pacman,
            });
        }
        let root = w.root().display().to_string();
        let runner = FakeRunner::new().with(format!("pacman --root {root} -Qq"), Reply::ok(""));
        let p = plan_with(&w, &runner, None, false);
        assert_eq!(
            p.packages,
            vec![PackagePlan {
                source: Source::Pacman,
                names: vec!["git".into()],
                skip: None,
                missing_program: None,
            }]
        );
    }

    #[test]
    fn packages_needing_live_system_are_skipped_under_root() {
        let mut w = World::new();
        w.config.profile.aur_helper = Some("paru".into());
        let m = w.module("m");
        m.packages.push(PackageSpec {
            name: "aurpkg".into(),
            source: Source::Aur,
        });
        m.packages.push(PackageSpec {
            name: "org.app".into(),
            source: Source::Flatpak,
        });
        let runner = FakeRunner::new().without_program("paru");
        let p = plan_with(&w, &runner, None, false);
        assert_eq!(p.packages.len(), 2);
        assert!(p.packages.iter().all(|pk| pk.skip.is_some()));
        // The helper build is skipped too, without looking at the host's PATH.
        let reason = format!(
            "AUR installs need the live system (--root {})",
            w.root().display()
        );
        assert_eq!(
            p.aur_bootstrap,
            Some(AurBootstrap {
                helper: "paru".into(),
                skip: Some(reason),
            })
        );
        assert_eq!(runner.lookups(), Vec::<String>::new());
        assert_eq!(p.summary().packages, 0);
        assert!(!p.summary().aur_helper);
        assert_eq!(p.summary().skipped, 3);
        assert!(!p.summary().has_changes());
        // flatpak is never queried under --root.
        assert!(
            runner
                .command_lines()
                .iter()
                .all(|l| !l.contains("flatpak"))
        );
    }

    #[test]
    fn apt_skipped_unqueried_and_rpm_queried_under_root() {
        let root_of = |w: &World| w.root().display().to_string();
        let mut w = World::new();
        w.config.platform = crate::model::Platform::Debian;
        w.module("m").packages.push(PackageSpec {
            name: "kitty".into(),
            source: Source::Apt,
        });
        let runner = FakeRunner::new();
        let p = plan_with(&w, &runner, None, false);
        assert_eq!(
            p.packages,
            vec![PackagePlan {
                source: Source::Apt,
                names: vec!["kitty".into()],
                skip: Some(format!(
                    "apt installs need the live system (--root {})",
                    root_of(&w)
                )),
                missing_program: None,
            }]
        );
        assert_eq!(runner.command_lines(), Vec::<String>::new());
        assert!(!p.summary().has_changes());

        for (platform, source) in [
            (crate::model::Platform::Fedora, Source::Dnf),
            (crate::model::Platform::Opensuse, Source::Zypper),
        ] {
            let mut w = World::new();
            w.config.platform = platform;
            w.module("m").packages.push(PackageSpec {
                name: "kitty".into(),
                source,
            });
            let root = root_of(&w);
            let runner = FakeRunner::new();
            let p = plan_with(&w, &runner, None, false);
            assert_eq!(
                p.packages,
                vec![PackagePlan {
                    source,
                    names: vec!["kitty".into()],
                    skip: None,
                    missing_program: None,
                }]
            );
            assert_eq!(
                runner.command_lines(),
                [format!(r"rpm --root {root} -qa --qf '%{{NAME}}\n'")]
            );
        }
    }

    #[test]
    fn package_steps_platform_manager_bootstrap_aur_flatpak() {
        let install = |source| PackagePlan {
            source,
            names: vec!["x".into()],
            skip: None,
            missing_program: None,
        };
        let bootstrap = AurBootstrap {
            helper: "paru".into(),
            skip: None,
        };
        // Deliberately out of order.
        let p = Plan {
            packages: vec![
                install(Source::Flatpak),
                install(Source::Aur),
                install(Source::Brew),
                install(Source::Cask),
            ],
            aur_bootstrap: Some(bootstrap.clone()),
            ..Plan::default()
        };
        let order: Vec<String> = p
            .package_steps()
            .into_iter()
            .map(|s| match s {
                PackageStep::Install(p) => p.source.to_string(),
                PackageStep::AurBootstrap(_) => "bootstrap".into(),
            })
            .collect();
        assert_eq!(order, ["brew", "cask", "bootstrap", "aur", "flatpak"]);

        for source in [Source::Pacman, Source::Apt, Source::Dnf, Source::Zypper] {
            let p = Plan {
                packages: vec![install(Source::Aur), install(source)],
                aur_bootstrap: Some(bootstrap.clone()),
                ..Plan::default()
            };
            let steps = p.package_steps();
            assert_eq!(steps[0], PackageStep::Install(&p.packages[1]), "{source}");
            assert_eq!(steps[1], PackageStep::AurBootstrap(&bootstrap));
        }
    }

    /// A world with `aur_helper = "paru"` and module `m` listing pacman `base` and AUR
    /// packages `a` and `b`.
    fn aur_world() -> World {
        let mut w = World::new();
        w.config.profile.aur_helper = Some("paru".into());
        let m = w.module("m");
        m.packages.push(PackageSpec {
            name: "base".into(),
            source: Source::Pacman,
        });
        for name in ["a", "b"] {
            m.packages.push(PackageSpec {
                name: name.into(),
                source: Source::Aur,
            });
        }
        w
    }

    /// Plans `w` against the live system (`/`), with `HOME` inside the world.
    fn plan_live(w: &World, runner: &FakeRunner) -> Plan {
        let target = live_target(w);
        build(&PlanInput {
            config: &w.config,
            order: &w.order(),
            target: &target,
            state: &State::default(),
            runner,
            privileged: &NoPrivileged::default(),
            wayland_display: None,
            force: false,
        })
        .unwrap()
    }

    #[test]
    fn flatpak_apps_all_missing_when_flatpak_is_not_installed() {
        let mut w = World::new();
        for name in ["org.b", "org.a"] {
            w.module("m").packages.push(PackageSpec {
                name: name.into(),
                source: Source::Flatpak,
            });
        }
        let runner = FakeRunner::new().without_program("flatpak");
        let p = plan_live(&w, &runner);
        assert_eq!(
            p.packages,
            vec![PackagePlan {
                source: Source::Flatpak,
                names: vec!["org.a".into(), "org.b".into()],
                skip: None,
                missing_program: Some("flatpak"),
            }]
        );
        assert_eq!(runner.command_lines(), Vec::<String>::new());
        assert_eq!(p.summary().packages, 2);

        let runner = FakeRunner::new().with(
            "flatpak list --app --columns=application",
            Reply::ok("org.a\n"),
        );
        let p = plan_live(&w, &runner);
        assert_eq!(p.packages[0].names, ["org.b"]);
        assert_eq!(p.packages[0].missing_program, None);
    }

    #[test]
    fn aur_helper_built_when_missing() {
        let w = aur_world();
        let runner = FakeRunner::new()
            .with("pacman -Qq", Reply::ok("b\n"))
            .without_program("paru");
        let p = plan_live(&w, &runner);
        assert_eq!(
            p.aur_bootstrap,
            Some(AurBootstrap {
                helper: "paru".into(),
                skip: None,
            })
        );
        assert_eq!(runner.lookups(), ["paru"]);
        let s = p.summary();
        assert!(s.aur_helper);
        assert_eq!(s.packages, 2);
        assert!(s.has_changes() && s.has_work());
    }

    #[test]
    fn aur_helper_not_built_when_present() {
        let w = aur_world();
        let runner = FakeRunner::new().with("pacman -Qq", Reply::ok(""));
        let p = plan_live(&w, &runner);
        assert_eq!(p.aur_bootstrap, None);
        assert_eq!(runner.lookups(), ["paru"]);
        assert!(!p.summary().aur_helper);
    }

    #[test]
    fn aur_helper_not_built_when_no_aur_package_is_missing() {
        let w = aur_world();
        let runner = FakeRunner::new()
            .with("pacman -Qq", Reply::ok("a\nb\nbase\n"))
            .without_program("paru");
        let p = plan_live(&w, &runner);
        assert_eq!(p.aur_bootstrap, None);
        // Not even looked up: nothing will be installed with it.
        assert_eq!(runner.lookups(), Vec::<String>::new());
        assert!(!p.summary().has_changes());
    }

    #[test]
    fn missing_aur_packages_without_helper_is_an_error() {
        // config::load rejects this; a hand-built config still fails cleanly.
        let mut w = aur_world();
        w.config.profile.aur_helper = None;
        let runner = FakeRunner::new().with("pacman -Qq", Reply::ok(""));
        let target = live_target(&w);
        let err = build(&PlanInput {
            config: &w.config,
            order: &w.order(),
            target: &target,
            state: &State::default(),
            runner: &runner,
            privileged: &NoPrivileged::default(),
            wayland_display: None,
            force: false,
        })
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "no AUR helper configured: set `aur_helper` in domus.toml"
        );
    }

    #[test]
    fn units_enable_enabled_and_skip() {
        let mut w = World::new();
        let m = w.module("m");
        for (name, scope) in [
            ("on.service", UnitScope::System),
            ("off.service", UnitScope::System),
            ("user.service", UnitScope::User),
        ] {
            m.units.push(UnitSpec {
                name: name.into(),
                scope,
            });
        }
        let root = w.root().display().to_string();
        let runner = FakeRunner::new()
            .with(
                format!("systemctl --root={root} is-enabled on.service"),
                Reply::ok("enabled\n"),
            )
            .with(
                format!("systemctl --root={root} is-enabled off.service"),
                Reply::exit(1, "disabled\n", ""),
            );
        let p = plan_with(&w, &runner, None, false);
        let actions: Vec<_> = p.units.iter().map(|u| u.action.clone()).collect();
        assert_eq!(actions[0], UnitAction::Enabled);
        assert_eq!(actions[1], UnitAction::Enable);
        assert!(matches!(actions[2], UnitAction::Skip { .. }));
        // The skipped user unit is never queried.
        assert_eq!(runner.command_lines().len(), 2);
        assert_eq!(p.summary().units, 1);
    }

    #[test]
    fn steps_follow_module_order_per_phase() {
        let mut w = World::new();
        step(w.module("b"), StepPhase::System, "b-sys");
        step(w.module("b"), StepPhase::Session, "b-ses");
        step(w.module("a"), StepPhase::System, "a-sys");
        let c = w.module("c");
        c.after.push(ModuleName("b".into()));
        step(c, StepPhase::System, "c-sys");
        // a before b by name; c after b.
        let p = plan(&w);
        let names: Vec<_> = p.system.iter().map(|s| s.module.0.as_str()).collect();
        assert_eq!(names, ["a", "b", "c"]);
        assert!(p.system.iter().all(|s| s.skip.is_none()));
        assert_eq!(p.session.len(), 1);
        assert_eq!(p.summary().steps, 3);
        // Steps alone are not "changes".
        assert!(!p.summary().has_changes());
        assert!(p.summary().has_work());
    }

    #[test]
    fn session_steps_skip_rules() {
        let w = World::new();
        let runner = FakeRunner::new();
        let dir = w.config.dir.clone();
        let ctx = |display: Option<&str>, target| StepContext {
            runner: &runner,
            target,
            config_dir: &dir,
            platform: crate::model::Platform::Arch,
            wayland_display: display.map(Into::into),
        };
        let root = w.target();
        let live = live_target(&w);
        // Under --root: skipped even with a Wayland display.
        let reason = step_skip_reason(StepPhase::Session, &root, &ctx(Some("wayland-1"), &root));
        assert!(reason.unwrap().contains("not the live system"));
        // Live system without a session: skipped.
        let reason = step_skip_reason(StepPhase::Session, &live, &ctx(None, &live));
        assert!(reason.unwrap().contains("WAYLAND_DISPLAY"));
        let reason = step_skip_reason(StepPhase::Session, &live, &ctx(Some(""), &live));
        assert!(reason.is_some());
        // Live system with a session: runs.
        assert_eq!(
            step_skip_reason(StepPhase::Session, &live, &ctx(Some("wayland-1"), &live)),
            None
        );
        // System steps always run.
        assert_eq!(
            step_skip_reason(StepPhase::System, &root, &ctx(None, &root)),
            None
        );
    }

    #[test]
    fn session_steps_in_plan_under_root() {
        let mut w = World::new();
        step(w.module("m"), StepPhase::Session, "true");
        let p = plan_with(&w, &FakeRunner::new(), Some("wayland-1"), false);
        assert!(p.session[0].skip.is_some());
        assert_eq!(p.summary().steps, 0);
        assert_eq!(p.summary().skipped, 1);
    }

    fn file_world() -> World {
        let mut w = World::new();
        track_home(w.module("m"), ".config/app");
        w
    }

    fn record(w: &World, rel: &str, data: &str, mode: u32) {
        let target = w.target();
        let mut state = State::load(&target).unwrap();
        state.record(
            &TrackedPath::Home(rel.into()),
            FileContent::new(data.as_bytes().to_vec(), mode).hash(),
        );
        state.save(&target).unwrap();
    }

    #[test]
    fn file_statuses_and_actions() {
        let w = file_world();
        // new: repo only → write.
        w.repo("m", ".config/app/new", "n\n", 0o644);
        // same: in sync, no base → record.
        w.repo("m", ".config/app/same", "s\n", 0o644);
        w.live(".config/app/same", "s\n", 0o644);
        // repo-changed.
        w.repo("m", ".config/app/rc", "new\n", 0o644);
        w.live(".config/app/rc", "old\n", 0o644);
        record(&w, ".config/app/rc", "old\n", 0o644);
        // live-changed.
        w.repo("m", ".config/app/lc", "old\n", 0o644);
        w.live(".config/app/lc", "edited\n", 0o644);
        record(&w, ".config/app/lc", "old\n", 0o644);
        // conflict (first sync).
        w.repo("m", ".config/app/cf", "a\n", 0o644);
        w.live(".config/app/cf", "b\n", 0o644);

        let p = plan(&w);
        let by_name = |n: &str| {
            p.files
                .iter()
                .find(|f| f.entry.tracked == TrackedPath::Home(format!(".config/app/{n}").into()))
                .unwrap()
                .action
                .clone()
        };
        let hash = |s: &str| FileContent::new(s.as_bytes().to_vec(), 0o644).hash();
        assert_eq!(
            by_name("new"),
            FileAction::Write {
                content: FileContent::new(b"n\n".to_vec(), 0o644),
                forced: false
            }
        );
        assert_eq!(
            by_name("same"),
            FileAction::InSync {
                record: Some(hash("s\n"))
            }
        );
        assert!(matches!(
            by_name("rc"),
            FileAction::Write { forced: false, .. }
        ));
        assert_eq!(by_name("lc"), FileAction::LiveChanged);
        assert_eq!(
            by_name("cf"),
            FileAction::Conflict {
                reason: ConflictReason::FirstSync
            }
        );
        let s = p.summary();
        assert_eq!(
            (s.writes, s.in_sync, s.live_changed, s.conflicts),
            (2, 1, 1, 1)
        );
        assert_eq!(p.conflicts().count(), 1);

        // --force turns the conflict into a forced write of the repo side.
        let p = plan_with(&w, &FakeRunner::new(), None, true);
        let cf = p
            .files
            .iter()
            .find(|f| f.entry.tracked == TrackedPath::Home(".config/app/cf".into()))
            .unwrap();
        assert_eq!(
            cf.action,
            FileAction::Write {
                content: FileContent::new(b"a\n".to_vec(), 0o644),
                forced: true
            }
        );
        assert_eq!(p.conflicts().count(), 0);
    }

    #[test]
    fn mode_only_change_is_a_write() {
        let w = file_world();
        w.repo("m", ".config/app/x", "same\n", 0o755);
        w.live(".config/app/x", "same\n", 0o644);
        record(&w, ".config/app/x", "same\n", 0o644);
        let p = plan(&w);
        assert!(matches!(
            &p.files[0].action,
            FileAction::Write { content, .. } if content.mode == 0o755
        ));
    }

    #[test]
    fn in_sync_with_current_base_records_nothing() {
        let w = file_world();
        w.repo("m", ".config/app/x", "x\n", 0o644);
        w.live(".config/app/x", "x\n", 0o644);
        record(&w, ".config/app/x", "x\n", 0o644);
        let p = plan(&w);
        assert_eq!(p.files[0].action, FileAction::InSync { record: None });
    }

    /// Module `backup` shipping user and system unit files; `foo.service` already in sync.
    fn units_world() -> World {
        let mut w = World::new();
        for (scope, rel) in [
            (UnitScope::User, "backup@.service"),
            (UnitScope::User, "backup@.timer"),
            (UnitScope::User, "foo.service"),
            (UnitScope::User, "foo.service.d/override.conf"),
            (UnitScope::User, "bar.socket"),
            (UnitScope::User, "notes.txt"),
            (UnitScope::System, "domus-test-sddm.service.d/override.conf"),
        ] {
            unit_file(&mut w, "backup", scope, rel, "[Unit]\n");
        }
        w.live(".config/systemd/user/foo.service", "[Unit]\n", 0o644);
        w.module("backup").units.push(UnitSpec {
            name: "backup@wow.timer".into(),
            scope: UnitScope::User,
        });
        w
    }

    #[test]
    fn written_unit_files_reload_and_restart_per_scope() {
        let w = units_world();
        let p = plan(&w);
        let root = w.root().display().to_string();
        let skip = Some(format!("target is not the live system (--root {root})"));
        assert_eq!(
            p.reloads,
            [
                ReloadPlan {
                    scope: UnitScope::System,
                    files: vec!["domus-test-sddm.service.d/override.conf".into()],
                    restarts: vec!["domus-test-sddm.service".into()],
                    not_restarted: vec![],
                    skip: skip.clone(),
                },
                ReloadPlan {
                    scope: UnitScope::User,
                    files: vec![
                        "backup@.service".into(),
                        "backup@.timer".into(),
                        "bar.socket".into(),
                        "foo.service.d/override.conf".into(),
                        "notes.txt".into(),
                    ],
                    restarts: vec![
                        "backup@.service".into(),
                        "backup@.timer".into(),
                        "foo.service".into(),
                    ],
                    not_restarted: vec!["bar.socket".into()],
                    skip,
                },
            ]
        );
        // Two skipped reloads plus the user unit that cannot be enabled under --root.
        assert_eq!(p.summary().skipped, 3);
        assert_eq!(p.summary().writes, 6);
    }

    #[test]
    fn no_reload_without_unit_file_writes() {
        let mut w = World::new();
        unit_file(&mut w, "m", UnitScope::User, "a.service", "x");
        w.live(".config/systemd/user/a.service", "x", 0o644);
        track_home(w.module("m"), ".zshrc");
        w.repo("m", ".zshrc", "z", 0o644);
        let p = plan(&w);
        assert_eq!(p.summary().writes, 1);
        assert_eq!(p.reloads, []);
    }

    #[test]
    fn live_plan_reloads_without_skip() {
        let w = units_world();
        let runner = FakeRunner::new().with(
            "systemctl --user is-enabled backup@wow.timer",
            Reply::exit(4, "not-found\n", ""),
        );
        // `foo.service` is in sync under the test root only: written here.
        let p = plan_live(&w, &runner);
        assert_eq!(p.reloads.len(), 2);
        assert!(p.reloads.iter().all(|r| r.skip.is_none()));
        assert_eq!(p.units[0].action, UnitAction::Enable);
        let text = crate::cli::render::plan(
            &p,
            crate::cli::render::RenderOptions {
                color: false,
                diff: false,
                steps: false,
            },
        );
        let units = &text[text.find("units").unwrap()..];
        insta::assert_snapshot!(units, @r"
        units
          ~ daemon-reload (system): domus-test-sddm.service.d/override.conf changed
          ~ try-restart domus-test-sddm.service (system) if active
          ~ daemon-reload (user): backup@.service, backup@.timer, bar.socket, foo.service, foo.service.d/override.conf, notes.txt changed
          ~ try-restart active instances of backup@.service (user)
          ~ try-restart active instances of backup@.timer (user)
          ~ try-restart foo.service (user) if active
          ! bar.socket (user) not restarted (only .service, .timer, .path units are); restart by hand if needed
          + enable backup@wow.timer (user, backup)

        Plan: write 7 files, enable 1 unit.
        ");
    }

    #[test]
    fn launchd_restarts_without_reload_line() {
        let (w, runner) = launchd_world();
        let p = plan_with(&w, &runner, None, false);
        assert_eq!(p.reloads.len(), 2);
        assert_eq!(p.reloads[1].restarts, ["com.me.a", "com.me.b"]);
        assert_eq!(p.units[0].action, UnitAction::Enable);
        let text = crate::cli::render::plan(
            &p,
            crate::cli::render::RenderOptions {
                color: false,
                diff: false,
                steps: false,
            },
        );
        let units = &text[text.find("units").unwrap()..];
        insta::assert_snapshot!(units, @r"
        units
          ~ bootout and bootstrap com.me.d (daemon) if loaded
          ~ bootout and bootstrap com.me.a (agent) if loaded
          ~ bootout and bootstrap com.me.b (agent) if loaded
          + enable com.me.b (agent, jobs)

        Plan: write 4 files, enable 1 unit.
        ");
    }

    #[test]
    fn launchd_files_without_jobs_need_nothing() {
        let mut w = World::new();
        unit_file(&mut w, "m", UnitScope::Agent, "notes.txt", "x");
        let p = plan(&w);
        assert_eq!(p.summary().writes, 1);
        assert_eq!(p.reloads, []);
    }
}
