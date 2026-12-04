//! `domus forget`: drop leftover files from the state, leaving the live files alone, or
//! with `--delete` deleting the ones still as domus last synced them.

use super::render::Report;

use anyhow::{Context as _, Result, bail};

use crate::files::{Privileged, State, claimed, live_path, read_live_path, remove_live};
use crate::model::{Module, Target, TrackedPath};

/// What `forget` works on.
pub struct ForgetInput<'a> {
    /// The enabled modules: their records are not leftovers.
    pub modules: &'a [&'a Module],
    /// Where the live files are.
    pub target: &'a Target,
    /// Sudo access for system files.
    pub privileged: &'a dyn Privileged,
    /// The leftover files or directories to forget.
    pub paths: &'a [TrackedPath],
    /// Also delete the live files.
    pub delete: bool,
}

/// Drops from `state` every record within one of the paths that no enabled module
/// tracks, printing one line per record. With `delete`, the live file goes too. Returns
/// how many records were dropped, and how many of their live files deleted.
///
/// Refuses before dropping or deleting anything when a path selects no leftover, or
/// (with `delete`) when a selected live file is not the one domus last synced.
pub fn forget(
    input: &ForgetInput,
    state: &mut State,
    report: &mut Report,
) -> Result<(usize, usize)> {
    let leftovers: Vec<TrackedPath> = state
        .paths()
        .into_iter()
        .filter(|r| !claimed(input.modules, r))
        .collect();
    for p in input.paths {
        if !leftovers.iter().any(|r| r.is_within(p)) {
            bail!("{p} is not a leftover file: `domus status` lists them");
        }
    }
    // Every check runs before anything is dropped or deleted.
    let selected = leftovers
        .iter()
        .filter(|r| input.paths.iter().any(|p| r.is_within(p)))
        .map(|r| Ok((r, input.delete && unchanged_live(input, state, r)?)))
        .collect::<Result<Vec<_>>>()?;
    for (r, delete) in &selected {
        let verb = if *delete { "deleting" } else { "forgetting" };
        report.step(&format!("{verb} {r}"))?;
        if *delete {
            let live = live_path(input.target, r)?;
            remove_live(&live, input.target, input.privileged)
                .with_context(|| format!("cannot delete {r}"))?;
        }
        state.forget(r);
    }
    let deleted = selected.iter().filter(|(_, delete)| *delete).count();
    Ok((selected.len(), deleted))
}

/// Whether the live file of the leftover `r` exists. Errors when it does but is not the
/// file domus last synced (content, mode or kind changed), so it is never deleted.
fn unchanged_live(input: &ForgetInput, state: &State, r: &TrackedPath) -> Result<bool> {
    let changed = || {
        anyhow::anyhow!(
            "{r} changed since domus last synced it: delete it by hand, or `domus forget` it \
             without --delete"
        )
    };
    let live = live_path(input.target, r)?;
    let content = match read_live_path(&live, input.target, input.privileged) {
        Ok(content) => content,
        Err(crate::files::FilesError::NotRegularFile { .. }) => return Err(changed()),
        Err(e) => return Err(e).with_context(|| format!("cannot read {r}")),
    };
    match content {
        None => Ok(false),
        Some(c) if state.base(r) == Some(&c.hash()) => Ok(true),
        Some(_) => Err(changed()),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::files::FileContent;
    use crate::model::{Declared, ModuleName};
    use crate::plan::testutil::{NoPrivileged, put};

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
            machines: None,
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

    /// Records every path with base content `x`, mode 644.
    fn state(paths: &[&str]) -> State {
        let mut s = State::default();
        for p in paths {
            s.record(&home(p), FileContent::new(b"x".to_vec(), 0o644).hash());
        }
        s
    }

    fn run(
        m: &Module,
        root: &std::path::Path,
        paths: &[TrackedPath],
        delete: bool,
        st: &mut State,
    ) -> Result<String> {
        let mut out = Vec::new();
        forget(
            &ForgetInput {
                modules: &[m],
                target: &Target {
                    root: root.to_path_buf(),
                    home: "/home/test".into(),
                    sudo: "sudo".into(),
                },
                privileged: &NoPrivileged::default(),
                paths,
                delete,
            },
            st,
            &mut Report::new(&mut out, false),
        )?;
        Ok(String::from_utf8(out).unwrap())
    }

    #[test]
    fn a_directory_selects_its_leftovers_only() {
        let tmp = tempfile::tempdir().unwrap();
        let m = tracking("app/kept");
        let mut st = state(&["app/kept", "app/old/a", "app/old/b", "other"]);
        let out = run(&m, tmp.path(), &[home("app")], false, &mut st).unwrap();
        assert_eq!(
            out,
            "==> forgetting ~/app/old/a\n==> forgetting ~/app/old/b\n"
        );
        assert_eq!(st.paths(), [home("app/kept"), home("other")]);
    }

    #[test]
    fn a_tracked_or_unknown_path_is_refused_before_anything_is_dropped() {
        let tmp = tempfile::tempdir().unwrap();
        let m = tracking("kept");
        let mut st = state(&["kept", "old"]);
        for bad in ["kept", "never-synced"] {
            let err = run(&m, tmp.path(), &[home("old"), home(bad)], false, &mut st).unwrap_err();
            assert_eq!(
                err.to_string(),
                format!("~/{bad} is not a leftover file: `domus status` lists them")
            );
            assert_eq!(st.paths(), [home("kept"), home("old")]);
        }
    }

    #[test]
    fn delete_removes_unchanged_files_and_forgets_gone_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let live = |rel: &str| tmp.path().join("home/test").join(rel);
        put(&live("old/a"), "x", 0o644);
        put(&live("kept"), "x", 0o644);
        let m = tracking("kept");
        let mut st = state(&["kept", "old/a", "old/gone"]);
        let out = run(&m, tmp.path(), &[home("old")], true, &mut st).unwrap();
        assert_eq!(out, "==> deleting ~/old/a\n==> forgetting ~/old/gone\n");
        assert!(!live("old/a").exists());
        assert!(live("kept").exists());
        assert_eq!(st.paths(), [home("kept")]);
    }

    #[test]
    fn delete_refuses_a_changed_file_before_touching_anything() {
        let m = tracking("kept");
        // `None`: a directory took the file's place.
        for (name, b) in [
            ("content", Some(("y", 0o644))),
            ("mode", Some(("x", 0o600))),
            ("kind", None),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let live = |rel: &str| tmp.path().join("home/test").join(rel);
            put(&live("a"), "x", 0o644);
            match b {
                Some((data, mode)) => put(&live("b"), data, mode),
                None => fs::create_dir_all(live("b")).unwrap(),
            }
            let mut st = state(&["a", "b"]);
            let err = run(&m, tmp.path(), &[home("a"), home("b")], true, &mut st).unwrap_err();
            assert_eq!(
                err.to_string(),
                "~/b changed since domus last synced it: delete it by hand, or `domus forget` \
                 it without --delete",
                "{name}"
            );
            assert!(live("a").exists(), "{name}");
            assert_eq!(st.paths(), [home("a"), home("b")], "{name}");
        }
    }
}
