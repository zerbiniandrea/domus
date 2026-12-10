//! `domus why <name>`: explain a module, a package or a tracked path from the config
//! alone (no system queries). Shows every platform: entries from a `[platform.<name>]`
//! block are tagged `[<name>]`.

use std::path::Path;

use anyhow::{Result, bail};

use super::fetch::tracked_from_arg;
use super::render::{Out, Paint, RenderOptions};
use crate::backend::naming;
use crate::model::{
    Config, Items, Module, ModuleName, Platform, Source, Step, StepCommand, Target, TrackedPath,
    UnitFile,
};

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

    for source in Source::ALL {
        let declaring: Vec<(&Module, String)> = config
            .modules
            .values()
            .filter_map(|m| {
                let tag = tag_where(m, |items| {
                    items
                        .packages
                        .iter()
                        .any(|p| p.name == arg && p.source == source)
                })?;
                Some((m, tag))
            })
            .collect();
        if !declaring.is_empty() {
            separate(&mut o, found);
            package_section(&mut o, config, arg, source, &declaring);
            found = true;
        }
    }

    let mut section = Out::new(opts);
    if unit_section(&mut section, config, arg) {
        separate(&mut o, found);
        o.buf.push_str(&section.buf);
        found = true;
    }

    if looks_like_path(arg) {
        let tracked = tracked_from_arg(config, target, Path::new(arg), cwd)?;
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
        bail!("nothing named `{arg}`: not a module, a package, a unit or a tracked path");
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

/// The module's top level (untagged) and its platform blocks (tagged with the platform).
fn layers(m: &Module) -> impl Iterator<Item = (Option<Platform>, &Items)> {
    std::iter::once((None, &m.declared.top))
        .chain(m.declared.blocks.iter().map(|(p, items)| (Some(*p), items)))
}

/// ` [debian]`, or nothing for the top level.
fn tag(platform: Option<Platform>) -> String {
    platform.map_or_default(|p| format!(" [{p}]"))
}

/// Where `m` declares something `hit` finds: `Some("")` at the top level, `Some(" [a, b]")`
/// in the blocks of those platforms only, `None` nowhere.
fn tag_where(m: &Module, hit: impl Fn(&Items) -> bool) -> Option<String> {
    let found: Vec<Option<Platform>> = layers(m)
        .filter(|(_, items)| hit(items))
        .map(|(p, _)| p)
        .collect();
    if found.is_empty() {
        None
    } else if found.contains(&None) {
        Some(String::new())
    } else {
        Some(format!(
            " [{}]",
            join(found.into_iter().flatten(), |p| p.to_string())
        ))
    }
}

/// One entry per item of every layer, `show`n and tagged with its platform block.
fn layered<'m, T: 'm, I: IntoIterator<Item = T>>(
    m: &'m Module,
    items: impl Fn(&'m Items) -> I,
    show: impl Fn(T) -> String,
) -> String {
    join(
        layers(m).flat_map(|(p, layer)| items(layer).into_iter().map(move |t| (p, t))),
        |(p, t)| format!("{}{}", show(t), tag(p)),
    )
}

fn module_section(o: &mut Out, config: &Config, module: &Module) {
    let title = o.paint(Paint::Bold, &format!("module {}", module.name));
    o.line(&format!("{title}: {}", module.description));

    let folder = module.dir.strip_prefix(&config.dir).unwrap_or(&module.dir);
    field(o, "folder", &folder.display().to_string());
    let status = if config.is_disabled(&module.name) {
        o.paint(Paint::Yellow, "disabled")
    } else if !module.runs_on(config.platform) {
        o.paint(Paint::Yellow, &format!("not on {}", config.platform))
    } else if !module.runs_on_machine(config.machine.as_deref()) {
        let this = config
            .machine
            .as_deref()
            .unwrap_or("this machine (no name)");
        o.paint(Paint::Yellow, &format!("not on {this}"))
    } else {
        "enabled".to_owned()
    };
    field(o, "status", &status);
    if let Some(platforms) = &module.platforms {
        field(o, "platforms", &join(platforms, ToString::to_string));
    }
    if let Some(machines) = &module.machines {
        field(o, "machines", &join(machines, ToString::to_string));
    }

    let value = layered(
        module,
        |i| &i.requires,
        |n| format!("{n}{}", disabled_mark(o, config, n)),
    );
    field(o, "requires", &value);
    let value = layered(
        module,
        |i| &i.after,
        |n| format!("{n}{}", disabled_mark(o, config, n)),
    );
    field(o, "after", &value);

    let enabled_others = || {
        config
            .modules
            .values()
            .filter(|m| !config.is_disabled(&m.name) && m.name != module.name)
    };
    let required_by: Vec<String> = enabled_others()
        .filter_map(|m| {
            tag_where(m, |i| i.requires.contains(&module.name)).map(|t| format!("{}{t}", m.name))
        })
        .collect();
    field(o, "required by", &required_by.join(", "));
    let ordered_after: Vec<String> = enabled_others()
        .filter_map(|m| {
            tag_where(m, |i| i.after.contains(&module.name)).map(|t| format!("{}{t}", m.name))
        })
        .collect();
    field(o, "runs before", &ordered_after.join(", "));

    field(
        o,
        "packages",
        &layered(
            module,
            |i| &i.packages,
            |p| match p.source {
                Source::Pacman => p.name.clone(),
                source => format!("{} ({source})", p.name),
            },
        ),
    );
    field(
        o,
        "tracks",
        &layered(module, |i| &i.track, ToString::to_string),
    );
    field(
        o,
        "generated",
        &layered(module, |i| &i.generated, ToString::to_string),
    );
    field(
        o,
        "tokens",
        &join(&module.tokens, |(name, source)| {
            format!("{{{name}}} from {source}")
        }),
    );
    field(
        o,
        "units",
        &layered(
            module,
            |i| &i.units,
            |u| format!("{} ({})", u.name, u.scope),
        ),
    );
    field(
        o,
        "unit files",
        &join(&module.declared.unit_files, UnitFile::shown),
    );
    field(
        o,
        "steps",
        &layered(
            module,
            |i| &i.steps,
            |(phase, step)| format!("{phase}: {}", step_short(step)),
        ),
    );
}

/// The first line of an inline command (`…` when there are more), or `script <path>`.
fn step_short(step: &Step) -> String {
    match &step.command {
        StepCommand::Inline(cmd) => {
            let mut lines = cmd.trim().lines();
            let first = lines.next().unwrap_or_default();
            if lines.next().is_some() {
                format!("{first} …")
            } else {
                first.to_owned()
            }
        }
        StepCommand::Script(path) => format!("script {}", path.display()),
    }
}

/// `modules`: each declaring module with its platform tag (see [`tag_where`]).
fn package_section(
    o: &mut Out,
    config: &Config,
    name: &str,
    source: Source,
    modules: &[(&Module, String)],
) {
    o.header(&format!("package {name} ({source})"));
    let width = modules
        .iter()
        .map(|(m, _)| m.name.0.len())
        .max()
        .unwrap_or(0);
    for (m, tag) in modules {
        let mark = disabled_mark(o, config, &m.name);
        o.line(&format!(
            "  {:<width$} {}{mark}{tag}",
            m.name.0, m.description
        ));
    }
}

/// Lists the modules tracking `path` (a `track` entry equal to it, above it, or below it)
/// and those marking it `generated`. Returns whether anything matched.
fn path_section(o: &mut Out, config: &Config, path: &TrackedPath) -> bool {
    let mut lines = Vec::new();
    for m in config.modules.values() {
        let mark = disabled_mark(o, config, &m.name);
        for (platform, items) in layers(m) {
            for (kind, entries) in [
                ("tracked by", &items.track),
                ("generated in", &items.generated),
            ] {
                for entry in entries.iter().filter(|e| related(e, path)) {
                    lines.push(format!(
                        "  {kind} {} ({entry}){mark}{}: {}",
                        m.name,
                        tag(platform),
                        m.description
                    ));
                }
            }
        }
        for unit in m
            .declared
            .unit_files
            .iter()
            .filter(|u| related(&u.tracked(), path))
        {
            lines.push(unit_file_line(config, m, unit, &mark));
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

/// `  unit file of <module>: <repo copy> -> <tracked path>`.
fn unit_file_line(config: &Config, m: &Module, unit: &UnitFile, mark: &str) -> String {
    let repo = unit.repo(&m.dir);
    let repo = repo.strip_prefix(&config.dir).unwrap_or(&repo);
    format!(
        "  unit file of {}: {} -> {}{mark}",
        m.name,
        repo.display(),
        unit.tracked()
    )
}

/// Lists the unit files named by `name` (a unit, a drop-in's unit, a template of an
/// instance, or a path below `units/<scope>/`) and the modules enabling `name`. Returns
/// whether anything matched.
fn unit_section(o: &mut Out, config: &Config, name: &str) -> bool {
    let mut lines = Vec::new();
    for m in config.modules.values() {
        let mark = disabled_mark(o, config, &m.name);
        for unit in &m.declared.unit_files {
            let defines = unit.unit();
            let template = naming(unit.scope).template_of(name);
            let hit = unit.rel.as_os_str() == name
                || defines.as_deref() == Some(name)
                || (defines.is_some() && defines == template);
            if hit {
                lines.push(unit_file_line(config, m, unit, &mark));
            }
        }
        for (platform, items) in layers(m) {
            for u in items.units.iter().filter(|u| u.name == name) {
                lines.push(format!(
                    "  enabled by {} ({}){mark}{}",
                    m.name,
                    u.scope,
                    tag(platform)
                ));
            }
        }
    }
    if lines.is_empty() {
        return false;
    }
    o.header(&format!("unit {name}"));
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
