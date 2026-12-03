//! The systemd unit backend.

use std::ffi::OsString;

use crate::model::{Target, UnitScope, UnitSpec};

use super::error::BackendError;
use super::runner::{Cmd, CommandRunner, checked_interactive, checked_output};

/// Checks and enables systemd units.
pub trait UnitBackend {
    /// Why `unit` cannot be handled for this target, if it can't. Callers should report such
    /// units as skipped instead of calling [`is_enabled`](Self::is_enabled) /
    /// [`enable`](Self::enable).
    fn skip_reason(&self, _unit: &UnitSpec) -> Option<String> {
        None
    }

    /// Whether `unit` needs no `enable`. A unit whose file does not exist (yet) is reported as
    /// not enabled, since the packages phase may install it.
    fn is_enabled(&self, unit: &UnitSpec) -> Result<bool, BackendError>;

    /// Enables (and on the live system starts) `unit`, attached to the terminal.
    fn enable(&self, unit: &UnitSpec) -> Result<(), BackendError>;
}

/// [`UnitBackend`] via `systemctl`.
///
/// | | live (`/`) | other root |
/// |---|---|---|
/// | system check | `systemctl is-enabled <u>` | `systemctl --root=<root> is-enabled <u>` |
/// | system enable | `sudo systemctl enable --now <u>` | `systemctl --root=<root> enable <u>` |
/// | user check | `systemctl --user is-enabled <u>` | skipped (warning) |
/// | user enable | `systemctl --user enable --now <u>` | skipped (warning) |
///
/// `is-enabled` states are interpreted as follows:
/// - `enabled`, `static`, `alias`, `indirect`, `generated`, `transient` → enabled: `enable`
///   would not change anything persistent (static units have no `[Install]` section, aliases
///   and indirect units follow another unit, generated/transient units are not ours to
///   enable).
/// - `enabled-runtime`, `linked`, `linked-runtime`, `disabled`, `not-found` → not enabled.
/// - `masked`, `masked-runtime` → [`BackendError::UnitMasked`], since enabling would fail.
/// - anything else → [`BackendError::CommandFailed`] (non-zero exit) or
///   [`BackendError::UnexpectedOutput`].
///
/// `enable` first queries the state so that a missing unit file is reported as
/// [`BackendError::UnitNotFound`] (the interactive enable's stderr is not captured).
#[derive(Clone, Copy)]
pub struct Systemctl<'a> {
    runner: &'a dyn CommandRunner,
    target: &'a Target,
}

/// Parsed `systemctl is-enabled` answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnitState {
    Enabled,
    NotEnabled,
    NotFound,
    Masked,
}

impl<'a> Systemctl<'a> {
    /// A systemctl backend operating on `target`.
    pub fn new(runner: &'a dyn CommandRunner, target: &'a Target) -> Self {
        Self { runner, target }
    }

    /// `systemctl` with the scope / root selector.
    fn systemctl(&self, unit: &UnitSpec, sudo: bool) -> Cmd {
        self.scoped(unit.scope, sudo)
    }

    fn scoped(&self, scope: UnitScope, sudo: bool) -> Cmd {
        if !self.target.is_live_system() {
            let mut root = OsString::from("--root=");
            root.push(&self.target.root);
            return Cmd::new("systemctl").arg(root);
        }
        match scope {
            UnitScope::System if sudo => Cmd::new("sudo").arg("systemctl"),
            UnitScope::System => Cmd::new("systemctl"),
            UnitScope::User => Cmd::new("systemctl").arg("--user"),
        }
    }

    fn state(&self, unit: &UnitSpec) -> Result<UnitState, BackendError> {
        let cmd = self
            .systemctl(unit, false)
            .args(["is-enabled", unit.name.as_str()]);
        let output = self.runner.output(&cmd)?;
        let answer = output
            .stdout
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default();
        match answer {
            "enabled" | "static" | "alias" | "indirect" | "generated" | "transient" => {
                Ok(UnitState::Enabled)
            }
            "enabled-runtime" | "linked" | "linked-runtime" | "disabled" => {
                Ok(UnitState::NotEnabled)
            }
            "not-found" => Ok(UnitState::NotFound),
            "masked" | "masked-runtime" => Ok(UnitState::Masked),
            _ if !output.status.success() => Err(BackendError::command_failed(
                cmd.to_string(),
                output.status,
                &output.stderr,
            )),
            _ => Err(BackendError::UnexpectedOutput {
                command: cmd.to_string(),
                output: output.stdout,
            }),
        }
    }

    /// Why unit files of `scope` cannot be reloaded or restarted for this target: only the
    /// running managers of the live system can.
    pub fn reload_skip_reason_for(target: &Target) -> Option<String> {
        (!target.is_live_system()).then(|| {
            format!(
                "target is not the live system (--root {})",
                target.root.display()
            )
        })
    }

    /// `systemctl [--user] daemon-reload` (`sudo` for the system manager), attached to the
    /// terminal.
    pub fn daemon_reload(&self, scope: UnitScope) -> Result<(), BackendError> {
        self.check_live()?;
        checked_interactive(self.runner, &self.scoped(scope, true).arg("daemon-reload"))
    }

    /// Whether `unit` is active (`systemctl [--user] is-active` answers `active`).
    pub fn is_active(&self, scope: UnitScope, unit: &str) -> Result<bool, BackendError> {
        self.check_live()?;
        let cmd = self.scoped(scope, false).args(["is-active", unit]);
        let output = self.runner.output(&cmd)?;
        Ok(output.stdout.lines().next().map(str::trim) == Some("active"))
    }

    /// The active instances of `template` (`backup@.timer` → `backup@daily.timer`, …), from
    /// `systemctl [--user] list-units --state=active 'backup@*.timer'`.
    pub fn active_instances(
        &self,
        scope: UnitScope,
        template: &str,
    ) -> Result<Vec<String>, BackendError> {
        self.check_live()?;
        let Some((prefix, ty)) = template.rsplit_once("@.") else {
            return Ok(Vec::new());
        };
        let pattern = format!("{prefix}@*.{ty}");
        let cmd = self.scoped(scope, false).args([
            "list-units",
            "--state=active",
            "--plain",
            "--no-legend",
            "--no-pager",
            pattern.as_str(),
        ]);
        let stdout = checked_output(self.runner, &cmd)?.stdout;
        let start = format!("{prefix}@");
        let end = format!(".{ty}");
        Ok(stdout
            .lines()
            .filter_map(|line| {
                line.split_whitespace()
                    .find(|w| w.starts_with(&start) && w.ends_with(&end))
            })
            .map(str::to_owned)
            .collect())
    }

    /// `systemctl [--user] try-restart <unit>` (`sudo` for system units), attached to the
    /// terminal.
    pub fn try_restart(&self, scope: UnitScope, unit: &str) -> Result<(), BackendError> {
        self.check_live()?;
        checked_interactive(
            self.runner,
            &self.scoped(scope, true).args(["try-restart", unit]),
        )
    }

    fn check_live(&self) -> Result<(), BackendError> {
        if self.target.is_live_system() {
            Ok(())
        } else {
            Err(BackendError::UnsupportedRoot {
                message: "reloading and restarting units needs the live system",
                root: self.target.root.clone(),
            })
        }
    }

    fn masked(unit: &UnitSpec) -> BackendError {
        BackendError::UnitMasked {
            unit: unit.name.clone(),
            scope: unit.scope,
        }
    }
}

impl UnitBackend for Systemctl<'_> {
    fn skip_reason(&self, unit: &UnitSpec) -> Option<String> {
        (unit.scope == UnitScope::User && !self.target.is_live_system()).then(|| {
            format!(
                "user unit `{}` cannot be enabled with --root {}",
                unit.name,
                self.target.root.display()
            )
        })
    }

    fn is_enabled(&self, unit: &UnitSpec) -> Result<bool, BackendError> {
        if let Some(reason) = self.skip_reason(unit) {
            tracing::warn!("{reason}; skipping");
            return Ok(true);
        }
        match self.state(unit)? {
            UnitState::Enabled => Ok(true),
            UnitState::NotEnabled | UnitState::NotFound => Ok(false),
            UnitState::Masked => Err(Self::masked(unit)),
        }
    }

    fn enable(&self, unit: &UnitSpec) -> Result<(), BackendError> {
        if let Some(reason) = self.skip_reason(unit) {
            tracing::warn!("{reason}; skipping");
            return Ok(());
        }
        match self.state(unit)? {
            UnitState::NotFound => {
                return Err(BackendError::UnitNotFound {
                    unit: unit.name.clone(),
                    scope: unit.scope,
                });
            }
            UnitState::Masked => return Err(Self::masked(unit)),
            UnitState::Enabled | UnitState::NotEnabled => {}
        }
        let cmd = self.systemctl(unit, true).arg("enable");
        let cmd = if self.target.is_live_system() {
            cmd.arg("--now")
        } else {
            cmd
        };
        checked_interactive(self.runner, &cmd.arg(&unit.name))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::backend::runner::{FakeRunner, Reply};

    fn target(root: &str) -> Target {
        Target {
            root: PathBuf::from(root),
            home: PathBuf::from("/home/u"),
        }
    }

    fn system(name: &str) -> UnitSpec {
        UnitSpec {
            name: name.into(),
            scope: UnitScope::System,
        }
    }

    fn user(name: &str) -> UnitSpec {
        UnitSpec {
            name: name.into(),
            scope: UnitScope::User,
        }
    }

    #[test]
    fn state_parsing() {
        let target = target("/");
        let cases = [
            ("enabled\n", 0, Some(true)),
            ("static\n", 0, Some(true)),
            ("alias\n", 0, Some(true)),
            ("indirect\n", 0, Some(true)),
            ("generated\n", 0, Some(true)),
            ("enabled-runtime\n", 0, Some(false)),
            ("linked\n", 1, Some(false)),
            ("disabled\n", 1, Some(false)),
            ("not-found\n", 4, Some(false)),
            ("masked\n", 1, None),
            ("", 1, None),
            ("weird\n", 0, None),
        ];
        for (stdout, code, expected) in cases {
            let fake = FakeRunner::new().with(
                "systemctl is-enabled x.service",
                Reply::exit(code, stdout, ""),
            );
            let got = Systemctl::new(&fake, &target)
                .is_enabled(&system("x.service"))
                .ok();
            assert_eq!(got, expected, "stdout {stdout:?}");
        }
    }

    #[test]
    fn masked_and_errors_are_distinct() {
        let target = target("/");
        let fake = FakeRunner::new()
            .with(
                "systemctl is-enabled m.service",
                Reply::exit(1, "masked\n", ""),
            )
            .with(
                "systemctl is-enabled b.service",
                Reply::exit(1, "", "Failed to connect to bus\n"),
            );
        let systemctl = Systemctl::new(&fake, &target);
        assert!(matches!(
            systemctl.is_enabled(&system("m.service")),
            Err(BackendError::UnitMasked { .. })
        ));
        assert_eq!(
            systemctl
                .is_enabled(&system("b.service"))
                .unwrap_err()
                .to_string(),
            "`systemctl is-enabled b.service` failed (exit code 1):\nFailed to connect to bus"
        );
    }

    #[test]
    fn live_commands() {
        let target = target("/");
        let fake = FakeRunner::new()
            .with(
                "systemctl is-enabled earlyoom.service",
                Reply::exit(1, "disabled\n", ""),
            )
            .with(
                "systemctl --user is-enabled syncthing.service",
                Reply::exit(1, "disabled\n", ""),
            );
        let systemctl = Systemctl::new(&fake, &target);
        assert!(!systemctl.is_enabled(&system("earlyoom.service")).unwrap());
        systemctl.enable(&system("earlyoom.service")).unwrap();
        systemctl.enable(&user("syncthing.service")).unwrap();
        assert_eq!(
            fake.command_lines(),
            [
                "systemctl is-enabled earlyoom.service",
                "systemctl is-enabled earlyoom.service",
                "sudo systemctl enable --now earlyoom.service",
                "systemctl --user is-enabled syncthing.service",
                "systemctl --user enable --now syncthing.service",
            ]
        );
        let interactive: Vec<bool> = fake.invocations().iter().map(|c| c.interactive).collect();
        assert_eq!(interactive, [false, false, true, false, true]);
    }

    #[test]
    fn root_commands_and_user_skip() {
        let target = target("/mnt");
        let fake = FakeRunner::new().with(
            "systemctl --root=/mnt is-enabled sshd.service",
            Reply::exit(1, "disabled\n", ""),
        );
        let systemctl = Systemctl::new(&fake, &target);
        assert!(!systemctl.is_enabled(&system("sshd.service")).unwrap());
        systemctl.enable(&system("sshd.service")).unwrap();
        assert!(systemctl.skip_reason(&system("sshd.service")).is_none());
        let unit = user("syncthing.service");
        assert_eq!(
            systemctl.skip_reason(&unit).unwrap(),
            "user unit `syncthing.service` cannot be enabled with --root /mnt"
        );
        assert!(systemctl.is_enabled(&unit).unwrap());
        systemctl.enable(&unit).unwrap();
        assert_eq!(
            fake.command_lines(),
            [
                "systemctl --root=/mnt is-enabled sshd.service",
                "systemctl --root=/mnt is-enabled sshd.service",
                "systemctl --root=/mnt enable sshd.service",
            ]
        );
    }

    #[test]
    fn enable_not_found_is_distinct() {
        let target = target("/");
        let fake = FakeRunner::new().with(
            "systemctl is-enabled nope.service",
            Reply::exit(4, "not-found\n", "Failed to get unit file state\n"),
        );
        let err = Systemctl::new(&fake, &target)
            .enable(&system("nope.service"))
            .unwrap_err();
        assert!(matches!(err, BackendError::UnitNotFound { .. }), "{err:?}");
        assert_eq!(err.to_string(), "system unit `nope.service` not found");
        assert_eq!(fake.command_lines(), ["systemctl is-enabled nope.service"]);
    }

    #[test]
    fn enable_failure_is_reported() {
        let target = target("/");
        let fake = FakeRunner::new()
            .with(
                "systemctl is-enabled x.service",
                Reply::exit(1, "disabled\n", ""),
            )
            .with(
                "sudo systemctl enable --now x.service",
                Reply::exit(1, "", ""),
            );
        let err = Systemctl::new(&fake, &target)
            .enable(&system("x.service"))
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "`sudo systemctl enable --now x.service` failed (exit code 1)"
        );
    }

    #[test]
    fn reload_and_restart_commands() {
        let target = target("/");
        let fake = FakeRunner::new()
            .with(
                "systemctl --user is-active a.service",
                Reply::exit(0, "active\n", ""),
            )
            .with(
                "systemctl is-active b.service",
                Reply::exit(3, "inactive\n", ""),
            )
            .with(
                "systemctl --user list-units --state=active --plain --no-legend --no-pager \
                 'backup@*.timer'",
                Reply::ok(
                    "backup@daily.timer  loaded active waiting Backup daily\n\
                     backup@wow.timer    loaded active waiting Backup wow\n",
                ),
            );
        let s = Systemctl::new(&fake, &target);
        assert_eq!(Systemctl::reload_skip_reason_for(&target), None);
        s.daemon_reload(UnitScope::User).unwrap();
        s.daemon_reload(UnitScope::System).unwrap();
        assert!(s.is_active(UnitScope::User, "a.service").unwrap());
        assert!(!s.is_active(UnitScope::System, "b.service").unwrap());
        assert_eq!(
            s.active_instances(UnitScope::User, "backup@.timer")
                .unwrap(),
            ["backup@daily.timer", "backup@wow.timer"]
        );
        s.try_restart(UnitScope::User, "a.service").unwrap();
        s.try_restart(UnitScope::System, "b.service").unwrap();
        assert_eq!(
            fake.command_lines(),
            [
                "systemctl --user daemon-reload",
                "sudo systemctl daemon-reload",
                "systemctl --user is-active a.service",
                "systemctl is-active b.service",
                "systemctl --user list-units --state=active --plain --no-legend --no-pager \
                 'backup@*.timer'",
                "systemctl --user try-restart a.service",
                "sudo systemctl try-restart b.service",
            ]
        );
    }

    #[test]
    fn no_reloads_under_another_root() {
        let target = target("/mnt");
        let fake = FakeRunner::new();
        let s = Systemctl::new(&fake, &target);
        assert_eq!(
            Systemctl::reload_skip_reason_for(&target).unwrap(),
            "target is not the live system (--root /mnt)"
        );
        assert!(s.daemon_reload(UnitScope::System).is_err());
        assert!(s.is_active(UnitScope::System, "x.service").is_err());
        assert_eq!(fake.command_lines(), Vec::<String>::new());
    }
}
