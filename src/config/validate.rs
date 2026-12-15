//! Turn raw serde structs into validated `model` types.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use walkdir::WalkDir;

use super::ConfigError;
use super::raw::{
    RawBlock, RawFiles, RawModule, RawPackages, RawProfile, RawStep, RawSteps, RawToken, RawUnits,
    StringOr,
};
use crate::backend::naming;
use crate::model::{
    Declared, Items, Module, ModuleName, PackageSpec, Platform, Profile, Source, Step, StepCommand,
    StepPhase, TokenSource, TrackedPath, UNITS_DIR, UnitFile, UnitScope, UnitSpec, token_name,
};

/// Builds `ConfigError::Invalid` for one file.
struct Ctx<'a> {
    file: &'a Path,
}

impl Ctx<'_> {
    fn invalid(&self, key: impl Into<String>, message: impl Into<String>) -> ConfigError {
        ConfigError::Invalid {
            path: self.file.to_path_buf(),
            key: key.into(),
            message: message.into(),
        }
    }

    fn module_names(&self, key: &str, names: Vec<String>) -> Result<Vec<ModuleName>, ConfigError> {
        names
            .into_iter()
            .enumerate()
            .map(|(i, name)| {
                if name.trim().is_empty() {
                    Err(self.invalid(format!("{key}[{i}]"), "module name must not be empty"))
                } else {
                    Ok(ModuleName(name))
                }
            })
            .collect()
    }

    fn tracked_paths(
        &self,
        key: &str,
        paths: Vec<String>,
    ) -> Result<Vec<TrackedPath>, ConfigError> {
        paths
            .into_iter()
            .enumerate()
            .map(|(i, raw)| {
                tracked_path(&raw).map_err(|why| self.invalid(format!("{key}[{i}]"), why))
            })
            .collect()
    }

    /// Flatten `[units]` in [`UnitScope`] order. Names must be non-empty without whitespace.
    fn units(&self, prefix: &str, raw: RawUnits) -> Result<Vec<UnitSpec>, ConfigError> {
        let RawUnits {
            system,
            user,
            daemon,
            agent,
        } = raw;
        let mut units = Vec::new();
        for (scope, names) in [
            (UnitScope::System, system),
            (UnitScope::User, user),
            (UnitScope::Daemon, daemon),
            (UnitScope::Agent, agent),
        ] {
            for (i, name) in names.into_iter().enumerate() {
                if is_blank_or_spaced(&name) {
                    return Err(self.invalid(
                        format!("{prefix}units.{scope}[{i}]"),
                        format!("invalid unit name {name:?}"),
                    ));
                }
                units.push(UnitSpec { name, scope });
            }
        }
        Ok(units)
    }

    /// Flatten `[packages]` in [`Source`] order. Names must be non-empty without whitespace;
    /// repeats are checked on the effective module (see [`check_packages`]).
    fn packages(&self, prefix: &str, raw: RawPackages) -> Result<Vec<PackageSpec>, ConfigError> {
        let RawPackages {
            pacman,
            apt,
            dnf,
            zypper,
            brew,
            cask,
            aur,
            flatpak,
        } = raw;
        let mut packages = Vec::new();
        for (source, names) in [
            (Source::Pacman, pacman),
            (Source::Apt, apt),
            (Source::Dnf, dnf),
            (Source::Zypper, zypper),
            (Source::Brew, brew),
            (Source::Cask, cask),
            (Source::Aur, aur),
            (Source::Flatpak, flatpak),
        ] {
            for (i, name) in names.into_iter().enumerate() {
                if is_blank_or_spaced(&name) {
                    return Err(self.invalid(
                        format!("{prefix}packages.{source}[{i}]"),
                        format!("invalid package name {name:?}"),
                    ));
                }
                packages.push(PackageSpec { name, source });
            }
        }
        Ok(packages)
    }

    fn steps(
        &self,
        prefix: &str,
        module_dir: &Path,
        raw: RawSteps,
    ) -> Result<BTreeMap<StepPhase, Step>, ConfigError> {
        let mut steps = BTreeMap::new();
        for (phase, step) in [
            (StepPhase::Prepare, raw.prepare),
            (StepPhase::System, raw.system),
            (StepPhase::Session, raw.session),
        ] {
            if let Some(step) = step {
                let key = format!("{prefix}steps.{phase}");
                steps.insert(phase, self.step(&key, phase, module_dir, step)?);
            }
        }
        Ok(steps)
    }

    fn step(
        &self,
        key: &str,
        phase: StepPhase,
        module_dir: &Path,
        raw: StringOr<RawStep>,
    ) -> Result<Step, ConfigError> {
        let (command, on_change) = match raw {
            StringOr::String(cmd) => (self.inline(key, cmd)?, false),
            StringOr::Table(table) => {
                (self.step_command(key, module_dir, &table)?, table.on_change)
            }
        };
        if on_change && phase == StepPhase::Prepare {
            return Err(self.invalid(
                format!("{key}.on_change"),
                "a `prepare` step runs before the files are written: \
                 use `on_change` on a `system` or `session` step",
            ));
        }
        Ok(Step { command, on_change })
    }

    /// The `command` or the `script` of a step table: exactly one of them.
    fn step_command(
        &self,
        key: &str,
        module_dir: &Path,
        table: &RawStep,
    ) -> Result<StepCommand, ConfigError> {
        match (&table.command, &table.script) {
            (Some(cmd), None) => self.inline(&format!("{key}.command"), cmd.clone()),
            (None, Some(script)) => script_path(module_dir, script)
                .map(StepCommand::Script)
                .map_err(|why| self.invalid(format!("{key}.script"), why)),
            (Some(_), Some(_)) => Err(self.invalid(key, "set `command` or `script`, not both")),
            (None, None) => Err(self.invalid(key, "set `command` or `script`")),
        }
    }

    fn inline(&self, key: &str, cmd: String) -> Result<StepCommand, ConfigError> {
        if cmd.trim().is_empty() {
            return Err(self.invalid(key, "inline command must not be empty"));
        }
        Ok(StepCommand::Inline(cmd))
    }

    /// The keys of the top level (`prefix` empty) or of a platform block (`prefix`
    /// `platform.<name>.`), each value checked on its own.
    fn items(&self, prefix: &str, module_dir: &Path, raw: RawBlock) -> Result<Items, ConfigError> {
        let RawBlock {
            requires,
            after,
            packages,
            files: RawFiles { track, generated },
            units,
            steps,
        } = raw;
        Ok(Items {
            requires: self.module_names(&format!("{prefix}requires"), requires)?,
            after: self.module_names(&format!("{prefix}after"), after)?,
            packages: self.packages(prefix, packages)?,
            track: self.tracked_paths(&format!("{prefix}files.track"), track)?,
            generated: self.tracked_paths(&format!("{prefix}files.generated"), generated)?,
            units: self.units(prefix, units)?,
            steps: self.steps(prefix, module_dir, steps)?,
        })
    }
}

/// Validate `domus.toml`.
pub(super) fn profile(file: &Path, raw: RawProfile) -> Result<Profile, ConfigError> {
    let ctx = Ctx { file };
    if let Some(required) = &raw.min_version {
        check_min_version(file, required)?;
    }
    let command = |key: &str, value: Option<String>, examples: &str| {
        value
            .map(|cmd| {
                if is_plain_command(&cmd) {
                    Ok(cmd)
                } else {
                    Err(ctx.invalid(
                        key,
                        format!(
                            "{cmd:?} must be a plain command name (no spaces or slashes), \
                             e.g. {examples}"
                        ),
                    ))
                }
            })
            .transpose()
    };
    Ok(Profile {
        aur_helper: command("aur_helper", raw.aur_helper, "\"paru\" or \"yay\"")?,
        sudo: command("sudo", raw.sudo, "\"doas\" or \"run0\"")?,
        merge: raw.merge.map(|line| merge_line(&ctx, line)).transpose()?,
        commit: raw.commit,
        flatpak: raw.flatpak,
    })
}

/// A merge tool command line: a command and the two files it shows.
fn merge_line(ctx: &Ctx<'_>, line: String) -> Result<String, ConfigError> {
    let missing: Vec<&str> = ["{live}", "{repo}"]
        .into_iter()
        .filter(|p| !line.contains(p))
        .collect();
    if line
        .split_whitespace()
        .next()
        .is_none_or(|w| w.contains('{'))
        || !missing.is_empty()
    {
        return Err(ctx.invalid(
            "merge",
            format!(
                "{line:?} must be a command with `{{live}}` and `{{repo}}` in its arguments, \
                 e.g. \"nvim -d {{live}} {{repo}}\" or \"meld {{live}} {{repo}}\""
            ),
        ));
    }
    Ok(line)
}

/// The version of this domus binary.
const DOMUS_VERSION: &str = env!("CARGO_PKG_VERSION");

/// `min_version` in `file` must be a version, and not newer than this domus. Checked
/// before the rest of `domus.toml`, so that a config for a newer domus says so instead of
/// failing on keys this one does not know.
pub(super) fn check_min_version(file: &Path, required: &str) -> Result<(), ConfigError> {
    check_min_version_against(file, required, DOMUS_VERSION)
}

pub(super) fn check_min_version_against(
    file: &Path,
    required: &str,
    running: &str,
) -> Result<(), ConfigError> {
    let ctx = Ctx { file };
    let Some(wanted) = parse_version(required) else {
        return Err(ctx.invalid(
            "min_version",
            format!("{required:?} must be a version like \"0.2\" or \"0.2.1\""),
        ));
    };
    // A pre-release (`0.2.0-rc.1`) counts as its release.
    let release = running.split(['-', '+']).next().unwrap_or(running);
    if parse_version(release).is_some_and(|have| have < wanted) {
        return Err(ctx.invalid(
            "min_version",
            format!("this config needs domus {required} or newer, and this is domus {running}: update domus"),
        ));
    }
    Ok(())
}

/// `"0.2"` as `[0, 2, 0]`: one to three numbers separated by dots, the missing ones 0.
pub(crate) fn parse_version(s: &str) -> Option<[u64; 3]> {
    let mut parts = [0; 3];
    for (i, part) in s.split('.').enumerate() {
        let slot = parts.get_mut(i)?;
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    Some(parts)
}

/// A command name looked up in `PATH`: non-empty, no whitespace, no `/`, not an option.
fn is_plain_command(s: &str) -> bool {
    !is_blank_or_spaced(s) && !s.contains('/') && !s.starts_with('-')
}

/// The key prefix of a platform block's entries: `platform.<name>.`.
pub(super) fn block_prefix(platform: Platform) -> String {
    format!("platform.{platform}.")
}

/// The two layers of the effective module on `platform`, with their key prefixes: the top
/// level (what applies there) and the platform's block (empty when absent).
pub(super) fn layers(declared: &Declared, platform: Platform) -> [(String, Items); 2] {
    [
        (String::new(), declared.top.on(platform)),
        (
            block_prefix(platform),
            declared.blocks.get(&platform).cloned().unwrap_or_default(),
        ),
    ]
}

/// `["arch", "debian"]`, as written in `platforms`.
pub(super) fn fmt_platforms(list: &[Platform]) -> String {
    let names: Vec<String> = list.iter().map(|p| format!("\"{p}\"")).collect();
    format!("[{}]", names.join(", "))
}

fn join_names<T: std::fmt::Display>(items: &[T]) -> String {
    items
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Validate a `module.toml` found in `dir` (absolute), on every platform it runs on. The
/// module's effective fields are those of `current`.
pub(super) fn module(
    name: ModuleName,
    dir: PathBuf,
    file: &Path,
    raw: RawModule,
    current: Platform,
) -> Result<Module, ConfigError> {
    let ctx = Ctx { file };
    let RawModule {
        description,
        disabled,
        platforms,
        machines,
        platform,
        requires,
        after,
        packages,
        files,
        units,
        steps,
        tokens,
    } = raw;

    if description.trim().is_empty() {
        return Err(ctx.invalid(
            "description",
            "must not be empty: say why this module exists",
        ));
    }
    if let Some(list) = &platforms {
        check_platforms_list(&ctx, list)?;
    }
    let machines = machines.map(|list| machines_list(&ctx, list)).transpose()?;
    let tokens = tokens
        .into_iter()
        .map(|(name, raw)| Ok((name.clone(), token(&ctx, &name, raw)?)))
        .collect::<Result<BTreeMap<_, _>, ConfigError>>()?;

    let top = RawBlock {
        requires,
        after,
        packages,
        files,
        units,
        steps,
    };
    let top = ctx.items("", &dir, top)?;
    let mut blocks = BTreeMap::new();
    for (p, block) in platform.into_blocks() {
        blocks.insert(p, ctx.items(&block_prefix(p), &dir, block)?);
    }
    let declared = Declared {
        top,
        blocks,
        unit_files: unit_files(&dir)?,
    };

    check_where(&ctx, &declared, platforms.as_deref())?;
    check_token_uses(&ctx, "", &declared.top, &tokens)?;
    for (p, block) in &declared.blocks {
        check_token_uses(&ctx, &block_prefix(*p), block, &tokens)?;
    }
    check_unit_scopes(&ctx, "", &declared.top.units, &declared.unit_files)?;
    for (p, block) in &declared.blocks {
        check_unit_scopes(&ctx, &block_prefix(*p), &block.units, &declared.unit_files)?;
    }
    let targets = platforms.clone().unwrap_or_else(|| Platform::ALL.to_vec());
    for p in targets {
        check_effective(&ctx, &declared, p)?;
    }

    let Items {
        requires,
        after,
        packages,
        track,
        generated,
        units,
        steps,
    } = declared.effective(current);
    Ok(Module {
        disabled,
        platforms,
        machines,
        requires,
        after,
        packages,
        track,
        generated,
        units,
        unit_files: declared.unit_files_on(current),
        steps,
        tokens,
        declared,
        description,
        name,
        dir,
    })
}

/// One entry of `[tokens]`: a name of lowercase letters, digits, `_` and `-` that starts with
/// a letter, and exactly one of `command` and `glob`.
fn token(ctx: &Ctx<'_>, name: &str, raw: RawToken) -> Result<TokenSource, ConfigError> {
    let key = format!("tokens.{name}");
    let mut chars = name.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
    if !valid {
        return Err(ctx.invalid(
            key,
            format!(
                "{name:?} is not a token name: use lowercase letters, digits, `_` and `-`, \
                 starting with a letter"
            ),
        ));
    }
    match (raw.command, raw.glob) {
        (Some(command), None) if command.trim().is_empty() => {
            Err(ctx.invalid(format!("{key}.command"), "must not be empty"))
        }
        (Some(command), None) => Ok(TokenSource::Command(command)),
        (None, Some(glob)) => glob_path(&glob)
            .map(TokenSource::Glob)
            .map_err(|why| ctx.invalid(format!("{key}.glob"), why)),
        (Some(_), Some(_)) => Err(ctx.invalid(key, "set `command` or `glob`, not both")),
        (None, None) => Err(ctx.invalid(key, "set `command` or `glob`")),
    }
}

/// A `glob` of `[tokens]`: a path like a `track` entry, with `*` and `?` in its last part
/// only, and no tokens.
fn glob_path(raw: &str) -> Result<TrackedPath, String> {
    let path = tracked_path(raw)?;
    let parts: Vec<String> = path
        .rel()
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts.iter().any(|p| p.contains(['{', '}'])) {
        return Err(format!("glob {raw:?} must not use tokens"));
    }
    let Some((last, parents)) = parts.split_last() else {
        return Err(format!("glob {raw:?} is empty"));
    };
    if parents.iter().any(|p| p.contains(['*', '?'])) {
        return Err(format!(
            "glob {raw:?} may have `*` and `?` in its last part only, e.g. \
             \"~/.mozilla/firefox/*.default-release\""
        ));
    }
    if !last.contains(['*', '?']) {
        return Err(format!(
            "glob {raw:?} has no `*` or `?`: put the name in the path instead of a token"
        ));
    }
    Ok(path)
}

/// Every `{name}` in the `track` and `generated` entries of `items` (the layer with key
/// prefix `prefix`) is a whole part of the path and a token of this module.
fn check_token_uses(
    ctx: &Ctx<'_>,
    prefix: &str,
    items: &Items,
    tokens: &BTreeMap<String, TokenSource>,
) -> Result<(), ConfigError> {
    for (list, paths) in [("track", &items.track), ("generated", &items.generated)] {
        for (i, path) in paths.iter().enumerate() {
            check_token_use(path, tokens)
                .map_err(|why| ctx.invalid(format!("{prefix}files.{list}[{i}]"), why))?;
        }
    }
    Ok(())
}

/// Every part of `path` with a brace is a `{name}` of one of `tokens`.
fn check_token_use(
    path: &TrackedPath,
    tokens: &BTreeMap<String, TokenSource>,
) -> Result<(), String> {
    for part in path.rel().components() {
        let part = part.as_os_str().to_string_lossy();
        if !part.contains(['{', '}']) {
            continue;
        }
        let Some(name) = token_name(&part).filter(|n| !n.contains(['{', '}'])) else {
            return Err(format!(
                "{path}: a token is a whole part of the path between `/`, like \
                 `~/.mozilla/firefox/{{profile}}/user.js`"
            ));
        };
        if !tokens.contains_key(name) {
            return Err(format!(
                "{path}: `{{{name}}}` is not defined: add it to [tokens]"
            ));
        }
    }
    Ok(())
}

/// `machines` must be non-empty, without repeats, and hold short hostnames: letters,
/// digits and `-`. Returned in lowercase, as hostnames ignore case.
fn machines_list(ctx: &Ctx<'_>, list: Vec<String>) -> Result<Vec<String>, ConfigError> {
    if list.is_empty() {
        return Err(ctx.invalid(
            "machines",
            "must not be empty: remove it to run the module on every machine",
        ));
    }
    let mut names: Vec<String> = Vec::with_capacity(list.len());
    for (i, name) in list.into_iter().enumerate() {
        let key = format!("machines[{i}]");
        if !crate::machine::is_name(&name) {
            return Err(ctx.invalid(
                key,
                format!(
                    "{name:?} is not a machine name: use the short hostname (letters, digits \
                     and `-`, without the domain), e.g. \"laptop\""
                ),
            ));
        }
        let name = name.to_ascii_lowercase();
        if names.contains(&name) {
            return Err(ctx.invalid(key, format!("\"{name}\" is listed twice")));
        }
        names.push(name);
    }
    Ok(names)
}

/// `platforms` must be non-empty, without repeats (unknown names fail to parse).
fn check_platforms_list(ctx: &Ctx<'_>, list: &[Platform]) -> Result<(), ConfigError> {
    if list.is_empty() {
        return Err(ctx.invalid(
            "platforms",
            "must not be empty: remove it to run the module everywhere",
        ));
    }
    for (i, p) in list.iter().enumerate() {
        if list[..i].contains(p) {
            return Err(ctx.invalid(
                format!("platforms[{i}]"),
                format!("duplicate platform `{p}`"),
            ));
        }
    }
    Ok(())
}

/// Everything declared must be able to apply somewhere: no block for a platform outside
/// `platforms`, no source or scope in a block that its platform does not have, no top-level
/// source or scope that none of the module's platforms has.
fn check_where(
    ctx: &Ctx<'_>,
    declared: &Declared,
    platforms: Option<&[Platform]>,
) -> Result<(), ConfigError> {
    for (p, block) in &declared.blocks {
        if let Some(list) = platforms
            && !list.contains(p)
        {
            return Err(ctx.invalid(
                format!("platform.{p}"),
                format!(
                    "{p} is not in platforms = {}: this block would never apply",
                    fmt_platforms(list)
                ),
            ));
        }
        if let Some(pkg) = block
            .packages
            .iter()
            .find(|x| !x.source.platforms().contains(p))
        {
            return Err(ctx.invalid(
                format!("platform.{p}.packages.{}", pkg.source),
                format!(
                    "{p} has no {} (sources there: {})",
                    pkg.source,
                    join_names(&p.sources())
                ),
            ));
        }
        if let Some(unit) = block
            .units
            .iter()
            .find(|u| !u.scope.platforms().contains(p))
        {
            return Err(ctx.invalid(
                format!("platform.{p}.units.{}", unit.scope),
                format!(
                    "{p} has no {} units (scopes there: {})",
                    unit.scope,
                    join_names(&p.scopes())
                ),
            ));
        }
    }
    let Some(list) = platforms else {
        return Ok(());
    };
    let never = |on: &[Platform]| !list.iter().any(|p| on.contains(p));
    if let Some(pkg) = declared
        .top
        .packages
        .iter()
        .find(|x| never(x.source.platforms()))
    {
        return Err(ctx.invalid(
            format!("packages.{}", pkg.source),
            format!(
                "{} is on {} only, none of platforms = {}: it would never apply",
                pkg.source,
                join_names(pkg.source.platforms()),
                fmt_platforms(list)
            ),
        ));
    }
    if let Some(unit) = declared
        .top
        .units
        .iter()
        .find(|u| never(u.scope.platforms()))
    {
        return Err(ctx.invalid(
            format!("units.{}", unit.scope),
            format!(
                "{} units are on {} only, none of platforms = {}: they would never apply",
                unit.scope,
                join_names(unit.scope.platforms()),
                fmt_platforms(list)
            ),
        ));
    }
    Ok(())
}

/// The checks on the effective module for `platform`: packages listed once, each step
/// phase set once, unit files not also tracked.
fn check_effective(
    ctx: &Ctx<'_>,
    declared: &Declared,
    platform: Platform,
) -> Result<(), ConfigError> {
    let layers = layers(declared, platform);
    check_packages(ctx, &layers)?;
    let [(_, top), (_, block)] = &layers;
    if let Some(phase) = top.steps.keys().find(|p| block.steps.contains_key(p)) {
        return Err(ConfigError::StepTwice {
            path: ctx.file.to_path_buf(),
            phase: *phase,
            platform,
        });
    }
    let unit_files = declared.unit_files_on(platform);
    for (prefix, items) in &layers {
        check_units_not_tracked(ctx, prefix, &items.track, &unit_files)?;
    }
    Ok(())
}

/// A module lists each package once on a platform: a repeat (in one list, or in the top
/// level and the block) or a name under two sources is an error.
fn check_packages(ctx: &Ctx<'_>, layers: &[(String, Items)]) -> Result<(), ConfigError> {
    let mut seen: HashMap<&str, String> = HashMap::new();
    for (prefix, items) in layers {
        let mut index: HashMap<Source, usize> = HashMap::new();
        for p in &items.packages {
            let i = index.entry(p.source).or_default();
            let list = format!("{prefix}packages.{}", p.source);
            let key = format!("{list}[{i}]");
            *i += 1;
            match seen.get(p.name.as_str()) {
                Some(first) if *first == list => {
                    return Err(ctx.invalid(key, format!("duplicate package {:?}", p.name)));
                }
                Some(first) => {
                    return Err(ctx.invalid(
                        key,
                        format!("package {:?} is also listed in `{first}`", p.name),
                    ));
                }
                None => {
                    seen.insert(&p.name, list);
                }
            }
        }
    }
    Ok(())
}

fn is_blank_or_spaced(s: &str) -> bool {
    s.is_empty() || s.chars().any(char::is_whitespace)
}

/// Parse `~/rel` or `/rel` into a normalized `TrackedPath`.
fn tracked_path(raw: &str) -> Result<TrackedPath, String> {
    let (rest, make): (&str, fn(PathBuf) -> TrackedPath) =
        if let Some(rest) = raw.strip_prefix("~/") {
            (rest, TrackedPath::Home)
        } else if let Some(rest) = raw.strip_prefix('/') {
            (rest, TrackedPath::Root)
        } else {
            return Err(format!("path {raw:?} must start with `~/` or `/`"));
        };

    let mut normalized = PathBuf::new();
    for component in Path::new(rest).components() {
        match component {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir | Component::RootDir => {}
            Component::ParentDir => {
                return Err(format!("path {raw:?} must not contain `..`"));
            }
            Component::Prefix(_) => return Err(format!("path {raw:?} is not a unix path")),
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(format!(
            "path {raw:?} must name something below `~` or `/`, not the directory itself"
        ));
    }
    Ok(make(normalized))
}

/// Check that `script` is a file inside `module_dir`; return it relative to `module_dir`.
fn script_path(module_dir: &Path, script: &str) -> Result<PathBuf, String> {
    let rel = Path::new(script);
    if script.is_empty() {
        return Err("script path must not be empty".to_owned());
    }
    if rel.is_absolute() {
        return Err(format!(
            "script {script:?} must be relative to the module directory"
        ));
    }
    let base = module_dir
        .canonicalize()
        .map_err(|e| format!("cannot resolve the module directory: {e}"))?;
    let full = base
        .join(rel)
        .canonicalize()
        .map_err(|e| format!("script {script:?} not found in the module directory: {e}"))?;
    if !full.starts_with(&base) {
        return Err(format!("script {script:?} escapes the module directory"));
    }
    if !full.is_file() {
        return Err(format!("script {script:?} is not a file"));
    }
    Ok(rel.to_path_buf())
}

/// The files in `<dir>/units/`: only `system/`, `user/`, `daemon/` and `agent/` folders may
/// be there, holding regular files and folders (drop-ins). Symlinks and special files are
/// errors. Sorted.
fn unit_files(dir: &Path) -> Result<Vec<UnitFile>, ConfigError> {
    let units = dir.join(UNITS_DIR);
    let layout = |path: &Path, message: &str| ConfigError::UnitsLayout {
        path: path.to_path_buf(),
        message: message.to_owned(),
    };
    let read_err = |path: &Path| {
        let path = path.to_path_buf();
        move |source: io::Error| ConfigError::Read { path, source }
    };
    match fs::symlink_metadata(&units) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(read_err(&units)(e)),
        Ok(meta) if !meta.file_type().is_dir() => {
            return Err(layout(&units, "must be a real directory"));
        }
        Ok(_) => {}
    }
    let mut out = Vec::new();
    let mut entries: Vec<_> = fs::read_dir(&units)
        .map_err(read_err(&units))?
        .collect::<Result<_, _>>()
        .map_err(read_err(&units))?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let Some(scope) = UnitScope::ALL
            .into_iter()
            .find(|s| entry.file_name() == s.name())
        else {
            return Err(layout(
                &path,
                "only `system/`, `user/`, `daemon/` and `agent/` folders are allowed in units/",
            ));
        };
        if !entry.file_type().map_err(read_err(&path))?.is_dir() {
            return Err(layout(&path, "must be a real directory"));
        }
        for item in WalkDir::new(&path)
            .min_depth(1)
            .follow_links(false)
            .sort_by_file_name()
        {
            let item = item.map_err(|source| ConfigError::Walk {
                path: path.clone(),
                source,
            })?;
            let ft = item.file_type();
            if ft.is_dir() {
                continue;
            }
            if ft.is_symlink() {
                return Err(layout(
                    item.path(),
                    "symlinks are not allowed in units/: put the real file here",
                ));
            }
            if !ft.is_file() {
                return Err(layout(item.path(), "not a regular file"));
            }
            if let Ok(rel) = item.path().strip_prefix(&path) {
                out.push(UnitFile {
                    scope,
                    rel: rel.to_path_buf(),
                });
            }
        }
    }
    out.sort();
    Ok(out)
}

/// A `[units]` entry naming a unit (or an instance of a template) this module ships only in
/// another scope's folder is listed under the wrong scope. `prefix` is the key prefix of
/// the layer `units` come from.
fn check_unit_scopes(
    ctx: &Ctx<'_>,
    prefix: &str,
    units: &[UnitSpec],
    files: &[UnitFile],
) -> Result<(), ConfigError> {
    let ships = |scope: UnitScope, name: &str| {
        files
            .iter()
            .any(|f| f.scope == scope && f.rel.as_os_str() == name)
    };
    let mut index: HashMap<UnitScope, usize> = HashMap::new();
    for unit in units {
        let i = index.entry(unit.scope).or_default();
        let key = format!("{prefix}units.{}[{i}]", unit.scope);
        *i += 1;
        let names: Vec<String> = std::iter::once(unit.name.clone())
            .chain(naming(unit.scope).template_of(&unit.name))
            .collect();
        if names.iter().any(|n| ships(unit.scope, n)) {
            continue;
        }
        let elsewhere = UnitScope::ALL
            .into_iter()
            .filter(|s| *s != unit.scope)
            .find_map(|s| names.iter().find(|n| ships(s, n)).map(|n| (s, n)));
        if let Some((other, there)) = elsewhere {
            return Err(ctx.invalid(
                key,
                format!(
                    "`{there}` is in {UNITS_DIR}/{other}/, not {UNITS_DIR}/{}/; list `{}` under \
                     `units.{other}`",
                    unit.scope, unit.name
                ),
            ));
        }
    }
    Ok(())
}

/// A unit file must not also be covered by one of the module's own `track` entries.
/// `prefix` is the key prefix of the layer `track` comes from.
fn check_units_not_tracked(
    ctx: &Ctx<'_>,
    prefix: &str,
    track: &[TrackedPath],
    files: &[UnitFile],
) -> Result<(), ConfigError> {
    for (i, t) in track.iter().enumerate() {
        if let Some(f) = files
            .iter()
            .find(|f| f.tracked().is_within(t) || t.is_within(&f.tracked()))
        {
            return Err(ctx.invalid(
                format!("{prefix}files.track[{i}]"),
                format!(
                    "{t} overlaps {} from {}: unit files are tracked from units/, do not \
                     also list them in `track`",
                    f.tracked(),
                    f.shown()
                ),
            ));
        }
    }
    Ok(())
}
