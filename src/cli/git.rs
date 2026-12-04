//! `domus pull` and `domus push`: move the config between machines with git.
//!
//! Both run git in the config folder, wherever domus was started from, before the config
//! is loaded: a pull may bring the fix for a config that does not load.

use std::path::Path;

use anyhow::{Context as _, Result, bail};

use crate::backend::{Cmd, CommandRunner};

/// `git -C <dir> <args>` on the terminal, so git can show progress and ask for a
/// passphrase or password. A non-zero exit is an error; git has printed why.
fn run(runner: &dyn CommandRunner, dir: &Path, args: &[&str]) -> Result<()> {
    if !dir.ancestors().any(|d| d.join(".git").exists()) {
        bail!(
            "the config {} is not in a git repository: run `git init` there and add a remote",
            dir.display()
        );
    }
    let cmd = Cmd::new("git").arg("-C").arg(dir).args(args);
    let status = runner
        .interactive(&cmd)
        .context("cannot run git: install it, or run git in the config folder yourself")?;
    if !status.success() {
        bail!("`{cmd}` failed ({status})");
    }
    Ok(())
}

/// `git pull --ff-only`: a pull that would need a merge stops, and the merge is left to
/// the user, in git.
pub fn pull(runner: &dyn CommandRunner, dir: &Path) -> Result<()> {
    run(runner, dir, &["pull", "--ff-only"])
}

/// `git push`, with `args` passed through.
pub fn push(runner: &dyn CommandRunner, dir: &Path, args: &[String]) -> Result<()> {
    let mut all = vec!["push"];
    all.extend(args.iter().map(String::as_str));
    run(runner, dir, &all)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::backend::{FakeRunner, Reply};

    fn repo() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join(".git")).unwrap();
        fs::create_dir_all(tmp.path().join("domus")).unwrap();
        tmp
    }

    #[test]
    fn pull_is_fast_forward_only_on_the_terminal() {
        let tmp = repo();
        let dir = tmp.path().join("domus");
        let fake = FakeRunner::new();
        pull(&fake, &dir).unwrap();
        assert_eq!(
            fake.command_lines(),
            [format!("git -C {} pull --ff-only", dir.display())]
        );
        assert!(fake.invocations()[0].interactive);
    }

    #[test]
    fn push_passes_arguments_through() {
        let tmp = repo();
        let fake = FakeRunner::new();
        push(&fake, tmp.path(), &["--force-with-lease".into()]).unwrap();
        assert_eq!(
            fake.command_lines(),
            [format!(
                "git -C {} push --force-with-lease",
                tmp.path().display()
            )]
        );
    }

    #[test]
    fn a_failing_git_is_an_error() {
        let tmp = repo();
        let line = format!("git -C {} pull --ff-only", tmp.path().display());
        let fake = FakeRunner::new().with(line.clone(), Reply::exit(128, "", ""));
        let err = pull(&fake, tmp.path()).unwrap_err().to_string();
        assert_eq!(err, format!("`{line}` failed (exit code 128)"));
        let line = format!("git -C {} push", tmp.path().display());
        let fake = FakeRunner::new().with(line.clone(), Reply::exit(1, "", ""));
        let err = push(&fake, tmp.path(), &[]).unwrap_err().to_string();
        assert_eq!(err, format!("`{line}` failed (exit code 1)"));
    }

    #[test]
    fn a_config_outside_git_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = FakeRunner::new();
        let err = pull(&fake, tmp.path()).unwrap_err().to_string();
        assert!(err.contains("is not in a git repository"), "{err}");
        assert_eq!(fake.invocations(), []);
    }
}
