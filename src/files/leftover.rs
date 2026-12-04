//! Leftovers: files domus synced once that no enabled module tracks anymore (the module
//! was disabled or deleted, or the `track` entry removed). See docs/src/files.md, "Leftovers".

use super::expand::kind_of;
use super::privileged::escalation_for;
use super::{Privileged, Result, State, live_path};
use crate::model::{Module, Target, TrackedPath};

/// State records outside every enabled module's tracked paths, split by whether the live
/// file is still there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Leftovers {
    /// The live file exists: reported until it is deleted or forgotten.
    pub present: Vec<TrackedPath>,
    /// The live file is gone: the record is dropped by the next `apply`.
    pub gone: Vec<TrackedPath>,
}

/// Finds the leftovers among the records of `state`. A record is still claimed when it
/// lies within a `track` entry (`generated` paths included: they are under a tracked
/// directory on purpose) or is a unit file of one of `modules`.
pub fn find_leftovers(
    modules: &[&Module],
    target: &Target,
    state: &State,
    privileged: &dyn Privileged,
) -> Result<Leftovers> {
    let mut out = Leftovers::default();
    for tracked in state.paths() {
        if claimed(modules, &tracked) {
            continue;
        }
        let live = live_path(target, &tracked)?;
        if kind_of(&live, escalation_for(target, &live, privileged))?.is_some() {
            out.present.push(tracked);
        } else {
            out.gone.push(tracked);
        }
    }
    Ok(out)
}

/// Whether `tracked` belongs to one of `modules`.
pub fn claimed(modules: &[&Module], tracked: &TrackedPath) -> bool {
    modules.iter().any(|m| {
        m.track.iter().any(|t| tracked.is_within(t))
            || m.unit_files.iter().any(|u| u.tracked() == *tracked)
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::files::FileContent;
    use crate::files::testutil::{FakePrivileged, put, target};
    use crate::model::{ModuleName, UnitFile, UnitScope};

    fn home(p: &str) -> TrackedPath {
        TrackedPath::Home(p.into())
    }

    fn module(track: &[&str]) -> Module {
        Module {
            name: ModuleName("m".into()),
            dir: "/cfg/modules/m".into(),
            description: "test".into(),
            disabled: false,
            platforms: None,
            machines: None,
            declared: crate::model::Declared::default(),
            requires: Vec::new(),
            after: Vec::new(),
            packages: Vec::new(),
            track: track.iter().map(|p| home(p)).collect(),
            generated: Vec::new(),
            units: Vec::new(),
            unit_files: vec![UnitFile {
                scope: UnitScope::User,
                rel: "a.service".into(),
            }],
            steps: std::collections::BTreeMap::new(),
        }
    }

    fn state(paths: &[TrackedPath]) -> State {
        let mut s = State::default();
        for p in paths {
            s.record(p, FileContent::new(b"x".to_vec(), 0o644).hash());
        }
        s
    }

    #[test]
    fn unclaimed_records_split_by_live_presence() {
        let tmp = tempfile::tempdir().unwrap();
        let t = target(tmp.path());
        let live = |rel: &str| tmp.path().join("home/test").join(rel);
        put(&live(".config/kept/a"), "x", 0o644);
        put(&live(".config/old/a"), "x", 0o644);
        put(&live(".config/systemd/user/b.service"), "x", 0o644);
        let st = state(&[
            home(".config/kept/a"),
            home(".config/old/a"),
            home(".config/old/b"),
            home(".config/systemd/user/a.service"),
            home(".config/systemd/user/b.service"),
        ]);
        let m = module(&[".config/kept"]);
        let found = find_leftovers(&[&m], &t, &st, &FakePrivileged::default()).unwrap();
        assert_eq!(
            found,
            Leftovers {
                present: vec![
                    home(".config/old/a"),
                    home(".config/systemd/user/b.service"),
                ],
                gone: vec![home(".config/old/b")],
            }
        );
    }

    #[test]
    fn no_modules_means_every_record_is_a_leftover() {
        let t = target(Path::new("/nonexistent-root"));
        let st = state(&[home("a")]);
        let found = find_leftovers(&[], &t, &st, &FakePrivileged::default()).unwrap();
        assert_eq!(found.gone, [home("a")]);
    }
}
