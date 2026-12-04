//! The step runner: shell hooks run at a phase.

use std::ffi::OsString;
use std::path::Path;

use crate::model::{Module, Phase, Platform, Step, Target};

use super::error::BackendError;
use super::runner::{Cmd, CommandRunner};

/// What [`run_step`] needs besides the step itself.
#[derive(Clone)]
pub struct StepContext<'a> {
    /// Runs the shell.
    pub runner: &'a dyn CommandRunner,
    /// The target; its root is exported as `DOMUS_ROOT`.
    pub target: &'a Target,
    /// The config directory, exported as `DOMUS_CONFIG`.
    pub config_dir: &'a Path,
    /// The detected platform, exported as `DOMUS_PLATFORM`.
    pub platform: Platform,
    /// `WAYLAND_DISPLAY` of the environment domus runs in. `session` steps only run when this
    /// is set and non-empty.
    pub wayland_display: Option<OsString>,
}

impl<'a> StepContext<'a> {
    /// A context taking `WAYLAND_DISPLAY` from domus's own process environment.
    pub fn from_env(
        runner: &'a dyn CommandRunner,
        target: &'a Target,
        config_dir: &'a Path,
        platform: Platform,
    ) -> Self {
        Self {
            runner,
            target,
            config_dir,
            platform,
            wayland_display: std::env::var_os("WAYLAND_DISPLAY"),
        }
    }

    /// Why a step of `phase` would be skipped in this context, if it would. On macOS there
    /// is no display variable to go by: the user running domus on the live system is
    /// taken to be in their session.
    pub fn skip_reason(&self, phase: Phase) -> Option<String> {
        if self.platform == Platform::Macos {
            return None;
        }
        let has_session = self
            .wayland_display
            .as_ref()
            .is_some_and(|display| !display.is_empty());
        (phase == Phase::Session && !has_session)
            .then(|| "no graphical session (WAYLAND_DISPLAY is not set)".to_owned())
    }
}

/// Whether a step ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepOutcome {
    /// The step ran and exited 0.
    Ran,
    /// The step was not run.
    Skipped {
        /// Human-readable reason.
        reason: String,
    },
}

/// Runs `step` of `module` at `phase`, attached to the terminal.
///
/// Inline steps run as `bash -euo pipefail -c <command>`, scripts as
/// `bash -euo pipefail <module dir>/<script>`; the working directory is the module directory
/// and `DOMUS_ROOT`, `DOMUS_MODULE`, `DOMUS_MODULE_DIR`, `DOMUS_CONFIG` and `DOMUS_PLATFORM`
/// are exported.
/// `session` steps are skipped without a graphical session (see
/// [`StepContext::skip_reason`]). A non-zero exit is [`BackendError::StepFailed`].
pub fn run_step(
    module: &Module,
    phase: Phase,
    step: &Step,
    ctx: &StepContext<'_>,
) -> Result<StepOutcome, BackendError> {
    if let Some(reason) = ctx.skip_reason(phase) {
        return Ok(StepOutcome::Skipped { reason });
    }
    let cmd = Cmd::new("bash").args(["-euo", "pipefail"]);
    let cmd = match step {
        Step::Inline(command) => cmd.arg("-c").arg(command),
        Step::Script(script) => cmd.arg(module.dir.join(script)),
    };
    let cmd = cmd
        .current_dir(&module.dir)
        .env("DOMUS_ROOT", &ctx.target.root)
        .env("DOMUS_MODULE", &module.name.0)
        .env("DOMUS_MODULE_DIR", &module.dir)
        .env("DOMUS_CONFIG", ctx.config_dir)
        .env("DOMUS_PLATFORM", ctx.platform.name());
    let status = ctx.runner.interactive(&cmd)?;
    if status.success() {
        Ok(StepOutcome::Ran)
    } else {
        Err(BackendError::StepFailed {
            module: module.name.clone(),
            phase,
            status,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ffi::OsStr;
    use std::path::PathBuf;

    use super::*;
    use crate::backend::runner::{FakeRunner, ProcessRunner, Reply};
    use crate::model::ModuleName;

    fn module(dir: &Path) -> Module {
        Module {
            name: ModuleName("noctalia".into()),
            dir: dir.to_path_buf(),
            description: "test".into(),
            requires: vec![],
            after: vec![],
            packages: vec![],
            track: vec![],
            generated: vec![],
            units: vec![],
            unit_files: vec![],
            disabled: false,
            platforms: None,
            machines: None,
            declared: crate::model::Declared::default(),
            steps: BTreeMap::new(),
        }
    }

    fn target() -> Target {
        Target {
            root: PathBuf::from("/"),
            home: PathBuf::from("/home/u"),
            sudo: "sudo".into(),
        }
    }

    fn ctx<'a>(runner: &'a dyn CommandRunner, target: &'a Target) -> StepContext<'a> {
        StepContext {
            runner,
            target,
            config_dir: Path::new("/cfg"),
            platform: Platform::Arch,
            wayland_display: Some("wayland-1".into()),
        }
    }

    #[test]
    fn inline_step_command_env_and_cwd() {
        let target = target();
        let fake = FakeRunner::new();
        let module = module(Path::new("/cfg/modules/noctalia"));
        let outcome = run_step(
            &module,
            Phase::System,
            &Step::Inline("sysctl --system".into()),
            &ctx(&fake, &target),
        )
        .unwrap();
        assert_eq!(outcome, StepOutcome::Ran);
        let calls = fake.invocations();
        assert_eq!(calls.len(), 1);
        let call = &calls[0];
        assert!(call.interactive);
        assert_eq!(
            call.cmd.to_string(),
            "bash -euo pipefail -c 'sysctl --system'"
        );
        assert_eq!(
            call.cmd.cwd.as_deref(),
            Some(Path::new("/cfg/modules/noctalia"))
        );
        let env = |key| call.cmd.env_var(key);
        assert_eq!(env("DOMUS_ROOT"), Some(OsStr::new("/")));
        assert_eq!(env("DOMUS_MODULE"), Some(OsStr::new("noctalia")));
        assert_eq!(
            env("DOMUS_MODULE_DIR"),
            Some(OsStr::new("/cfg/modules/noctalia"))
        );
        assert_eq!(env("DOMUS_CONFIG"), Some(OsStr::new("/cfg")));
        assert_eq!(env("DOMUS_PLATFORM"), Some(OsStr::new("arch")));
    }

    #[test]
    fn script_step_runs_script_from_module_dir() {
        let target = target();
        let fake = FakeRunner::new();
        let module = module(Path::new("/cfg/modules/noctalia"));
        run_step(
            &module,
            Phase::Session,
            &Step::Script("session.sh".into()),
            &ctx(&fake, &target),
        )
        .unwrap();
        assert_eq!(
            fake.command_lines(),
            ["bash -euo pipefail /cfg/modules/noctalia/session.sh"]
        );
    }

    #[test]
    fn session_step_skipped_without_wayland() {
        let target = target();
        let fake = FakeRunner::new();
        let module = module(Path::new("/m"));
        for display in [None, Some(OsString::new())] {
            let ctx = StepContext {
                wayland_display: display,
                ..ctx(&fake, &target)
            };
            let outcome =
                run_step(&module, Phase::Session, &Step::Inline("true".into()), &ctx).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Skipped { .. }),
                "{outcome:?}"
            );
            // System steps don't need a session.
            assert!(ctx.skip_reason(Phase::System).is_none());
        }
        assert_eq!(fake.command_lines(), Vec::<String>::new());
    }

    #[test]
    fn session_step_runs_on_macos_without_wayland() {
        let target = target();
        let fake = FakeRunner::new();
        let ctx = StepContext {
            platform: Platform::Macos,
            wayland_display: None,
            ..ctx(&fake, &target)
        };
        assert_eq!(ctx.skip_reason(Phase::Session), None);
        let outcome = run_step(
            &module(Path::new("/m")),
            Phase::Session,
            &Step::Inline("true".into()),
            &ctx,
        )
        .unwrap();
        assert_eq!(outcome, StepOutcome::Ran);
        assert_eq!(fake.command_lines(), ["bash -euo pipefail -c true"]);
    }

    #[test]
    fn failing_step_reports_module_phase_and_code() {
        let target = target();
        let fake = FakeRunner::new().with("bash -euo pipefail -c false", Reply::exit(7, "", ""));
        let err = run_step(
            &module(Path::new("/m")),
            Phase::System,
            &Step::Inline("false".into()),
            &ctx(&fake, &target),
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "system step of module `noctalia` failed (exit code 7)"
        );
    }

    #[test]
    fn real_bash_step() {
        let dir = tempfile::tempdir().unwrap();
        let target = target();
        let module = module(dir.path());
        let ctx = ctx(&ProcessRunner, &target);
        let step = Step::Inline(r#"printf '%s|%s' "$DOMUS_MODULE" "$PWD" > out"#.into());
        assert_eq!(
            run_step(&module, Phase::System, &step, &ctx).unwrap(),
            StepOutcome::Ran
        );
        let written = std::fs::read_to_string(dir.path().join("out")).unwrap();
        let cwd = dir.path().canonicalize().unwrap();
        assert_eq!(written, format!("noctalia|{}", cwd.display()));

        let err =
            run_step(&module, Phase::System, &Step::Inline("exit 3".into()), &ctx).unwrap_err();
        assert!(
            matches!(&err, BackendError::StepFailed { status, .. } if status.code == Some(3)),
            "{err:?}"
        );
        // `-u`: unset variables are errors.
        assert!(
            run_step(
                &module,
                Phase::System,
                &Step::Inline("echo \"$NOPE_UNSET\"".into()),
                &ctx
            )
            .is_err()
        );
    }
}
