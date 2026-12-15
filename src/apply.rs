//! Executing a [`Plan`]: phase by phase, module by module, stopping on the first error.
//!
//! The state is updated as files are written (and for files found in sync) and saved
//! at the end, also when a later action failed, so a partial apply is never forgotten.

use std::ffi::OsString;
use std::io::Write;

use anyhow::{Context as _, Result, bail};

use crate::backend::{
    CommandRunner, StepContext, StepOutcome, bootstrap_aur_helper, naming, package_backend,
    run_step, unit_backend,
};
use crate::cli::render::{Paint, paint};
use crate::files::{Privileged, Side, State, write_live};
use crate::model::{Config, Target};
use crate::plan::{
    AurBootstrap, FileAction, PackagePlan, PackageStep, Plan, ReloadPlan, StepPlan, UnitAction,
};

/// What [`execute`] needs besides the plan and the state.
#[derive(Clone)]
pub struct ApplyContext<'a> {
    /// The config the plan was built from (step modules are looked up here).
    pub config: &'a Config,
    /// Where domus operates.
    pub target: &'a Target,
    /// Runs installs, the service managers and steps.
    pub runner: &'a dyn CommandRunner,
    /// Escalation for writing system files on the live system.
    pub privileged: &'a dyn Privileged,
    /// `WAYLAND_DISPLAY`, as given to the plan.
    pub wayland_display: Option<OsString>,
    /// Use ANSI colors in the progress lines.
    pub color: bool,
}

/// What [`execute`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Applied {
    /// Packages installed.
    pub packages: usize,
    /// Whether the AUR helper was built.
    pub aur_helper: bool,
    /// Files written.
    pub files: usize,
    /// Units enabled.
    pub units: usize,
    /// Units restarted because their files changed.
    pub restarts: usize,
    /// Steps run.
    pub steps: usize,
}

/// Executes `plan`, writing progress lines to `out`.
///
/// Refuses a plan with blocking conflicts. Records in-sync bases and the hash of every
/// written file in `state`, then saves it for `ctx.target` (if anything changed) whether
/// or not execution succeeded.
pub fn execute(
    plan: &Plan,
    ctx: &ApplyContext<'_>,
    state: &mut State,
    out: &mut dyn Write,
) -> Result<Applied> {
    let conflicts = plan.conflicts().count();
    if conflicts > 0 {
        bail!("{conflicts} conflicting file(s); resolve them or use --force");
    }
    let mut run = Run {
        ctx,
        state,
        out,
        dirty: false,
        applied: Applied::default(),
    };
    let result = run.all(plan);
    let Run {
        state,
        dirty,
        applied,
        ..
    } = run;
    if dirty {
        let saved = state.save(ctx.target).context("cannot save the state");
        match (&result, saved) {
            (_, Ok(())) => {}
            (Ok(()), Err(e)) => return Err(e),
            (Err(_), Err(e)) => tracing::error!("{e:#}"),
        }
    }
    result.map(|()| applied)
}

struct Run<'r, 'a> {
    ctx: &'r ApplyContext<'a>,
    state: &'r mut State,
    out: &'r mut dyn Write,
    dirty: bool,
    applied: Applied,
}

impl Run<'_, '_> {
    /// `==> <what>`: one action starts. Commands print their own output after it.
    fn say(&mut self, line: std::fmt::Arguments<'_>) -> Result<()> {
        let arrow = paint(self.ctx.color, Paint::Cyan, "==>");
        writeln!(self.out, "{arrow} {line}").context("cannot write output")
    }

    /// Something left out, dimmed: the plan already said why.
    fn skipped(&mut self, line: std::fmt::Arguments<'_>) -> Result<()> {
        let line = paint(self.ctx.color, Paint::Dim, &line.to_string());
        writeln!(self.out, "{line}").context("cannot write output")
    }

    fn all(&mut self, plan: &Plan) -> Result<()> {
        // Bases of files already in sync are true regardless of what follows.
        for f in &plan.files {
            if let FileAction::InSync { record: Some(hash) } = &f.action {
                self.state.record(&f.entry.tracked, hash.clone());
                self.dirty = true;
            }
        }
        // Leftovers deleted by hand: nothing left to report.
        for tracked in &plan.leftovers.gone {
            self.state.forget(tracked);
            self.dirty = true;
        }
        self.steps(&plan.prepare)?;
        self.packages(plan)?;
        self.files(plan)?;
        self.steps(&plan.system)?;
        self.units(plan)?;
        self.steps(&plan.session)
    }

    /// The platform's own manager, then the AUR helper bootstrap, then AUR and flatpak
    /// installs. Skipped items (non-`/` root) are left out silently: `plan` showed them.
    fn packages(&mut self, plan: &Plan) -> Result<()> {
        for step in plan.package_steps() {
            match step {
                PackageStep::Install(p) if p.skip.is_none() => self.install(p)?,
                PackageStep::AurBootstrap(b) if b.skip.is_none() => self.aur_bootstrap(b)?,
                PackageStep::Install(_) | PackageStep::AurBootstrap(_) => {}
            }
        }
        Ok(())
    }

    fn install(&mut self, p: &PackagePlan) -> Result<()> {
        self.say(format_args!(
            "installing {} packages: {}",
            p.source,
            p.names.join(" ")
        ))?;
        let profile = &self.ctx.config.profile;
        package_backend(p.source, self.ctx.runner, self.ctx.target, profile)
            .install(&p.names)
            .with_context(|| format!("cannot install {} packages", p.source))?;
        self.applied.packages += p.names.len();
        Ok(())
    }

    fn aur_bootstrap(&mut self, b: &AurBootstrap) -> Result<()> {
        self.say(format_args!("building {} from the AUR", b.helper))?;
        bootstrap_aur_helper(self.ctx.runner, self.ctx.target, &b.helper)
            .with_context(|| format!("cannot build the AUR helper `{}`", b.helper))?;
        self.applied.aur_helper = true;
        Ok(())
    }

    fn files(&mut self, plan: &Plan) -> Result<()> {
        for f in &plan.files {
            let FileAction::Write { content, forced } = &f.action else {
                continue;
            };
            let how = if *forced {
                " (forced over conflict)"
            } else {
                ""
            };
            let changed = f
                .inspection
                .changed_side(&f.entry, self.ctx.target, self.ctx.privileged)
                .with_context(|| format!("cannot re-check {}", f.entry.tracked))?;
            // A file missing at plan time ("new") that exists now was most likely
            // installed as a default by a package from the packages phase: replace it.
            if changed == Some(Side::Live) && f.inspection.live.is_none() {
                tracing::info!("replacing {} created during apply", f.entry.tracked);
            } else if let Some(side) = changed {
                bail!(
                    "{} changed since the plan was made ({side} side); run `domus apply` again",
                    f.entry.tracked
                );
            }
            self.say(format_args!("writing {}{how}", f.entry.tracked))?;
            let hash = write_live(&f.entry, self.ctx.target, content, self.ctx.privileged)
                .with_context(|| format!("cannot write {}", f.entry.tracked))?;
            self.state.record(&f.entry.tracked, hash);
            self.dirty = true;
            self.applied.files += 1;
        }
        Ok(())
    }

    fn steps(&mut self, steps: &[StepPlan]) -> Result<()> {
        let step_ctx = StepContext {
            runner: self.ctx.runner,
            target: self.ctx.target,
            config_dir: &self.ctx.config.dir,
            platform: self.ctx.config.platform,
            wayland_display: self.ctx.wayland_display.clone(),
        };
        for s in steps {
            if let Some(reason) = &s.skip {
                self.skipped(format_args!(
                    "==> skipping {} step of {}: {reason}",
                    s.phase, s.module
                ))?;
                continue;
            }
            let module = self
                .ctx
                .config
                .modules
                .get(&s.module)
                .with_context(|| format!("module `{}` is not in the config", s.module))?;
            self.say(format_args!("running {} step of {}", s.phase, s.module))?;
            match run_step(module, s.phase, &s.step.command, &step_ctx)? {
                StepOutcome::Ran => self.applied.steps += 1,
                StepOutcome::Skipped { reason } => {
                    self.skipped(format_args!("    skipped: {reason}"))?;
                }
            }
        }
        Ok(())
    }

    fn units(&mut self, plan: &Plan) -> Result<()> {
        for r in &plan.reloads {
            self.reload(r)?;
        }
        for u in &plan.units {
            if u.action != UnitAction::Enable {
                continue;
            }
            let scope = u.unit.scope;
            self.say(format_args!(
                "enabling {scope} unit {} ({})",
                u.unit.name, u.module
            ))?;
            unit_backend(scope, self.ctx.runner, self.ctx.target)
                .enable(&u.unit)
                .with_context(|| format!("cannot enable {scope} unit `{}`", u.unit.name))?;
            self.applied.units += 1;
        }
        Ok(())
    }

    /// Reload of one manager (`daemon-reload`; none for launchd), then a restart
    /// (`try-restart`, launchd: `bootout` + `bootstrap`) of each affected unit that is
    /// active (for a template: each active instance).
    fn reload(&mut self, r: &ReloadPlan) -> Result<()> {
        let scope = r.scope;
        let naming = naming(scope);
        if let Some(reason) = &r.skip {
            let reload = naming.reload_name().unwrap_or("reload");
            self.skipped(format_args!(
                "==> skipping {reload} of {scope} units: {reason}"
            ))?;
            return Ok(());
        }
        if let Some(reload) = naming.reload_name() {
            self.say(format_args!("reloading {scope} units ({reload})"))?;
        }
        let backend = unit_backend(scope, self.ctx.runner, self.ctx.target);
        backend
            .reload(scope)
            .with_context(|| format!("cannot reload {scope} units"))?;
        for unit in &r.restarts {
            let active = if naming.is_template(unit) {
                backend
                    .active_instances(scope, unit)
                    .with_context(|| format!("cannot list instances of {scope} unit `{unit}`"))?
            } else if backend
                .is_active(scope, unit)
                .with_context(|| format!("cannot check {scope} unit `{unit}`"))?
            {
                vec![unit.clone()]
            } else {
                Vec::new()
            };
            for name in active {
                self.say(format_args!("restarting {scope} unit {name}"))?;
                backend
                    .restart(scope, &name)
                    .with_context(|| format!("cannot restart {scope} unit `{name}`"))?;
                self.applied.restarts += 1;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{FakeRunner, Reply};
    use crate::files::{FileContent, read_live};
    use crate::model::{
        FlatpakInstallation, ModuleName, PackageSpec, Platform, Source, StepPhase, TrackedPath,
        UnitScope, UnitSpec,
    };
    use crate::plan::testutil::{NoPrivileged, World, launchd_world, step, track_home, unit_file};
    use crate::plan::{PlanInput, build};
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;

    struct Outcome {
        result: Result<Applied>,
        out: String,
        state: State,
    }

    fn plan_and_apply(w: &World, runner: &FakeRunner, force: bool) -> Outcome {
        let order = w.order();
        let target = w.target();
        let mut state = State::load(&target).unwrap();
        let privileged = NoPrivileged::default();
        let plan = build(&PlanInput {
            config: &w.config,
            order: &order,
            target: &target,
            state: &state,
            runner,
            privileged: &privileged,
            wayland_display: None,
            force,
        })
        .unwrap();
        apply_plan(w, &plan, runner, &target, &mut state)
    }

    fn apply_plan(
        w: &World,
        plan: &Plan,
        runner: &FakeRunner,
        target: &Target,
        state: &mut State,
    ) -> Outcome {
        apply_colored(w, plan, runner, target, state, false)
    }

    fn apply_colored(
        w: &World,
        plan: &Plan,
        runner: &FakeRunner,
        target: &Target,
        state: &mut State,
        color: bool,
    ) -> Outcome {
        let privileged = NoPrivileged::default();
        let mut out = Vec::new();
        let result = execute(
            plan,
            &ApplyContext {
                config: &w.config,
                target,
                runner,
                privileged: &privileged,
                wayland_display: None,
                color,
            },
            state,
            &mut out,
        );
        assert_eq!(*privileged.calls.borrow(), 0);
        Outcome {
            result,
            out: String::from_utf8(out).unwrap(),
            state: State::load(target).unwrap(),
        }
    }

    fn home(rel: &str) -> TrackedPath {
        TrackedPath::Home(rel.into())
    }

    #[test]
    fn writes_files_and_saves_state() {
        let mut w = World::new();
        track_home(w.module("m"), ".config/app");
        w.repo("m", ".config/app/new", "n\n", 0o600);
        w.repo("m", ".config/app/same", "s\n", 0o644);
        w.live(".config/app/same", "s\n", 0o644);
        let o = plan_and_apply(&w, &FakeRunner::new(), false);
        assert_eq!(o.result.unwrap().files, 1);
        let live = w.live_path(".config/app/new");
        assert_eq!(fs::read_to_string(&live).unwrap(), "n\n");
        assert_eq!(
            fs::metadata(&live).unwrap().permissions().mode() & 0o7777,
            0o600
        );
        let n = FileContent::new(b"n\n".to_vec(), 0o600).hash();
        let s = FileContent::new(b"s\n".to_vec(), 0o644).hash();
        assert_eq!(o.state.base(&home(".config/app/new")), Some(&n));
        assert_eq!(o.state.base(&home(".config/app/same")), Some(&s));
        assert!(o.out.contains("writing ~/.config/app/new"));
    }

    fn plan_only(w: &World, runner: &FakeRunner, state: &State) -> Plan {
        build(&PlanInput {
            config: &w.config,
            order: &w.order(),
            target: &w.target(),
            state,
            runner,
            privileged: &NoPrivileged::default(),
            wayland_display: None,
            force: false,
        })
        .unwrap()
    }

    #[test]
    fn progress_arrows_are_colored_on_a_terminal() {
        let mut w = World::new();
        track_home(w.module("m"), ".config/x");
        w.repo("m", ".config/x", "x\n", 0o644);
        let (target, mut state, runner) = (w.target(), State::default(), FakeRunner::new());
        let plan = plan_only(&w, &runner, &state);
        let o = apply_colored(&w, &plan, &runner, &target, &mut state, true);
        o.result.unwrap();
        assert_eq!(o.out, "\x1b[36m==>\x1b[0m writing ~/.config/x\n");
    }

    #[test]
    fn writes_the_planned_content() {
        let mut w = World::new();
        track_home(w.module("m"), ".config/x");
        w.repo("m", ".config/x", "planned\n", 0o644);
        let target = w.target();
        let mut state = State::default();
        let runner = FakeRunner::new();
        let plan = plan_only(&w, &runner, &state);
        let o = apply_plan(&w, &plan, &runner, &target, &mut state);
        o.result.unwrap();
        assert_eq!(
            fs::read_to_string(w.live_path(".config/x")).unwrap(),
            "planned\n"
        );
    }

    /// Two files, `a` then `b`, both repo-changed; the plan is built, then `edit` runs
    /// (as if during the confirmation prompt), then the plan is executed.
    fn stale_after(edit: impl FnOnce(&World)) -> (World, Outcome) {
        let mut w = World::new();
        track_home(w.module("m"), ".config/app");
        w.repo("m", ".config/app/a", "a new\n", 0o644);
        w.repo("m", ".config/app/b", "b new\n", 0o644);
        w.live(".config/app/a", "a old\n", 0o644);
        w.live(".config/app/b", "b old\n", 0o644);
        let target = w.target();
        let mut state = State::default();
        for (rel, data) in [(".config/app/a", "a old\n"), (".config/app/b", "b old\n")] {
            state.record(
                &home(rel),
                FileContent::new(data.as_bytes().to_vec(), 0o644).hash(),
            );
        }
        let runner = FakeRunner::new();
        let plan = plan_only(&w, &runner, &state);
        assert_eq!(plan.summary().writes, 2);
        edit(&w);
        let o = apply_plan(&w, &plan, &runner, &target, &mut state);
        (w, o)
    }

    #[test]
    fn live_edit_after_planning_stops_before_writing_it() {
        let (w, o) = stale_after(|w| {
            w.live(".config/app/b", "edited meanwhile\n", 0o644);
        });
        let err = format!("{:#}", o.result.unwrap_err());
        assert_eq!(
            err,
            "~/.config/app/b changed since the plan was made (live side); \
             run `domus apply` again"
        );
        // The edit survives; the file before it was written and is in the saved state.
        assert_eq!(
            fs::read_to_string(w.live_path(".config/app/b")).unwrap(),
            "edited meanwhile\n"
        );
        assert_eq!(
            fs::read_to_string(w.live_path(".config/app/a")).unwrap(),
            "a new\n"
        );
        assert_eq!(
            o.state.base(&home(".config/app/a")),
            Some(&FileContent::new(b"a new\n".to_vec(), 0o644).hash())
        );
        assert_eq!(
            o.state.base(&home(".config/app/b")),
            Some(&FileContent::new(b"b old\n".to_vec(), 0o644).hash())
        );
    }

    #[test]
    fn repo_edit_after_planning_stops_before_writing_it() {
        let (w, o) = stale_after(|w| {
            w.repo("m", ".config/app/a", "later\n", 0o644);
        });
        let err = format!("{:#}", o.result.unwrap_err());
        assert!(err.contains("~/.config/app/a changed since the plan was made (repo side)"));
        // Nothing was written.
        assert_eq!(
            fs::read_to_string(w.live_path(".config/app/a")).unwrap(),
            "a old\n"
        );
        assert_eq!(
            fs::read_to_string(w.live_path(".config/app/b")).unwrap(),
            "b old\n"
        );
    }

    #[test]
    fn live_file_created_after_planning_is_replaced() {
        // Missing at plan time ("new"), created before the write (e.g. a package
        // default from the packages phase): the planned content replaces it.
        let mut w = World::new();
        track_home(w.module("m"), ".config/x");
        w.repo("m", ".config/x", "repo\n", 0o644);
        let target = w.target();
        let mut state = State::default();
        let runner = FakeRunner::new();
        let plan = plan_only(&w, &runner, &state);
        w.live(".config/x", "package default\n", 0o644);
        let o = apply_plan(&w, &plan, &runner, &target, &mut state);
        assert_eq!(o.result.unwrap().files, 1);
        assert_eq!(
            fs::read_to_string(w.live_path(".config/x")).unwrap(),
            "repo\n"
        );
        assert_eq!(
            o.state.base(&home(".config/x")),
            Some(&FileContent::new(b"repo\n".to_vec(), 0o644).hash())
        );
    }

    #[test]
    fn new_file_still_stops_when_the_repo_changed() {
        let mut w = World::new();
        track_home(w.module("m"), ".config/x");
        w.repo("m", ".config/x", "repo\n", 0o644);
        let target = w.target();
        let mut state = State::default();
        let runner = FakeRunner::new();
        let plan = plan_only(&w, &runner, &state);
        w.live(".config/x", "package default\n", 0o644);
        w.repo("m", ".config/x", "later\n", 0o644);
        let o = apply_plan(&w, &plan, &runner, &target, &mut state);
        let err = o.result.unwrap_err().to_string();
        assert!(err.contains("(repo side)"), "{err}");
        assert_eq!(
            fs::read_to_string(w.live_path(".config/x")).unwrap(),
            "package default\n"
        );
    }

    #[test]
    fn live_changed_is_left_alone() {
        let mut w = World::new();
        track_home(w.module("m"), ".config/x");
        w.repo("m", ".config/x", "old\n", 0o644);
        w.live(".config/x", "edited\n", 0o644);
        let target = w.target();
        let mut st = State::default();
        st.record(
            &home(".config/x"),
            FileContent::new(b"old\n".to_vec(), 0o644).hash(),
        );
        st.save(&target).unwrap();
        let o = plan_and_apply(&w, &FakeRunner::new(), false);
        assert_eq!(o.result.unwrap(), Applied::default());
        assert_eq!(
            fs::read_to_string(w.live_path(".config/x")).unwrap(),
            "edited\n"
        );
    }

    #[test]
    fn conflict_refused_unless_forced() {
        let mut w = World::new();
        track_home(w.module("m"), ".config/x");
        w.repo("m", ".config/x", "repo\n", 0o644);
        w.live(".config/x", "live\n", 0o644);
        let o = plan_and_apply(&w, &FakeRunner::new(), false);
        let err = o.result.unwrap_err().to_string();
        assert!(err.contains("1 conflicting file"), "{err}");
        assert_eq!(
            fs::read_to_string(w.live_path(".config/x")).unwrap(),
            "live\n"
        );
        assert_eq!(o.state.paths(), Vec::<TrackedPath>::new());

        let o = plan_and_apply(&w, &FakeRunner::new(), true);
        o.result.unwrap();
        assert_eq!(
            fs::read_to_string(w.live_path(".config/x")).unwrap(),
            "repo\n"
        );
        assert!(o.out.contains("forced over conflict"));
        assert_eq!(
            o.state.base(&home(".config/x")),
            Some(&FileContent::new(b"repo\n".to_vec(), 0o644).hash())
        );
    }

    #[test]
    fn executes_phases_in_order_module_by_module() {
        let mut w = World::new();
        let root = w.root().display().to_string();
        let a = w.module("a");
        a.packages.push(PackageSpec {
            name: "pa".into(),
            source: Source::Pacman,
        });
        a.units.push(UnitSpec {
            name: "a.service".into(),
            scope: UnitScope::System,
        });
        step(a, StepPhase::System, "echo a-sys");
        let b = w.module("b");
        step(b, StepPhase::System, "echo b-sys");
        step(b, StepPhase::Prepare, "echo b-prep");
        b.units.push(UnitSpec {
            name: "b.service".into(),
            scope: UnitScope::System,
        });
        track_home(b, ".config/b");
        w.repo("b", ".config/b", "b\n", 0o644);

        let runner = FakeRunner::new()
            .with(
                format!("systemctl --root={root} is-enabled a.service"),
                Reply::exit(1, "disabled\n", ""),
            )
            .with(
                format!("systemctl --root={root} is-enabled b.service"),
                Reply::exit(1, "disabled\n", ""),
            );
        let o = plan_and_apply(&w, &runner, false);
        let applied = o.result.unwrap();
        assert_eq!(
            applied,
            Applied {
                packages: 1,
                aur_helper: false,
                files: 1,
                units: 2,
                restarts: 0,
                steps: 3
            }
        );
        let interactive: Vec<String> = runner
            .invocations()
            .into_iter()
            .filter(|i| i.interactive)
            .map(|i| i.cmd.to_string())
            .collect();
        assert_eq!(
            interactive,
            [
                "bash -euo pipefail -c 'echo b-prep'".to_owned(),
                format!("pacman --root {root} -S --needed pa"),
                "bash -euo pipefail -c 'echo a-sys'".to_owned(),
                "bash -euo pipefail -c 'echo b-sys'".to_owned(),
                format!("systemctl --root={root} enable a.service"),
                format!("systemctl --root={root} enable b.service"),
            ]
        );
        let phases: Vec<&str> = o.out.lines().collect();
        assert_eq!(phases.len(), 7, "{}", o.out);
        assert!(phases[2].contains("writing ~/.config/b"));
    }

    /// Module `m` with pacman `p`, AUR `a` and flatpak `org.app`, none installed.
    fn packages_world(helper: &str) -> World {
        let mut w = World::new();
        w.config.profile.aur_helper = Some(helper.into());
        let m = w.module("m");
        for (name, source) in [
            ("org.app", Source::Flatpak),
            ("a", Source::Aur),
            ("p", Source::Pacman),
        ] {
            m.packages.push(PackageSpec {
                name: name.into(),
                source,
            });
        }
        w
    }

    /// Plans and applies `w` against the live system (`/`); only fake commands run.
    fn plan_and_apply_live(w: &World, runner: &FakeRunner) -> Outcome {
        let target = Target {
            root: "/".into(),
            home: w.target().home,
            sudo: "sudo".into(),
            ..Target::default()
        };
        let mut state = State::default();
        let plan = build(&PlanInput {
            config: &w.config,
            order: &w.order(),
            target: &target,
            state: &state,
            runner,
            privileged: &NoPrivileged::default(),
            wayland_display: None,
            force: false,
        })
        .unwrap();
        let privileged = NoPrivileged::default();
        let mut out = Vec::new();
        let result = execute(
            &plan,
            &ApplyContext {
                config: &w.config,
                target: &target,
                runner,
                privileged: &privileged,
                wayland_display: None,
                color: false,
            },
            &mut state,
            &mut out,
        );
        Outcome {
            result,
            out: String::from_utf8(out).unwrap(),
            state,
        }
    }

    fn interactive_lines(runner: &FakeRunner) -> Vec<String> {
        runner
            .invocations()
            .into_iter()
            .filter(|i| i.interactive)
            .map(|i| i.cmd.to_string())
            .collect()
    }

    #[test]
    fn packages_order_pacman_bootstrap_aur_flatpak() {
        let w = packages_world("paru");
        let runner = FakeRunner::new().without_program("paru");
        let o = plan_and_apply_live(&w, &runner);
        let applied = o.result.unwrap();
        assert_eq!(applied.packages, 3);
        assert!(applied.aur_helper);
        let lines = interactive_lines(&runner);
        assert_eq!(lines.len(), 6, "{lines:?}");
        assert_eq!(lines[0], "sudo pacman -S --needed p");
        assert_eq!(lines[1], "sudo pacman -S --needed git base-devel");
        assert!(
            lines[2].starts_with("git clone https://aur.archlinux.org/paru.git /"),
            "{}",
            lines[2]
        );
        assert_eq!(lines[3], "makepkg -si");
        assert_eq!(lines[4], "paru -S --needed a");
        assert_eq!(lines[5], "flatpak install --system -y flathub org.app");
        let said: Vec<&str> = o.out.lines().collect();
        assert_eq!(
            said,
            [
                "==> installing pacman packages: p",
                "==> building paru from the AUR",
                "==> installing aur packages: a",
                "==> installing flatpak packages: org.app",
            ]
        );
        assert_eq!(o.state.paths(), Vec::<TrackedPath>::new());
    }

    #[test]
    fn packages_order_platform_manager_then_flatpak() {
        let mut w = World::new();
        w.config.platform = Platform::Debian;
        let m = w.module("m");
        for (name, source) in [("org.app", Source::Flatpak), ("kitty", Source::Apt)] {
            m.packages.push(PackageSpec {
                name: name.into(),
                source,
            });
        }
        let runner = FakeRunner::new();
        let o = plan_and_apply_live(&w, &runner);
        assert_eq!(o.result.unwrap().packages, 2);
        assert_eq!(
            interactive_lines(&runner),
            [
                "sudo apt-get update",
                "sudo apt-get install --no-upgrade kitty",
                "flatpak install --system -y flathub org.app",
            ]
        );
        assert_eq!(
            o.out.lines().collect::<Vec<_>>(),
            [
                "==> installing apt packages: kitty",
                "==> installing flatpak packages: org.app",
            ]
        );
    }

    #[test]
    fn flatpak_installs_into_the_configured_installation() {
        let mut w = World::new();
        w.config.profile.flatpak = FlatpakInstallation::User;
        w.module("m").packages.push(PackageSpec {
            name: "org.app".into(),
            source: Source::Flatpak,
        });
        let runner = FakeRunner::new();
        plan_and_apply_live(&w, &runner).result.unwrap();
        assert_eq!(
            interactive_lines(&runner),
            ["flatpak install --user -y flathub org.app"]
        );
    }

    #[test]
    fn helper_on_path_is_not_built_and_custom_helper_installs() {
        let w = packages_world("yay");
        let runner = FakeRunner::new();
        let o = plan_and_apply_live(&w, &runner);
        assert!(!o.result.unwrap().aur_helper);
        assert_eq!(
            interactive_lines(&runner),
            [
                "sudo pacman -S --needed p",
                "yay -S --needed a",
                "flatpak install --system -y flathub org.app",
            ]
        );
    }

    #[test]
    fn failed_bootstrap_stops_before_aur_installs() {
        let w = packages_world("paru");
        let runner = FakeRunner::new()
            .without_program("paru")
            .with("makepkg -si", Reply::exit(1, "", ""));
        let o = plan_and_apply_live(&w, &runner);
        let err = format!("{:#}", o.result.unwrap_err());
        assert_eq!(
            err,
            "cannot build the AUR helper `paru`: `makepkg -si` failed (exit code 1)"
        );
        assert_eq!(interactive_lines(&runner).last().unwrap(), "makepkg -si");
    }

    #[test]
    fn bootstrap_skipped_under_root() {
        let w = packages_world("paru");
        let root = w.root().display().to_string();
        let runner = FakeRunner::new().without_program("paru");
        let o = plan_and_apply(&w, &runner, false);
        let applied = o.result.unwrap();
        assert!(!applied.aur_helper);
        assert_eq!(applied.packages, 1);
        assert_eq!(
            interactive_lines(&runner),
            [format!("pacman --root {root} -S --needed p")]
        );
        assert_eq!(o.out, "==> installing pacman packages: p\n");
    }

    #[test]
    fn skipped_session_step_is_not_run() {
        let mut w = World::new();
        step(w.module("m"), StepPhase::Session, "echo hi");
        let runner = FakeRunner::new();
        let o = plan_and_apply(&w, &runner, false);
        assert_eq!(o.result.unwrap().steps, 0);
        assert_eq!(runner.invocations().len(), 0);
        assert!(o.out.contains("skipping session step of m"));
    }

    #[test]
    fn on_change_step_runs_only_when_a_file_of_its_module_is_written() {
        let mut w = World::new();
        for m in ["a", "b"] {
            let module = w.module(m);
            track_home(module, &format!(".config/{m}"));
            step(module, StepPhase::System, &format!("echo {m}"));
            module.steps.get_mut(&StepPhase::System).unwrap().on_change = true;
        }
        w.repo("a", ".config/a", "new\n", 0o644);
        w.repo("b", ".config/b", "same\n", 0o644);
        w.live(".config/b", "same\n", 0o644);
        let runner = FakeRunner::new();
        let o = plan_and_apply(&w, &runner, false);
        assert_eq!(o.result.unwrap().steps, 1);
        let run: Vec<String> = runner
            .invocations()
            .iter()
            .map(|i| i.cmd.to_string())
            .collect();
        assert_eq!(run, ["bash -euo pipefail -c 'echo a'"]);
        assert!(
            o.out
                .contains("skipping system step of b: no tracked file of the module changes"),
            "{}",
            o.out
        );
    }

    #[test]
    fn state_saved_after_partial_failure() {
        let mut w = World::new();
        let m = w.module("m");
        track_home(m, ".config/x");
        step(m, StepPhase::System, "false");
        step(w.module("n"), StepPhase::System, "echo never");
        w.repo("m", ".config/x", "x\n", 0o644);
        let runner = FakeRunner::new().with("bash -euo pipefail -c false", Reply::exit(1, "", ""));
        let o = plan_and_apply(&w, &runner, false);
        let err = format!("{:#}", o.result.unwrap_err());
        assert!(err.contains("system step of module `m` failed"), "{err}");
        // Stopped at the failing step: the next module's step never ran.
        assert_eq!(runner.invocations().len(), 1);
        // The file written before the failure is in the saved state.
        assert_eq!(
            o.state.base(&home(".config/x")),
            Some(&FileContent::new(b"x\n".to_vec(), 0o644).hash())
        );
        let target = w.target();
        let entry_live = crate::files::FileEntry {
            module: ModuleName("m".into()),
            tracked: home(".config/x"),
            repo: w.config.dir.join("modules/m/files/home/.config/x"),
            live: w.live_path(".config/x"),
        };
        assert!(
            read_live(&entry_live, &target, &NoPrivileged::default())
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn install_failure_stops_before_files() {
        let mut w = World::new();
        let root = w.root().display().to_string();
        let m = w.module("m");
        m.packages.push(PackageSpec {
            name: "p".into(),
            source: Source::Pacman,
        });
        track_home(m, ".config/x");
        w.repo("m", ".config/x", "x\n", 0o644);
        let runner = FakeRunner::new().with(
            format!("pacman --root {root} -S --needed p"),
            Reply::exit(1, "", ""),
        );
        let o = plan_and_apply(&w, &runner, false);
        assert!(o.result.is_err());
        assert!(!w.live_path(".config/x").exists());
        assert_eq!(o.state.paths(), Vec::<TrackedPath>::new());
    }

    fn unit_world() -> World {
        let mut w = World::new();
        for (scope, rel) in [
            (UnitScope::User, "backup@.timer"),
            (UnitScope::User, "a.service"),
            (UnitScope::User, "b.service.d/override.conf"),
            (UnitScope::System, "domus-test-c.service"),
        ] {
            unit_file(&mut w, "m", scope, rel, "[Unit]\n");
        }
        w.module("m").units.push(UnitSpec {
            name: "backup@wow.timer".into(),
            scope: UnitScope::User,
        });
        w
    }

    #[test]
    fn unit_files_are_written_but_not_reloaded_under_another_root() {
        let w = unit_world();
        let runner = FakeRunner::new();
        let o = plan_and_apply(&w, &runner, false);
        assert_eq!(o.result.unwrap().files, 4);
        assert_eq!(
            fs::read_to_string(w.live_path(".config/systemd/user/b.service.d/override.conf"))
                .unwrap(),
            "[Unit]\n"
        );
        assert!(
            w.root()
                .join("etc/systemd/system/domus-test-c.service")
                .is_file()
        );
        assert!(
            o.out
                .contains("==> skipping daemon-reload of system units: target is not")
        );
        assert!(
            o.out
                .contains("==> skipping daemon-reload of user units: target is not")
        );
        assert!(
            runner
                .command_lines()
                .iter()
                .all(|l| !l.contains("daemon-reload") && !l.contains("restart")),
            "{:?}",
            runner.command_lines()
        );
    }

    #[test]
    fn reload_once_per_scope_then_restart_active_units_then_enable() {
        let w = unit_world();
        let target = Target {
            root: "/".into(),
            home: w.target().home,
            sudo: "sudo".into(),
            ..Target::default()
        };
        let runner = FakeRunner::new()
            .with(
                "systemctl --user is-active a.service",
                Reply::exit(0, "active\n", ""),
            )
            .with(
                "systemctl --user is-active b.service",
                Reply::exit(3, "inactive\n", ""),
            )
            .with(
                "systemctl is-active domus-test-c.service",
                Reply::exit(0, "active\n", ""),
            )
            .with(
                "systemctl --user list-units --state=active --plain --no-legend --no-pager \
                 'backup@*.timer'",
                Reply::ok("backup@wow.timer loaded active waiting wow\n"),
            )
            .with(
                "systemctl --user is-enabled backup@wow.timer",
                Reply::exit(1, "disabled\n", ""),
            );
        let mut state = State::default();
        let mut plan = build(&PlanInput {
            config: &w.config,
            order: &w.order(),
            target: &target,
            state: &state,
            runner: &runner,
            privileged: &NoPrivileged::default(),
            wayland_display: None,
            force: false,
        })
        .unwrap();
        // The test cannot write to the real `/`: run every phase but the files.
        assert_eq!(plan.summary().writes, 4);
        plan.files.clear();
        let privileged = NoPrivileged::default();
        let mut out = Vec::new();
        let applied = execute(
            &plan,
            &ApplyContext {
                config: &w.config,
                target: &target,
                runner: &runner,
                privileged: &privileged,
                wayland_display: None,
                color: false,
            },
            &mut state,
            &mut out,
        )
        .unwrap();
        assert_eq!(applied.restarts, 3);
        assert_eq!(applied.units, 1);
        let lines: Vec<String> = runner.command_lines().into_iter().skip(1).collect();
        assert_eq!(
            lines,
            [
                "sudo systemctl daemon-reload",
                "systemctl is-active domus-test-c.service",
                "sudo systemctl try-restart domus-test-c.service",
                "systemctl --user daemon-reload",
                "systemctl --user is-active a.service",
                "systemctl --user try-restart a.service",
                "systemctl --user is-active b.service",
                "systemctl --user list-units --state=active --plain --no-legend --no-pager \
                 'backup@*.timer'",
                "systemctl --user try-restart backup@wow.timer",
                "systemctl --user is-enabled backup@wow.timer",
                "systemctl --user enable --now backup@wow.timer",
            ]
        );
        let out = String::from_utf8(out).unwrap();
        assert_eq!(
            out,
            "==> reloading system units (daemon-reload)\n\
             ==> restarting system unit domus-test-c.service\n\
             ==> reloading user units (daemon-reload)\n\
             ==> restarting user unit a.service\n\
             ==> restarting user unit backup@wow.timer\n\
             ==> enabling user unit backup@wow.timer (m)\n"
        );
    }

    #[test]
    fn launchd_jobs_are_booted_out_and_bootstrapped_then_enabled() {
        let (w, runner) = launchd_world();
        let o = plan_and_apply(&w, &runner, false);
        let applied = o.result.unwrap();
        assert_eq!(applied.files, 4);
        assert_eq!(applied.restarts, 2);
        assert_eq!(applied.units, 1);
        let agents = w.live_path("Library/LaunchAgents").display().to_string();
        let daemons = w.root().join("Library/LaunchDaemons").display().to_string();
        let lines: Vec<String> = runner
            .command_lines()
            .into_iter()
            .skip_while(|l| l != "launchctl print system/com.me.d")
            // Each backend asks for the uid once.
            .filter(|l| l != "id -u")
            .collect();
        assert_eq!(
            lines,
            [
                "launchctl print system/com.me.d".to_owned(),
                "sudo launchctl bootout system/com.me.d".to_owned(),
                format!("sudo launchctl bootstrap system {daemons}/com.me.d.plist"),
                "launchctl print gui/501/com.me.a".to_owned(),
                "launchctl bootout gui/501/com.me.a".to_owned(),
                format!("launchctl bootstrap gui/501 {agents}/com.me.a.plist"),
                "launchctl print gui/501/com.me.b".to_owned(),
                "launchctl enable gui/501/com.me.b".to_owned(),
                "launchctl print gui/501/com.me.b".to_owned(),
                format!("launchctl bootstrap gui/501 {agents}/com.me.b.plist"),
            ]
        );
        assert!(o.out.ends_with(
            "==> restarting daemon unit com.me.d\n\
             ==> restarting agent unit com.me.a\n\
             ==> enabling agent unit com.me.b (jobs)\n"
        ));
        assert!(!o.out.contains("reloading"), "{}", o.out);
    }
}
