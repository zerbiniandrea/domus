//! `domus adopt`: replace live symlinks (e.g. a GNU stow farm) under tracked paths with
//! real files, then sync the result with the repo like a first `fetch`.

use super::render::{Paint, Report};

use anyhow::{Context as _, Result, bail};

use super::commit::Written;
use crate::files::adopt::{self, AdoptScan, Adoption};
use crate::files::{
    FileContent, FileEntry, Privileged, State, Status, classify, live_path, module_repo_path,
    read_repo, write_repo,
};
use crate::model::{Module, Target, TrackedPath};

/// What [`adopt`] did.
#[derive(Debug, Default)]
pub struct Adopted {
    /// How many symlinks were (or, with `dry_run`, would be) replaced.
    pub symlinks: usize,
    /// The repo copies written for files missing from the repo.
    pub written: Vec<Written>,
}

/// What [`adopt`] needs.
pub struct AdoptInput<'a> {
    /// Enabled modules in resolved order.
    pub modules: &'a [&'a Module],
    /// Where domus operates.
    pub target: &'a Target,
    /// Escalation for system files on the live system.
    pub privileged: &'a dyn Privileged,
    /// Only these paths (a tracked directory, anything inside one, or a path containing
    /// tracked paths); empty = every tracked path.
    pub paths: &'a [TrackedPath],
    /// Report what would be done, write nothing.
    pub dry_run: bool,
}

/// Where to look for symlinks: `at`, inside `track`, one of `module`'s tracked paths.
struct Root<'a> {
    module: &'a Module,
    track: TrackedPath,
    at: TrackedPath,
}

/// A module's `track` entries followed by the tracked paths of its unit files.
fn tracked_roots(module: &Module) -> Vec<TrackedPath> {
    let units = module
        .unit_files
        .iter()
        .map(crate::model::UnitFile::tracked);
    module.track.iter().cloned().chain(units).collect()
}

/// Selects the paths to scan: every `track` entry and unit file, narrowed to the given
/// paths.
fn roots<'a>(modules: &[&'a Module], paths: &[TrackedPath]) -> Result<Vec<Root<'a>>> {
    let mut out: Vec<Root<'a>> = Vec::new();
    for p in paths {
        let hit = modules
            .iter()
            .flat_map(|m| tracked_roots(m))
            .any(|t| t.is_within(p) || p.is_within(&t));
        if !hit {
            bail!("{p} is not tracked by any enabled module");
        }
    }
    for module in modules {
        for track in tracked_roots(module) {
            let ats: Vec<TrackedPath> = if paths.is_empty() {
                vec![track.clone()]
            } else {
                paths
                    .iter()
                    .filter_map(|p| {
                        if track.is_within(p) {
                            Some(track.clone())
                        } else if p.is_within(&track) {
                            Some(p.clone())
                        } else {
                            None
                        }
                    })
                    .collect()
            };
            for at in ats {
                out.push(Root {
                    module,
                    track: track.clone(),
                    at,
                });
            }
        }
    }
    // A path inside another one is covered by scanning the outer one.
    let keep: Vec<bool> = out
        .iter()
        .enumerate()
        .map(|(i, r)| {
            !out.iter()
                .enumerate()
                .any(|(j, o)| j != i && r.at.is_within(&o.at) && (r.at != o.at || j < i))
        })
        .collect();
    let mut keep = keep.into_iter();
    out.retain(|_| keep.next().unwrap_or(false));
    Ok(out)
}

/// The module that owns the file-level path `tracked`: the first (in resolved order)
/// shipping it as a unit file, or tracking it without generating it.
fn owner<'a>(modules: &[&'a Module], tracked: &TrackedPath) -> Option<&'a Module> {
    modules.iter().copied().find(|m| {
        m.unit_file(tracked).is_some()
            || (m.track.iter().any(|t| tracked.is_within(t))
                && !m.generated.iter().any(|g| tracked.is_within(g)))
    })
}

/// Replaces the selected live symlinks with real files and syncs each new file with the
/// repo: copied to the repo when missing there, base recorded when equal, reported when
/// different (left as a conflict).
pub fn adopt(input: &AdoptInput<'_>, state: &mut State, r: &mut Report) -> Result<Adopted> {
    let mut scanned = AdoptScan::default();
    for r in roots(input.modules, input.paths)? {
        adopt::scan(
            r.module,
            &r.track,
            &r.at,
            input.target,
            input.privileged,
            &mut scanned,
        )
        .with_context(|| format!("cannot scan {}", r.at))?;
    }

    let would = if input.dry_run { "would " } else { "" };
    let mut dirty = false;
    let mut result = Ok(());
    let mut adopted = Adopted::default();
    for a in &scanned.adoptions {
        r.step(&adopted_line(a, input.dry_run))?;
        if !input.dry_run
            && let Err(e) = adopt::materialize(a, input.target, input.privileged)
                .with_context(|| format!("cannot adopt {}", a.tracked))
        {
            result = Err(e);
            break;
        }
        adopted.symlinks += 1;
        for (tracked, live) in a.files() {
            match sync_one(input, state, &tracked, live, would, r) {
                Ok(synced) => {
                    dirty |= synced.recorded;
                    adopted.written.extend(synced.written);
                }
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        if result.is_err() {
            break;
        }
    }
    for s in &scanned.skipped {
        r.info(&format!(
            "skipped {} ({}): {}",
            s.tracked, s.module, s.reason
        ))?;
    }
    if dirty && !input.dry_run {
        let saved = state.save(input.target).context("cannot save the state");
        if result.is_ok() {
            saved?;
        } else if let Err(e) = saved {
            tracing::error!("{e:#}");
        }
    }
    result.map(|()| adopted)
}

fn adopted_line(a: &Adoption, dry_run: bool) -> String {
    let what = match &a.content {
        adopt::Materialized::File(_) => "file".to_owned(),
        adopt::Materialized::Dir { .. } => {
            let n = a.files().len();
            format!("directory with {n} file{}", if n == 1 { "" } else { "s" })
        }
    };
    let verb = if dry_run { "would adopt" } else { "adopting" };
    format!(
        "{verb} {} ({what}, was a symlink to {})",
        a.tracked,
        a.link_target.display()
    )
}

/// What [`sync_one`] did.
#[derive(Default)]
struct Synced {
    /// The state changed.
    recorded: bool,
    /// The repo copy written, when it was missing.
    written: Option<Written>,
}

impl From<bool> for Synced {
    fn from(recorded: bool) -> Self {
        Self {
            recorded,
            written: None,
        }
    }
}

/// Syncs one newly real file with the repo.
fn sync_one(
    input: &AdoptInput<'_>,
    state: &mut State,
    tracked: &TrackedPath,
    live: &FileContent,
    would: &str,
    r: &mut Report,
) -> Result<Synced> {
    let Some(module) = owner(input.modules, tracked) else {
        return Ok(false.into());
    };
    let entry = FileEntry {
        module: module.name.clone(),
        tracked: tracked.clone(),
        repo: module_repo_path(module, tracked)?,
        live: live_path(input.target, tracked)?,
    };
    let repo =
        read_repo(&entry).with_context(|| format!("cannot read the repo copy of {tracked}"))?;
    let live_hash = live.hash();
    let Some(repo) = repo else {
        r.line(&format!(
            "    {would}copy {tracked} into the repo ({})",
            module.name
        ))?;
        if input.dry_run {
            return Ok(false.into());
        }
        let hash = write_repo(&entry, live).with_context(|| format!("cannot fetch {tracked}"))?;
        state.record(tracked, hash);
        return Ok(Synced {
            recorded: true,
            written: Some(Written {
                tracked: tracked.clone(),
                repo: entry.repo,
            }),
        });
    };
    let repo_hash = repo.hash();
    let base = state.base(tracked).cloned();
    match classify(Some(&repo_hash), Some(&live_hash), base.as_ref()) {
        Status::InSync => {
            if base.as_ref() == Some(&repo_hash) || input.dry_run {
                return Ok(false.into());
            }
            state.record(tracked, repo_hash);
            Ok(true.into())
        }
        Status::Conflict { reason } => {
            let label = r.paint(Paint::Red, "conflict");
            r.line(&format!(
                "    {label} {tracked} ({}): {reason}; keep live with `domus fetch --force \
                 {tracked}` or repo with `domus apply --force`",
                module.name
            ))?;
            Ok(false.into())
        }
        Status::RepoChanged => {
            let label = r.paint(Paint::Green, "repo-changed");
            r.line(&format!(
                "    {label} {tracked} ({}): run `domus apply`",
                module.name
            ))?;
            Ok(false.into())
        }
        Status::LiveChanged => {
            let label = r.paint(Paint::Yellow, "live-changed");
            r.line(&format!(
                "    {label} {tracked} ({}): run `domus fetch`",
                module.name
            ))?;
            Ok(false.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::testutil::{World, track_home};

    fn home(rel: &str) -> TrackedPath {
        TrackedPath::Home(rel.into())
    }

    #[test]
    fn root_selection() {
        let mut w = World::new();
        track_home(w.module("a"), ".config");
        track_home(w.module("b"), ".config/kitty");
        track_home(w.module("c"), ".zshrc");
        let order = w.order();
        let modules = crate::plan::enabled_modules(&w.config, &order).unwrap();
        let ats = |paths: &[TrackedPath]| -> Vec<String> {
            roots(&modules, paths)
                .unwrap()
                .iter()
                .map(|r| format!("{}:{}", r.module.name, r.at))
                .collect()
        };
        assert_eq!(ats(&[]), ["a:~/.config", "c:~/.zshrc"]);
        assert_eq!(ats(&[home(".config/kitty/x")]), ["a:~/.config/kitty/x"]);
        assert_eq!(ats(&[home(".zshrc")]), ["c:~/.zshrc"]);
        assert!(roots(&modules, &[home(".bashrc")]).is_err());
    }
}
