//! `domus fetch`: copy live-changed files back into the repo.

use super::render::Report;
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, bail};

use super::commit::Written;
use crate::files::{
    FileEntry, Inspection, Privileged, State, Status, tracked_from_live, with_tokens, write_repo,
};
use crate::model::{Config, Module, Target, TrackedPath};
use crate::plan::{Inspected, inspect_all};

/// Maps a path given on the command line to a tracked path.
///
/// Accepted forms: `~/…` (the user's home), absolute paths, and relative paths (resolved
/// against `cwd`). Absolute paths are interpreted *inside* the target root, exactly like
/// `track` entries: with `--root /mnt`, `/etc/x` means `/mnt/etc/x`, and a shell-expanded
/// `~/x` (`/home/me/x`) maps to `~/x`. A path through the live location of a `track` or
/// `generated` entry with tokens gets the entry's `{token}` parts back.
pub fn tracked_from_arg(
    config: &Config,
    target: &Target,
    arg: &Path,
    cwd: &Path,
) -> Result<TrackedPath> {
    let shown = arg.display();
    let in_target = match arg.strip_prefix("~") {
        Ok(rest) => target.home.join(rest),
        Err(_) if arg.is_absolute() => arg.to_path_buf(),
        Err(_) => cwd.join(arg),
    };
    let normalized = normalize(&in_target).with_context(|| format!("invalid path `{shown}`"))?;
    let rel = normalized
        .strip_prefix("/")
        .with_context(|| format!("invalid path `{shown}`"))?;
    if rel.as_os_str().is_empty() {
        bail!("invalid path `{shown}`: the root directory cannot be tracked");
    }
    let live = target.root.join(rel);
    let tracked =
        tracked_from_live(target, &live).with_context(|| format!("invalid path `{shown}`"))?;
    let entries = config
        .modules
        .values()
        .flat_map(|m| m.track.iter().chain(&m.generated));
    Ok(with_tokens(&target.tokens, entries, tracked))
}

/// Lexically removes `.` and resolves `..` (no symlink resolution).
fn normalize(path: &Path) -> Result<PathBuf> {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    bail!("`..` goes above the root");
                }
            }
            Component::Normal(n) => out.push(n),
            Component::Prefix(_) => bail!("unsupported path prefix"),
        }
    }
    Ok(out)
}

/// The files in `files` under `paths` (files, or directories selecting every tracked file
/// below them); all of them when `paths` is empty. A path that matches no file is an error.
pub(crate) fn select<'a>(
    files: &'a [(FileEntry, Inspection)],
    paths: &[TrackedPath],
) -> Result<Vec<&'a (FileEntry, Inspection)>> {
    for p in paths {
        if !files.iter().any(|(e, _)| e.tracked.is_within(p)) {
            bail!("{p} is not tracked by any enabled module");
        }
    }
    Ok(files
        .iter()
        .filter(|(e, _)| paths.is_empty() || paths.iter().any(|p| e.tracked.is_within(p)))
        .collect())
}

/// What [`fetch`] needs.
pub struct FetchInput<'a> {
    /// Enabled modules in resolved order.
    pub modules: &'a [&'a Module],
    /// Where domus operates.
    pub target: &'a Target,
    /// Escalation for reading system files on the live system.
    pub privileged: &'a dyn Privileged,
    /// Only these paths (files, or directories selecting every tracked file below them);
    /// empty = every tracked file.
    pub paths: &'a [TrackedPath],
    /// Conflicts: copy live over repo instead of refusing.
    pub force: bool,
}

/// Copies live-changed files (and, with `force`, conflicting ones) to the repo, records
/// their new bases in `state` and saves it. Returns the repo copies written.
///
/// Refuses (before writing anything) when a selected file is in conflict and `force` is
/// off, and when a given path matches no tracked file.
pub fn fetch(input: &FetchInput<'_>, state: &mut State, r: &mut Report) -> Result<Vec<Written>> {
    let inspected = inspect_all(input.modules, input.target, state, input.privileged)?;
    fetch_inspected(input, inspected, state, r)
}

/// [`fetch`] over files already inspected. Each file is re-checked right before it is
/// written: if either side no longer has the hash it was classified with, fetching stops
/// there with an error (the state is saved with what was fetched so far).
pub fn fetch_inspected(
    input: &FetchInput<'_>,
    inspected: Inspected,
    state: &mut State,
    r: &mut Report,
) -> Result<Vec<Written>> {
    let Inspected { files, warnings } = inspected;
    for w in &warnings {
        r.warning(&w.to_string())?;
    }
    let selected = select(&files, input.paths)?;

    let conflicts: Vec<_> = selected
        .iter()
        .filter_map(|(e, i)| match i.status {
            Status::Conflict { reason } => Some((e, reason)),
            _ => None,
        })
        .collect();
    if !conflicts.is_empty() && !input.force {
        let mut msg = format!(
            "refusing to fetch: {} conflicting file(s) (use --force to copy live over repo):",
            conflicts.len()
        );
        for (e, reason) in conflicts {
            let _ = write!(msg, "\n  {}: {reason}", e.tracked);
        }
        bail!(msg);
    }

    let mut dirty = false;
    let mut fetched = Vec::new();
    let mut result = Ok(());
    for (entry, i) in selected {
        let explicit = !input.paths.is_empty();
        match i.status {
            Status::InSync => {
                if let Some(hash) = i.base_to_record() {
                    state.record(&entry.tracked, hash);
                    dirty = true;
                }
                continue;
            }
            Status::RepoChanged => {
                if explicit {
                    r.info(&format!(
                        "{}: only the repo changed, nothing to fetch (run `domus apply`)",
                        entry.tracked
                    ))?;
                }
                continue;
            }
            Status::LiveChanged | Status::Conflict { .. } => {}
        }
        let Some(live) = &i.live else {
            r.info(&format!(
                "{}: live file is missing, nothing to fetch",
                entry.tracked
            ))?;
            continue;
        };
        let forced = if matches!(i.status, Status::Conflict { .. }) {
            " (forced over conflict)"
        } else {
            ""
        };
        let changed = i
            .changed_side(entry, input.target, input.privileged)
            .with_context(|| format!("cannot re-check {}", entry.tracked))
            .and_then(|side| match side {
                Some(side) => Err(anyhow::anyhow!(
                    "{} changed since it was inspected ({side} side); run `domus fetch` again",
                    entry.tracked
                )),
                None => Ok(()),
            });
        if let Err(e) = changed {
            result = Err(e);
            break;
        }
        r.step(&format!("fetching {}{forced}", entry.tracked))?;
        match write_repo(entry, live).with_context(|| format!("cannot fetch {}", entry.tracked)) {
            Ok(hash) => {
                state.record(&entry.tracked, hash);
                dirty = true;
                fetched.push(Written {
                    tracked: entry.tracked.clone(),
                    repo: entry.repo.clone(),
                });
            }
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
    result.map(|()| fetched)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::files::FileContent;
    use crate::plan::enabled_modules;
    use crate::plan::testutil::{NoPrivileged, World, put, track_home};

    fn t(root: &str) -> Target {
        Target {
            root: root.into(),
            home: "/home/me".into(),
            sudo: "sudo".into(),
            ..Target::default()
        }
    }

    fn home(rel: &str) -> TrackedPath {
        TrackedPath::Home(rel.into())
    }

    #[test]
    fn path_forms() {
        let cwd = Path::new("/home/me/.config");
        let config = World::new().config;
        for root in ["/", "/mnt"] {
            let target = t(root);
            let map = |p: &str| tracked_from_arg(&config, &target, Path::new(p), cwd).unwrap();
            assert_eq!(map("~/.config/x"), home(".config/x"));
            assert_eq!(map("/home/me/.config/x"), home(".config/x"));
            assert_eq!(map("kitty/kitty.conf"), home(".config/kitty/kitty.conf"));
            assert_eq!(map("./a/../b"), home(".config/b"));
            assert_eq!(map("/etc/x"), TrackedPath::Root("etc/x".into()));
        }
        let target = t("/");
        assert!(tracked_from_arg(&config, &target, Path::new("/"), cwd).is_err());
        assert!(tracked_from_arg(&config, &target, Path::new("/../.."), cwd).is_err());
    }

    #[test]
    fn paths_through_a_token() {
        let mut w = World::new();
        w.module("ff").track.push(home(".mozilla/{profile}/chrome"));
        let mut target = t("/");
        target.tokens.insert(
            "profile",
            crate::model::TokenValue::Found("abc.default".into()),
        );
        let cwd = Path::new("/home/me");
        let map = |p: &str| tracked_from_arg(&w.config, &target, Path::new(p), cwd).unwrap();
        assert_eq!(
            map("~/.mozilla/abc.default/chrome/userChrome.css"),
            home(".mozilla/{profile}/chrome/userChrome.css")
        );
        assert_eq!(
            map("~/.mozilla/{profile}/chrome"),
            home(".mozilla/{profile}/chrome")
        );
        assert_eq!(map("~/.mozilla/other"), home(".mozilla/other"));
    }

    fn run(w: &World, paths: &[TrackedPath], force: bool) -> (Result<Vec<Written>>, String) {
        let order = w.order();
        let modules = enabled_modules(&w.config, &order).unwrap();
        let target = w.target();
        let mut state = State::load(&target).unwrap();
        let mut out = Vec::new();
        let r = fetch(
            &FetchInput {
                modules: &modules,
                target: &target,
                privileged: &NoPrivileged::default(),
                paths,
                force,
            },
            &mut state,
            &mut Report::new(&mut out, false),
        );
        (r, String::from_utf8(out).unwrap())
    }

    fn base(w: &World, data: &str) {
        let target = w.target();
        let mut s = State::load(&target).unwrap();
        for rel in [".config/app/a", ".config/app/b"] {
            s.record(
                &home(rel),
                FileContent::new(data.as_bytes().to_vec(), 0o644).hash(),
            );
        }
        s.save(&target).unwrap();
    }

    #[test]
    fn fetches_live_changed_only_selected() {
        let mut w = World::new();
        track_home(w.module("m"), ".config/app");
        let ra = w.repo("m", ".config/app/a", "old\n", 0o644);
        let rb = w.repo("m", ".config/app/b", "old\n", 0o644);
        w.live(".config/app/a", "new a\n", 0o644);
        w.live(".config/app/b", "new b\n", 0o644);
        base(&w, "old\n");

        let (r, out) = run(&w, &[home(".config/app/a")], false);
        assert_eq!(r.unwrap().len(), 1, "{out}");
        assert_eq!(fs::read_to_string(&ra).unwrap(), "new a\n");
        assert_eq!(fs::read_to_string(&rb).unwrap(), "old\n");
        let s = State::load(&w.target()).unwrap();
        assert_eq!(
            s.base(&home(".config/app/a")),
            Some(&FileContent::new(b"new a\n".to_vec(), 0o644).hash())
        );

        let (r, _) = run(&w, &[], false);
        assert_eq!(r.unwrap().len(), 1);
        assert_eq!(fs::read_to_string(&rb).unwrap(), "new b\n");
    }

    #[test]
    fn untracked_path_is_an_error() {
        let mut w = World::new();
        track_home(w.module("m"), ".config/app");
        w.repo("m", ".config/app/a", "x\n", 0o644);
        let (r, _) = run(&w, &[home(".config/other")], false);
        assert!(r.unwrap_err().to_string().contains("not tracked"));
    }

    #[test]
    fn conflicts_refused_unless_forced() {
        let mut w = World::new();
        track_home(w.module("m"), ".config/app");
        let ra = w.repo("m", ".config/app/a", "repo\n", 0o644);
        w.live(".config/app/a", "live\n", 0o644);
        let (r, _) = run(&w, &[], false);
        let err = r.unwrap_err().to_string();
        assert!(err.contains("~/.config/app/a: first sync"), "{err}");
        assert_eq!(fs::read_to_string(&ra).unwrap(), "repo\n");

        let (r, out) = run(&w, &[], true);
        assert_eq!(r.unwrap().len(), 1);
        assert!(out.contains("forced"));
        assert_eq!(fs::read_to_string(&ra).unwrap(), "live\n");
    }

    /// Inspects, runs `edit`, then fetches what was inspected.
    fn run_stale(w: &World, edit: impl FnOnce()) -> (Result<Vec<Written>>, String) {
        let order = w.order();
        let modules = enabled_modules(&w.config, &order).unwrap();
        let target = w.target();
        let mut state = State::load(&target).unwrap();
        let privileged = NoPrivileged::default();
        let inspected = inspect_all(&modules, &target, &state, &privileged).unwrap();
        edit();
        let mut out = Vec::new();
        let r = fetch_inspected(
            &FetchInput {
                modules: &modules,
                target: &target,
                privileged: &privileged,
                paths: &[],
                force: false,
            },
            inspected,
            &mut state,
            &mut Report::new(&mut out, false),
        );
        (r, String::from_utf8(out).unwrap())
    }

    fn stale_world() -> (World, PathBuf, PathBuf) {
        let mut w = World::new();
        track_home(w.module("m"), ".config/app");
        let ra = w.repo("m", ".config/app/a", "old\n", 0o644);
        let rb = w.repo("m", ".config/app/b", "old\n", 0o644);
        w.live(".config/app/a", "new a\n", 0o644);
        w.live(".config/app/b", "new b\n", 0o644);
        base(&w, "old\n");
        (w, ra, rb)
    }

    #[test]
    fn live_edit_after_inspection_stops_before_fetching_it() {
        let (w, ra, rb) = stale_world();
        let (r, _) = run_stale(&w, || {
            w.live(".config/app/b", "newer b\n", 0o644);
        });
        assert_eq!(
            r.unwrap_err().to_string(),
            "~/.config/app/b changed since it was inspected (live side); run `domus fetch` again"
        );
        assert_eq!(fs::read_to_string(&ra).unwrap(), "new a\n");
        assert_eq!(fs::read_to_string(&rb).unwrap(), "old\n");
        // `a` was fetched before the error and its base saved.
        let s = State::load(&w.target()).unwrap();
        assert_eq!(
            s.base(&home(".config/app/a")),
            Some(&FileContent::new(b"new a\n".to_vec(), 0o644).hash())
        );
    }

    #[test]
    fn repo_edit_after_inspection_stops_before_fetching_it() {
        let (w, ra, _) = stale_world();
        let (r, _) = run_stale(&w, || {
            put(&ra, "edited in repo\n", 0o644);
        });
        let err = r.unwrap_err().to_string();
        assert!(err.contains("~/.config/app/a changed since it was inspected (repo side)"));
        assert_eq!(fs::read_to_string(&ra).unwrap(), "edited in repo\n");
    }
}
