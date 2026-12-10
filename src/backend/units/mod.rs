//! Unit backends: what a service manager means by a unit and how to drive it (see
//! docs/src/units.md).
//!
//! Two traits, picked per [`UnitScope`]:
//! - [`UnitNaming`] ([`naming`]): pure rules about unit files and names, used while
//!   loading the config, tracking files and rendering (no system access);
//! - [`UnitBackend`] ([`unit_backend`]): queries and actions on the target's manager,
//!   used by `plan` and `apply`.
//!
//! systemd ([`Systemd`], [`Systemctl`]) drives the `system` and `user` scopes, launchd
//! (`Launchd`, `Launchctl`) the `daemon` and `agent` scopes. Nothing outside this module
//! knows which manager a scope belongs to.

mod launchd;
mod systemd;

use std::path::Path;

use launchd::{Launchctl, Launchd};
pub use systemd::{Systemctl, Systemd};

use super::error::BackendError;
use super::runner::CommandRunner;
use crate::model::{Target, TrackedPath, UnitScope, UnitSpec};

/// How a service manager names and lays out units. No system access.
pub trait UnitNaming {
    /// Where unit files of `scope` live on the target (`~/.config/systemd/user`).
    fn unit_dir(&self, scope: UnitScope) -> TrackedPath;

    /// The unit a file below the unit directory defines (`backup.timer`) or belongs to
    /// (`sddm.service.d/override.conf` → `sddm.service`); `None` for anything else, which
    /// is tracked but only triggers the reload.
    fn unit_of(&self, rel: &Path) -> Option<String>;

    /// Whether `unit` is a template (`backup@.timer`): it stands for its instances.
    fn is_template(&self, unit: &str) -> bool;

    /// The template an instance belongs to (`backup@wow.timer` → `backup@.timer`); `None`
    /// for anything else.
    fn template_of(&self, unit: &str) -> Option<String>;

    /// Whether `apply` restarts `unit` (when active) after its files change.
    fn is_restarted(&self, unit: &str) -> bool;

    /// The unit types [`is_restarted`](Self::is_restarted) accepts, for messages
    /// (`service`, `timer`, `path`).
    fn restarted_types(&self) -> &'static [&'static str];

    /// Name of the step that makes the manager see changed unit files, for messages
    /// (`daemon-reload`); `None` when the manager has no such step (launchd reads a job's
    /// file when it loads the job), so there is nothing to show.
    fn reload_name(&self) -> Option<&'static str>;

    /// Name of the restart-if-active operation, for messages (`try-restart`).
    fn restart_name(&self) -> &'static str;

    /// What [`UnitBackend::is_active`] checks, for messages (`active`, `loaded`).
    fn active_name(&self) -> &'static str;
}

/// The naming rules of the manager that owns `scope`.
pub fn naming(scope: UnitScope) -> &'static dyn UnitNaming {
    match scope {
        UnitScope::System | UnitScope::User => &Systemd,
        UnitScope::Daemon | UnitScope::Agent => &Launchd,
    }
}

/// Queries and actions on the target's service manager.
///
/// Every operation that needs a running manager (`reload`, `is_active`,
/// `active_instances`, `restart`) fails on a target where
/// [`reload_skip_reason`](Self::reload_skip_reason) is set; callers report those as
/// skipped instead.
pub trait UnitBackend {
    /// Why `unit` cannot be enabled for this target, if it can't. Callers should report
    /// such units as skipped instead of calling [`is_enabled`](Self::is_enabled) /
    /// [`enable`](Self::enable).
    fn skip_reason(&self, unit: &UnitSpec) -> Option<String>;

    /// Why units of `scope` cannot be reloaded or restarted for this target, if they
    /// can't (no running manager).
    fn reload_skip_reason(&self, scope: UnitScope) -> Option<String>;

    /// Whether `unit` needs no `enable`. A unit whose file does not exist (yet) is reported
    /// as not enabled, since the packages phase may install it.
    fn is_enabled(&self, unit: &UnitSpec) -> Result<bool, BackendError>;

    /// Enables (and on the live system starts) `unit`, attached to the terminal.
    fn enable(&self, unit: &UnitSpec) -> Result<(), BackendError>;

    /// Makes the manager of `scope` see changed unit files, attached to the terminal (a
    /// no-op for a manager without such a step, see [`UnitNaming::reload_name`]).
    fn reload(&self, scope: UnitScope) -> Result<(), BackendError>;

    /// Whether [`restart`](Self::restart) applies to `unit`: it is running (systemd) or
    /// loaded (launchd), see [`UnitNaming::active_name`].
    fn is_active(&self, scope: UnitScope, unit: &str) -> Result<bool, BackendError>;

    /// The running instances of `template` (see [`UnitNaming::is_template`]).
    fn active_instances(
        &self,
        scope: UnitScope,
        template: &str,
    ) -> Result<Vec<String>, BackendError>;

    /// Restarts `unit` if it is running, attached to the terminal.
    fn restart(&self, scope: UnitScope, unit: &str) -> Result<(), BackendError>;
}

/// The backend for the manager that owns `scope`, operating on `target`.
pub fn unit_backend<'a>(
    scope: UnitScope,
    runner: &'a dyn CommandRunner,
    target: &'a Target,
) -> Box<dyn UnitBackend + 'a> {
    match scope {
        UnitScope::System | UnitScope::User => Box::new(Systemctl::new(runner, target)),
        UnitScope::Daemon | UnitScope::Agent => Box::new(Launchctl::new(runner, target)),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::backend::testutil::FakeRunner;

    #[test]
    fn scopes_map_to_systemd() {
        assert_eq!(
            naming(UnitScope::System).unit_dir(UnitScope::System),
            TrackedPath::Root("etc/systemd/system".into())
        );
        assert_eq!(
            naming(UnitScope::User).unit_dir(UnitScope::User),
            TrackedPath::Home(".config/systemd/user".into())
        );
        let target = Target {
            root: PathBuf::from("/"),
            home: PathBuf::from("/home/u"),
            sudo: "sudo".into(),
            ..Target::default()
        };
        let fake = FakeRunner::new();
        for scope in [UnitScope::System, UnitScope::User] {
            unit_backend(scope, &fake, &target).reload(scope).unwrap();
        }
        assert_eq!(
            fake.command_lines(),
            [
                "sudo systemctl daemon-reload",
                "systemctl --user daemon-reload"
            ]
        );
    }
}
