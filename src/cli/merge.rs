//! `domus merge`: resolve a file that differs on both sides by editing its repo copy in a
//! merge tool, next to a copy of the live file.
//!
//! domus keeps only hashes, not the content of the last sync, so this is a 2-way merge. The
//! result goes into the repo copy, and the live file becomes the base: the next `apply` sees
//! "only the repo changed" and writes the result, with unit reloads and everything else
//! `apply` does. `merge` itself never writes a live file.

use super::render::Report;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use anyhow::{Context as _, Result, bail};

use super::commit::Written;
use super::fetch::select;
use crate::backend::{Cmd, CommandRunner};
use crate::files::{
    FileContent, FileEntry, Inspection, Privileged, State, Status, read_live, read_repo,
};
use crate::model::{Module, Target, TrackedPath};
use crate::plan::{Inspected, inspect_all};

/// The tool when neither `merge` in domus.toml nor `$DIFFPROG` names one.
const DEFAULT_TOOL: &str = "vimdiff {live} {repo}";

/// The merge tool command line: `merge` from domus.toml, else `$DIFFPROG` (the variable
/// pacdiff reads) followed by the two files, else [`DEFAULT_TOOL`].
pub fn tool_line(configured: Option<&str>, diffprog: Option<&str>) -> String {
    if let Some(line) = configured {
        return line.to_owned();
    }
    diffprog
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map_or_else(
            || DEFAULT_TOOL.to_owned(),
            |d| format!("{d} {{live}} {{repo}}"),
        )
}

/// The command for `line`: split on whitespace (no shell, no quoting), `{live}` and `{repo}`
/// replaced by the two files.
fn tool_command(line: &str, live: &Path, repo: &Path) -> Option<Cmd> {
    let mut words = line.split_whitespace().map(|word| match word {
        "{live}" => live.as_os_str().to_owned(),
        "{repo}" => repo.as_os_str().to_owned(),
        _ => OsString::from(
            word.replace("{live}", &live.to_string_lossy())
                .replace("{repo}", &repo.to_string_lossy()),
        ),
    });
    Some(Cmd::new(words.next()?).args(words))
}

/// What [`merge`] needs.
pub struct MergeInput<'a> {
    /// Enabled modules in resolved order.
    pub modules: &'a [&'a Module],
    /// Where domus operates.
    pub target: &'a Target,
    /// Escalation for reading system files on the live system.
    pub privileged: &'a dyn Privileged,
    /// Only these paths (files, or directories selecting every tracked file below them);
    /// empty = every file in conflict.
    pub paths: &'a [TrackedPath],
    /// The tool command line, from [`tool_line`].
    pub tool: &'a str,
    /// Runs the tool on the terminal.
    pub runner: &'a dyn CommandRunner,
}

/// What [`merge`] did.
#[derive(Debug, Default)]
pub struct Merged {
    /// How many files were offered to the tool.
    pub offered: usize,
    /// The repo copies the tool changed.
    pub written: Vec<Written>,
}

/// Opens the tool on each selected file whose repo copy and live file differ, records the
/// live file as the base of each file whose repo copy changed, and saves the state.
///
/// Without paths, only files in conflict are merged. A failing tool or a live file that
/// changed during the merge stops there, with the state saved for the files before.
pub fn merge(input: &MergeInput<'_>, state: &mut State, r: &mut Report) -> Result<Merged> {
    let Inspected { files, warnings } =
        inspect_all(input.modules, input.target, state, input.privileged)?;
    for w in &warnings {
        r.warning(&w.to_string())?;
    }
    let explicit = !input.paths.is_empty();
    let mut todo = Vec::new();
    for (entry, i) in select(&files, input.paths)? {
        match (&i.repo, &i.live) {
            (Some(_), Some(_)) if i.status == Status::InSync => {}
            (Some(_), Some(_)) if explicit || matches!(i.status, Status::Conflict { .. }) => {
                todo.push((entry, i));
                continue;
            }
            _ => {}
        }
        if explicit {
            r.info(&format!("{}: {}", entry.tracked, nothing_to_merge(i)))?;
        }
    }

    let mut dirty = false;
    let mut result = Ok(());
    let mut written = Vec::new();
    for (entry, i) in &todo {
        match merge_one(input, entry, i, r) {
            Ok(Some(live)) => {
                state.record(&entry.tracked, live.hash());
                dirty = true;
                written.push(Written {
                    tracked: entry.tracked.clone(),
                    repo: entry.repo.clone(),
                });
            }
            Ok(None) => {}
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    if dirty {
        let saved = state.save(input.target).context("cannot save the state");
        if result.is_ok() {
            saved?;
        } else if let Err(e) = saved {
            tracing::error!("{e:#}");
        }
    }
    result.map(|()| Merged {
        offered: todo.len(),
        written,
    })
}

/// Why a selected file is not offered to the tool.
fn nothing_to_merge(i: &Inspection) -> &'static str {
    match (&i.repo, &i.live) {
        (Some(_), None) => "live file missing, nothing to merge (`domus apply` writes it)",
        (None, Some(_)) => "no repo copy, nothing to merge (`domus fetch` copies it)",
        _ => "in sync, nothing to merge",
    }
}

/// Runs the tool on one file. Returns the live content to record as the base when the
/// repo copy changed, `None` when it did not.
fn merge_one(
    input: &MergeInput<'_>,
    entry: &FileEntry,
    i: &Inspection,
    r: &mut Report,
) -> Result<Option<FileContent>> {
    let shown = &entry.tracked;
    let (Some(repo), Some(live)) = (&i.repo, &i.live) else {
        return Ok(None);
    };
    // A copy, so the tool needs no root for system files and cannot change the live file.
    let dir = tempfile::Builder::new()
        .prefix("domus-merge-")
        .tempdir()
        .context("cannot create a temporary folder")?;
    let name = entry.live.file_name().unwrap_or(entry.live.as_os_str());
    let live_copy = dir.path().join(name);
    fs::write(&live_copy, &live.data)
        .and_then(|()| fs::set_permissions(&live_copy, fs::Permissions::from_mode(0o400)))
        .with_context(|| format!("cannot copy the live file of {shown}"))?;
    let Some(cmd) = tool_command(input.tool, &live_copy, &entry.repo) else {
        bail!("the merge tool command is empty: set `merge` in domus.toml");
    };

    r.step(&format!(
        "merging {shown} ({}): edit the repo copy, {}",
        i.status,
        entry.repo.display()
    ))?;
    let status = input.runner.interactive(&cmd).context(
        "cannot run the merge tool: set `merge` in domus.toml, e.g. \
             \"nvim -d {live} {repo}\" or \"meld {live} {repo}\"",
    )?;
    if !status.success() {
        bail!("`{cmd}` failed ({status}); {shown} is not merged");
    }

    let Some(merged) = read_repo(entry)? else {
        bail!("the repo copy of {shown} was deleted during the merge");
    };
    if merged.hash() == repo.hash() {
        r.info(&format!("{shown}: repo copy unchanged, nothing merged"))?;
        return Ok(None);
    }
    let now = read_live(entry, input.target, input.privileged)?;
    if now.as_ref().map(FileContent::hash) != Some(live.hash()) {
        bail!(
            "the live file of {shown} changed during the merge; the repo copy keeps your \
             edits: run `domus merge` on it again"
        );
    }
    let next = if merged == *live {
        "now in sync"
    } else {
        "`domus apply` writes it"
    };
    r.done(&format!("{shown}: merged into the repo, {next}"))?;
    Ok(Some(live.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{FakeRunner, ProcessRunner};
    use crate::plan::enabled_modules;
    use crate::plan::testutil::{NoPrivileged, World, put, track_home};

    #[test]
    fn tool_line_order() {
        assert_eq!(
            tool_line(Some("meld {live} {repo}"), Some("x")),
            "meld {live} {repo}"
        );
        assert_eq!(tool_line(None, Some("vim -d")), "vim -d {live} {repo}");
        assert_eq!(tool_line(None, Some(" ")), DEFAULT_TOOL);
        assert_eq!(tool_line(None, None), DEFAULT_TOOL);
    }

    #[test]
    fn tool_command_replaces_placeholders() {
        let cmd = tool_command(
            "code --wait --diff {live} {repo} --x={repo}",
            Path::new("/tmp/a b"),
            Path::new("/r/c"),
        )
        .unwrap();
        assert_eq!(
            cmd.to_string(),
            "code --wait --diff '/tmp/a b' /r/c --x=/r/c"
        );
        assert!(tool_command("  ", Path::new("/l"), Path::new("/r")).is_none());
    }

    fn x() -> TrackedPath {
        TrackedPath::Home(".config/x".into())
    }

    fn hash(data: &str) -> crate::files::FileHash {
        FileContent::new(data.as_bytes().to_vec(), 0o644).hash()
    }

    /// Module `m` tracks `~/.config/x`: repo "repo\n", live "live\n", base `base`.
    fn diverged(base: Option<&str>) -> World {
        let mut w = World::new();
        track_home(w.module("m"), ".config/x");
        w.repo("m", ".config/x", "repo\n", 0o644);
        w.live(".config/x", "live\n", 0o644);
        if let Some(base) = base {
            let mut s = State::load(&w.target()).unwrap();
            s.record(&x(), hash(base));
            s.save(&w.target()).unwrap();
        }
        w
    }

    fn run(
        w: &World,
        paths: &[TrackedPath],
        tool: &str,
        runner: &dyn CommandRunner,
    ) -> (Result<Merged>, String, Status) {
        let order = w.order();
        let modules = enabled_modules(&w.config, &order).unwrap();
        let target = w.target();
        let mut state = State::load(&target).unwrap();
        let mut out = Vec::new();
        let input = MergeInput {
            modules: &modules,
            target: &target,
            privileged: &NoPrivileged::default(),
            paths,
            tool,
            runner,
        };
        let r = merge(&input, &mut state, &mut Report::new(&mut out, false));
        let saved = State::load(&target).unwrap();
        let inspected = inspect_all(&modules, &target, &saved, &NoPrivileged::default()).unwrap();
        let out = String::from_utf8(out)
            .unwrap()
            .replace(&*w.config.dir.to_string_lossy(), "[CONFIG]");
        (r, out, inspected.files[0].1.status)
    }

    /// A tool that writes `content` into the repo copy, its second argument.
    fn writing_tool(w: &World, content: &str) -> String {
        let script = w.root().join("tool.sh");
        put(
            &script,
            &format!("#!/bin/sh\nprintf '{content}' > \"$2\"\n"),
            0o755,
        );
        format!("{} {{live}} {{repo}}", script.display())
    }

    #[test]
    fn a_merged_repo_copy_waits_for_apply() {
        let w = diverged(Some("base\n"));
        let tool = writing_tool(&w, "live\\nrepo\\n");
        let (r, out, status) = run(&w, &[], &tool, &ProcessRunner);
        let merged = r.unwrap();
        assert_eq!(merged.offered, 1);
        assert_eq!(
            merged.written,
            [Written {
                tracked: x(),
                repo: w.config.dir.join("modules/m/files/home/.config/x")
            }]
        );
        insta::assert_snapshot!(out, @r"
        ==> merging ~/.config/x (conflict): edit the repo copy, [CONFIG]/modules/m/files/home/.config/x
        ✓ ~/.config/x: merged into the repo, `domus apply` writes it
        ");
        assert_eq!(
            fs::read_to_string(w.config.dir.join("modules/m/files/home/.config/x")).unwrap(),
            "live\nrepo\n"
        );
        assert_eq!(status, Status::RepoChanged);
    }

    #[test]
    fn a_merge_that_takes_the_live_side_is_in_sync() {
        let w = diverged(None);
        let tool = writing_tool(&w, "live\\n");
        let (r, out, status) = run(&w, &[], &tool, &ProcessRunner);
        r.unwrap();
        assert!(
            out.ends_with("~/.config/x: merged into the repo, now in sync\n"),
            "{out}"
        );
        assert_eq!(status, Status::InSync);
    }

    #[test]
    fn an_untouched_repo_copy_records_nothing() {
        let w = diverged(Some("base\n"));
        let fake = FakeRunner::new();
        let (r, out, status) = run(&w, &[], "tool {live} {repo}", &fake);
        assert_eq!(r.unwrap().offered, 1);
        assert!(
            out.ends_with("~/.config/x: repo copy unchanged, nothing merged\n"),
            "{out}"
        );
        assert!(matches!(status, Status::Conflict { .. }));
        let calls = fake.invocations();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].interactive);
    }

    #[test]
    fn a_failing_tool_stops() {
        let w = diverged(Some("base\n"));
        let (r, _, status) = run(&w, &[], "false {live} {repo}", &ProcessRunner);
        let err = r.unwrap_err().to_string();
        assert!(err.ends_with("~/.config/x is not merged"), "{err}");
        assert!(matches!(status, Status::Conflict { .. }));
    }

    #[test]
    fn without_paths_only_conflicts() {
        // Live-changed (base = repo) is no conflict: offered only when named.
        let w = diverged(Some("repo\n"));
        let fake = FakeRunner::new();
        let (r, out, _) = run(&w, &[], "tool {live} {repo}", &fake);
        assert_eq!(r.unwrap().offered, 0);
        assert_eq!(out, "");
        assert_eq!(fake.invocations(), []);

        let (r, _, _) = run(&w, &[x()], "tool {live} {repo}", &fake);
        assert_eq!(r.unwrap().offered, 1);
        assert_eq!(fake.invocations().len(), 1);
    }

    #[test]
    fn explains_named_files_with_nothing_to_merge() {
        let w = diverged(None);
        fs::remove_file(w.live_path(".config/x")).unwrap();
        let fake = FakeRunner::new();
        let (r, out, _) = run(&w, &[x()], "tool {live} {repo}", &fake);
        assert_eq!(r.unwrap().offered, 0);
        insta::assert_snapshot!(out, @"~/.config/x: live file missing, nothing to merge (`domus apply` writes it)");
        assert_eq!(fake.invocations(), []);
    }
}
