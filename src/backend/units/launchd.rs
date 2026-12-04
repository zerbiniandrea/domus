//! launchd: where its job files live and how they are named. Driving launchd
//! (`launchctl`) is not implemented yet: domus stops on platforms other than arch before
//! planning, so [`NoLaunchctl`] is never reached in practice.

use std::path::Path;

use super::{UnitBackend, UnitNaming};
use crate::backend::error::BackendError;
use crate::model::{TrackedPath, UnitScope, UnitSpec};

/// launchd's [`UnitNaming`]: `/Library/LaunchDaemons` and `~/Library/LaunchAgents`, one
/// `<label>.plist` per job, no templates or drop-ins.
#[derive(Debug, Clone, Copy)]
pub(super) struct Launchd;

impl UnitNaming for Launchd {
    fn unit_dir(&self, scope: UnitScope) -> TrackedPath {
        match scope {
            UnitScope::Daemon => TrackedPath::Root("Library/LaunchDaemons".into()),
            UnitScope::Agent => TrackedPath::Home("Library/LaunchAgents".into()),
            UnitScope::System | UnitScope::User => {
                unreachable!("{scope} units belong to systemd")
            }
        }
    }

    fn unit_of(&self, rel: &Path) -> Option<String> {
        let mut parts = rel.components();
        let name = parts.next()?.as_os_str().to_str()?;
        if parts.next().is_some() {
            return None;
        }
        let label = name.strip_suffix(".plist")?;
        (!label.is_empty()).then(|| label.to_owned())
    }

    fn is_template(&self, _unit: &str) -> bool {
        false
    }

    fn template_of(&self, _unit: &str) -> Option<String> {
        None
    }

    fn is_restarted(&self, _unit: &str) -> bool {
        true
    }

    fn restarted_types(&self) -> &'static [&'static str] {
        &[]
    }

    fn reload_name(&self) -> &'static str {
        "reload"
    }

    fn restart_name(&self) -> &'static str {
        "restart"
    }
}

/// The [`UnitBackend`] for launchd scopes until there is a real one: every query and
/// action fails with [`BackendError::NoUnitBackend`].
pub(super) struct NoLaunchctl;

impl NoLaunchctl {
    fn err<T>() -> Result<T, BackendError> {
        Err(BackendError::NoUnitBackend("launchd"))
    }
}

impl UnitBackend for NoLaunchctl {
    fn skip_reason(&self, _unit: &UnitSpec) -> Option<String> {
        None
    }

    fn reload_skip_reason(&self, _scope: UnitScope) -> Option<String> {
        None
    }

    fn is_enabled(&self, _unit: &UnitSpec) -> Result<bool, BackendError> {
        Self::err()
    }

    fn enable(&self, _unit: &UnitSpec) -> Result<(), BackendError> {
        Self::err()
    }

    fn reload(&self, _scope: UnitScope) -> Result<(), BackendError> {
        Self::err()
    }

    fn is_active(&self, _scope: UnitScope, _unit: &str) -> Result<bool, BackendError> {
        Self::err()
    }

    fn active_instances(
        &self,
        _scope: UnitScope,
        _template: &str,
    ) -> Result<Vec<String>, BackendError> {
        Self::err()
    }

    fn restart(&self, _scope: UnitScope, _unit: &str) -> Result<(), BackendError> {
        Self::err()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_labels() {
        assert_eq!(
            Launchd.unit_of(Path::new("com.me.backup.plist")).as_deref(),
            Some("com.me.backup")
        );
        assert_eq!(Launchd.unit_of(Path::new(".plist")), None);
        assert_eq!(Launchd.unit_of(Path::new("notes.txt")), None);
        assert_eq!(Launchd.unit_of(Path::new("a/b.plist")), None);
        assert_eq!(
            Launchd.unit_dir(UnitScope::Agent),
            TrackedPath::Home("Library/LaunchAgents".into())
        );
    }
}
