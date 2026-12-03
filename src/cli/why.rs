//! `domus why <name>`: explain a module, a package or a tracked path from the config
//! alone (no system queries).

use std::path::Path;

use anyhow::{Result, bail};

use super::fetch::tracked_from_arg;
use super::render::{Out, Paint, RenderOptions};
use crate::model::{Config, Module, ModuleName, Source, Step, Target, TrackedPath, UnitScope};

/// Width of the key column in a module section.
const KEY_WIDTH: usize = 12;

/// Renders every section `arg` matches: a module, a package (any source) and, when `arg`
/// looks like a path (`~/…`, `/…`, or containing `/`), the modules tracking it. Errors when
/// nothing matches.
pub fn why(
    config: &Config,
    target: &Target,
    cwd: &Path,
    arg: &str,
    opts: RenderOptions,
) -> Result<String> {
    let mut o = Out::new(opts);
    let mut found = false;

    if let Some(module) = config.modules.get(&ModuleName(arg.to_owned())) {
        module_section(&mut o, config, module);
        found = true;
    }

    for source in [Source::Pacman, Source::Aur, Source::Flatpak] {
        let declaring: Vec<&Module> = config
            .modules
            .values()
            .filter(|m| {
                m.packages
                    .iter()
                    .any(|p| p.name == arg && p.source == source)
            })
            .collect();
        if !declaring.is_empty() {
            separate(&mut o, found);
            package_section(&mut o, config, arg, source, &declaring);
            found = true;
        }
    }

    if looks_like_path(arg) {
        let tracked = tracked_from_arg(target, Path::new(arg), cwd)?;
        let mut section = Out::new(opts);
        if path_section(&mut section, config, &tracked) {
            separate(&mut o, found);
            o.buf.push_str(&section.buf);
            found = true;
        }
    }

    if !found {
        if looks_like_path(arg) {
            bail!("`{arg}` is not tracked by any module");
        }
        bail!("nothing named `{arg}`: not a module, a package or a tracked path");
    }
    Ok(o.buf)
}

fn looks_like_path(arg: &str) -> bool {
    arg.starts_with('~') || arg.starts_with('.') || arg.contains('/')
}

/// A blank line between sections.
fn separate(o: &mut Out, previous: bool) {
    if previous {
        o.line("");
    }
}

fn disabled_mark(o: &Out, config: &Config, name: &ModuleName) -> String {
    if config.is_disabled(name) {
        format!(" {}", o.paint(Paint::Yellow, "(disabled)"))
    } else {
        String::new()
    }
}

fn field(o: &mut Out, key: &str, value: &str) {
    if !value.is_empty() {
        o.line(&format!("  {key:<KEY_WIDTH$} {value}"));
    }
}

fn join<T>(items: impl IntoIterator<Item = T>, f: impl Fn(T) -> String) -> String {
    items.into_iter().map(f).collect::<Vec<_>>().join(", ")
}

fn module_section(o: &mut Out, config: &Config, module: &Module) {
    let title = o.paint(Paint::Bold, &format!("module {}", module.name));
    o.line(&format!("{title}: {}", module.description));

    let folder = module.dir.strip_prefix(&config.dir).unwrap_or(&module.dir);
    field(o, "folder", &folder.display().to_string());
    let status = if config.is_disabled(&module.name) {
        o.paint(Paint::Yellow, "disabled (domus.toml)")
    } else {
        "enabled".to_owned()
    };
    field(o, "status", &status);

    let names = |o: &Out, list: &[&ModuleName]| {
        join(list.iter(), |n| {
            format!("{n}{}", disabled_mark(o, config, n))
        })
    };
    let requires: Vec<&ModuleName> = module.requires.iter().collect();
    let value = names(o, &requires);
    field(o, "requires", &value);
    let after: Vec<&ModuleName> = module.after.iter().collect();
    let value = names(o, &after);
    field(o, "after", &value);

    let enabled_others = || {
        config
            .modules
            .values()
            .filter(|m| !config.is_disabled(&m.name) && m.name != module.name)
    };
    let required_by: Vec<&ModuleName> = enabled_others()
        .filter(|m| m.requires.contains(&module.name))
        .map(|m| &m.name)
        .collect();
    field(o, "required by", &join(required_by, ToString::to_string));
    let ordered_after: Vec<&ModuleName> = enabled_others()
        .filter(|m| m.after.contains(&module.name))
        .map(|m| &m.name)
        .collect();
    field(o, "runs before", &join(ordered_after, ToString::to_string));

    field(
        o,
        "packages",
        &join(&module.packages, |p| match p.source {
            Source::Pacman => p.name.clone(),
            source => format!("{} ({source})", p.name),
        }),
    );
    field(o, "tracks", &join(&module.track, ToString::to_string));
    field(
        o,
        "generated",
        &join(&module.generated, ToString::to_string),
    );
    field(
        o,
        "units",
        &join(&module.units, |u| {
            let scope = match u.scope {
                UnitScope::System => "system",
                UnitScope::User => "user",
            };
            format!("{} ({scope})", u.name)
        }),
    );
    field(
        o,
        "steps",
        &join(&module.steps, |(phase, step)| {
            format!("{phase}: {}", step_short(step))
        }),
    );
}

/// The first line of an inline command (`…` when there are more), or `script <path>`.
fn step_short(step: &Step) -> String {
    match step {
        Step::Inline(cmd) => {
            let mut lines = cmd.trim().lines();
            let first = lines.next().unwrap_or_default();
            if lines.next().is_some() {
                format!("{first} …")
            } else {
                first.to_owned()
            }
        }
        Step::Script(path) => format!("script {}", path.display()),
    }
}

fn package_section(o: &mut Out, config: &Config, name: &str, source: Source, modules: &[&Module]) {
    o.header(&format!("package {name} ({source})"));
    let width = modules.iter().map(|m| m.name.0.len()).max().unwrap_or(0);
    for m in modules {
        let mark = disabled_mark(o, config, &m.name);
        o.line(&format!("  {:<width$} {}{mark}", m.name.0, m.description));
    }
}

/// Lists the modules tracking `path` (a `track` entry equal to it, above it, or below it)
/// and those marking it `generated`. Returns whether anything matched.
fn path_section(o: &mut Out, config: &Config, path: &TrackedPath) -> bool {
    let mut lines = Vec::new();
    for m in config.modules.values() {
        let mark = disabled_mark(o, config, &m.name);
        for (kind, entries) in [("tracked by", &m.track), ("generated in", &m.generated)] {
            for entry in entries.iter().filter(|e| related(e, path)) {
                lines.push(format!(
                    "  {kind} {} ({entry}){mark}: {}",
                    m.name, m.description
                ));
            }
        }
    }
    if lines.is_empty() {
        return false;
    }
    o.header(&format!("path {path}"));
    for l in lines {
        o.line(&l);
    }
    true
}

/// Whether one of the two paths is the other or contains it.
fn related(a: &TrackedPath, b: &TrackedPath) -> bool {
    match (a, b) {
        (TrackedPath::Home(a), TrackedPath::Home(b))
        | (TrackedPath::Root(a), TrackedPath::Root(b)) => a.starts_with(b) || b.starts_with(a),
        _ => false,
    }
}
