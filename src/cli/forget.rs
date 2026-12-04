//! `domus forget`: drop leftover files from the state, leaving the live files alone.

use std::io::Write;

use anyhow::{Context as _, Result, bail};

use crate::files::{State, claimed};
use crate::model::{Module, TrackedPath};

/// Drops from `state` every record within one of `paths` that no module of `modules`
/// tracks, printing one line per record. Returns how many were dropped.
///
/// Refuses (before dropping anything) when a path selects no leftover.
pub fn forget(
    modules: &[&Module],
    paths: &[TrackedPath],
    state: &mut State,
    out: &mut dyn Write,
) -> Result<usize> {
    let leftovers: Vec<TrackedPath> = state
        .paths()
        .into_iter()
        .filter(|r| !claimed(modules, r))
        .collect();
    for p in paths {
        if !leftovers.iter().any(|r| r.is_within(p)) {
            bail!("{p} is not a leftover file: `domus status` lists them");
        }
    }
    let selected: Vec<&TrackedPath> = leftovers
        .iter()
        .filter(|r| paths.iter().any(|p| r.is_within(p)))
        .collect();
    for r in &selected {
        state.forget(r);
        writeln!(out, "forgot {r}").context("cannot write output")?;
    }
    Ok(selected.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::FileContent;
    use crate::model::{Declared, ModuleName};

    fn home(p: &str) -> TrackedPath {
        TrackedPath::Home(p.into())
    }

    fn tracking(path: &str) -> Module {
        Module {
            name: ModuleName("m".into()),
            dir: "/cfg/modules/m".into(),
            description: "test".into(),
            disabled: false,
            platforms: None,
            declared: Declared::default(),
            requires: Vec::new(),
            after: Vec::new(),
            packages: Vec::new(),
            track: vec![home(path)],
            generated: Vec::new(),
            units: Vec::new(),
            unit_files: Vec::new(),
            steps: std::collections::BTreeMap::new(),
        }
    }

    fn state(paths: &[&str]) -> State {
        let mut s = State::default();
        for p in paths {
            s.record(&home(p), FileContent::new(b"x".to_vec(), 0o644).hash());
        }
        s
    }

    #[test]
    fn a_directory_selects_its_leftovers_only() {
        let m = tracking("app/kept");
        let mut st = state(&["app/kept", "app/old/a", "app/old/b", "other"]);
        let mut out = Vec::new();
        let n = forget(&[&m], &[home("app")], &mut st, &mut out).unwrap();
        assert_eq!(n, 2);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "forgot ~/app/old/a\nforgot ~/app/old/b\n"
        );
        assert_eq!(st.paths(), [home("app/kept"), home("other")]);
    }

    #[test]
    fn a_tracked_or_unknown_path_is_refused_before_anything_is_dropped() {
        let m = tracking("kept");
        let mut st = state(&["kept", "old"]);
        for bad in ["kept", "never-synced"] {
            let err =
                forget(&[&m], &[home("old"), home(bad)], &mut st, &mut Vec::new()).unwrap_err();
            assert_eq!(
                err.to_string(),
                format!("~/{bad} is not a leftover file: `domus status` lists them")
            );
            assert_eq!(st.len(), 2);
        }
    }
}
