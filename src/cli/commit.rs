//! With `commit = true` in domus.toml: commit the repo copies that `fetch`, `merge` and
//! `adopt` wrote, and nothing else.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::backend::{BackendError, Cmd, CommandRunner};
use crate::model::TrackedPath;

/// A repo copy a command wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// The tracked file, as messages show it.
    pub tracked: TrackedPath,
    /// The repo copy, absolute.
    pub repo: PathBuf,
}

/// The commit message: `domus <command>: <file>`, or for several files their count, with
/// one file per line in the body.
fn message(command: &str, written: &[Written]) -> (String, Option<String>) {
    match written {
        [one] => (format!("domus {command}: {}", one.tracked), None),
        _ => (
            format!("domus {command}: {} files", written.len()),
            Some(
                written
                    .iter()
                    .map(|w| w.tracked.to_string())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
        ),
    }
}

/// Commits `written` in the repository of the config `dir`: `git add` then `git commit`
/// limited to those paths, so other staged or edited files stay out. Every failure only
/// warns: the files are written either way.
pub fn commit(
    runner: &dyn CommandRunner,
    dir: &Path,
    command: &str,
    written: &[Written],
    out: &mut dyn Write,
) -> Result<()> {
    if written.is_empty() {
        return Ok(());
    }
    if !dir.ancestors().any(|d| d.join(".git").exists()) {
        writeln!(
            out,
            "warning: not committed: the config is not in a git repository (`commit = true` \
             in domus.toml)"
        )?;
        return Ok(());
    }
    let git = || Cmd::new("git").arg("-C").arg(dir);
    let paths = || written.iter().map(|w| w.repo.as_os_str());

    let add = git().args(["add", "--"]).args(paths());
    if let Err(e) = checked(runner.output(&add), &add) {
        return warn(out, &e);
    }
    // Content equal to the last commit, e.g. a file fetched back to it: nothing to commit.
    let staged = git()
        .args(["diff", "--cached", "--quiet", "--"])
        .args(paths());
    if runner.output(&staged).is_ok_and(|o| o.status.success()) {
        return Ok(());
    }
    let (subject, body) = message(command, written);
    let mut cmd = git().args(["commit", "--quiet", "-m"]).arg(&subject);
    if let Some(body) = &body {
        cmd = cmd.arg("-m").arg(body);
    }
    let cmd = cmd.arg("--").args(paths());
    // On the terminal: a hook or commit signing may ask something.
    match runner.interactive(&cmd) {
        Ok(status) if status.success() => writeln!(out, "committed: {subject}")?,
        Ok(status) => warn(
            out,
            &BackendError::command_failed(cmd.to_string(), status, ""),
        )?,
        Err(e) => warn(out, &e)?,
    }
    Ok(())
}

fn checked(
    result: Result<crate::backend::CmdOutput, BackendError>,
    cmd: &Cmd,
) -> Result<(), BackendError> {
    let output = result?;
    if output.status.success() {
        Ok(())
    } else {
        Err(BackendError::command_failed(
            cmd.to_string(),
            output.status,
            &output.stderr,
        ))
    }
}

fn warn(out: &mut dyn Write, e: &BackendError) -> Result<()> {
    writeln!(out, "warning: the files are written but not committed: {e}")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::backend::{FakeRunner, Reply};

    fn written(dir: &Path, rels: &[&str]) -> Vec<Written> {
        rels.iter()
            .map(|rel| Written {
                tracked: TrackedPath::Home(rel.into()),
                repo: dir.join("modules/m/files/home").join(rel),
            })
            .collect()
    }

    fn repo() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join(".git")).unwrap();
        tmp
    }

    fn run(dir: &Path, fake: &FakeRunner, w: &[Written]) -> String {
        let mut out = Vec::new();
        commit(fake, dir, "fetch", w, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn commits_only_the_written_paths() {
        let tmp = repo();
        let d = tmp.path().display();
        // `git diff --cached --quiet` exits 1: there are staged changes.
        let w = written(tmp.path(), &[".config/a"]);
        let diff =
            format!("git -C {d} diff --cached --quiet -- {d}/modules/m/files/home/.config/a");
        let fake = FakeRunner::new().with(diff.clone(), Reply::exit(1, "", ""));
        let out = run(tmp.path(), &fake, &w);
        assert_eq!(out, "committed: domus fetch: ~/.config/a\n");
        let path = format!("{d}/modules/m/files/home/.config/a");
        assert_eq!(
            fake.command_lines(),
            [
                format!("git -C {d} add -- {path}"),
                diff,
                format!("git -C {d} commit --quiet -m 'domus fetch: ~/.config/a' -- {path}"),
            ]
        );
        assert!(fake.invocations()[2].interactive);
    }

    #[test]
    fn several_files_are_listed_in_the_body() {
        let w = written(Path::new("/c"), &[".config/a", ".config/b"]);
        assert_eq!(
            message("merge", &w),
            (
                "domus merge: 2 files".to_owned(),
                Some("~/.config/a\n~/.config/b".to_owned())
            )
        );
    }

    #[test]
    fn nothing_staged_commits_nothing() {
        let tmp = repo();
        let fake = FakeRunner::new();
        let out = run(tmp.path(), &fake, &written(tmp.path(), &[".config/a"]));
        assert_eq!(out, "");
        assert_eq!(fake.command_lines().len(), 2);
    }

    #[test]
    fn failures_only_warn() {
        let tmp = repo();
        let d = tmp.path().display();
        let w = written(tmp.path(), &[".config/a"]);
        let add = format!("git -C {d} add -- {d}/modules/m/files/home/.config/a");
        let fake = FakeRunner::new().with(add, Reply::exit(128, "", "fatal: boom\n"));
        let out = run(tmp.path(), &fake, &w).replace(&*d.to_string(), "[D]");
        insta::assert_snapshot!(out, @r"
        warning: the files are written but not committed: `git -C [D] add -- [D]/modules/m/files/home/.config/a` failed (exit code 128):
        fatal: boom
        ");

        let outside = tempfile::tempdir().unwrap();
        let fake = FakeRunner::new();
        let out = run(outside.path(), &fake, &w);
        assert!(out.contains("not in a git repository"), "{out}");
        assert_eq!(fake.invocations(), []);
    }
}
