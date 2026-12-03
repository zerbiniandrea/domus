//! Turn raw serde structs into validated `model` types.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use walkdir::WalkDir;

use super::ConfigError;
use super::raw::{RawModule, RawPackages, RawProfile, RawScript, StringOr};
use crate::model::{
    Module, ModuleName, PackageSpec, Phase, Profile, Source, Step, TrackedPath, UNITS_DIR,
    UnitFile, UnitScope, UnitSpec, template_of,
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

    fn units(
        &self,
        key: &str,
        names: Vec<String>,
        scope: UnitScope,
    ) -> Result<Vec<UnitSpec>, ConfigError> {
        names
            .into_iter()
            .enumerate()
            .map(|(i, name)| {
                if is_blank_or_spaced(&name) {
                    Err(self.invalid(format!("{key}[{i}]"), format!("invalid unit name {name:?}")))
                } else {
                    Ok(UnitSpec { name, scope })
                }
            })
            .collect()
    }

    /// Flatten `[packages]` (pacman, then aur, then flatpak). Names must be non-empty
    /// without whitespace, and listed once per module: a repeat in the same list or a name
    /// under two sources is an error.
    fn packages(&self, raw: RawPackages) -> Result<Vec<PackageSpec>, ConfigError> {
        let mut seen: HashMap<String, Source> = HashMap::new();
        let mut packages = Vec::new();
        for (source, names) in [
            (Source::Pacman, raw.pacman),
            (Source::Aur, raw.aur),
            (Source::Flatpak, raw.flatpak),
        ] {
            for (i, name) in names.into_iter().enumerate() {
                let key = format!("packages.{source}[{i}]");
                if is_blank_or_spaced(&name) {
                    return Err(self.invalid(key, format!("invalid package name {name:?}")));
                }
                match seen.get(&name) {
                    Some(&first) if first == source => {
                        return Err(self.invalid(key, format!("duplicate package {name:?}")));
                    }
                    Some(&first) => {
                        return Err(self.invalid(
                            key,
                            format!("package {name:?} is also listed in `packages.{first}`"),
                        ));
                    }
                    None => {
                        seen.insert(name.clone(), source);
                    }
                }
                packages.push(PackageSpec { name, source });
            }
        }
        Ok(packages)
    }

    fn step(
        &self,
        key: &str,
        module_dir: &Path,
        raw: StringOr<RawScript>,
    ) -> Result<Step, ConfigError> {
        match raw {
            StringOr::String(cmd) if cmd.trim().is_empty() => {
                Err(self.invalid(key, "inline command must not be empty"))
            }
            StringOr::String(cmd) => Ok(Step::Inline(cmd)),
            StringOr::Table(RawScript { script }) => script_path(module_dir, &script)
                .map(Step::Script)
                .map_err(|why| self.invalid(format!("{key}.script"), why)),
        }
    }
}

/// Validate `domus.toml`.
pub(super) fn profile(file: &Path, raw: RawProfile) -> Result<Profile, ConfigError> {
    let ctx = Ctx { file };
    let aur_helper = raw
        .aur_helper
        .map(|helper| {
            if is_plain_command(&helper) {
                Ok(helper)
            } else {
                Err(ctx.invalid(
                    "aur_helper",
                    format!(
                        "{helper:?} must be a plain command name (no spaces or slashes), \
                         e.g. \"paru\" or \"yay\""
                    ),
                ))
            }
        })
        .transpose()?;
    Ok(Profile {
        disabled: ctx.module_names("disabled", raw.disabled)?,
        aur_helper,
    })
}

/// A command name looked up in `PATH`: non-empty, no whitespace, no `/`, not an option.
fn is_plain_command(s: &str) -> bool {
    !is_blank_or_spaced(s) && !s.contains('/') && !s.starts_with('-')
}

/// Validate a `module.toml` found in `dir` (absolute).
pub(super) fn module(
    name: ModuleName,
    dir: PathBuf,
    file: &Path,
    raw: RawModule,
) -> Result<Module, ConfigError> {
    let ctx = Ctx { file };

    if raw.description.trim().is_empty() {
        return Err(ctx.invalid(
            "description",
            "must not be empty: say why this module exists",
        ));
    }

    let packages = ctx.packages(raw.packages)?;

    let mut units = ctx.units("units.system", raw.units.system, UnitScope::System)?;
    units.extend(ctx.units("units.user", raw.units.user, UnitScope::User)?);

    let unit_files = unit_files(&dir)?;
    check_unit_scopes(&ctx, &units, &unit_files)?;
    let track = ctx.tracked_paths("files.track", raw.files.track)?;
    check_units_not_tracked(&ctx, &track, &unit_files)?;

    let mut steps = BTreeMap::new();
    if let Some(step) = raw.steps.prepare {
        steps.insert(Phase::Prepare, ctx.step("steps.prepare", &dir, step)?);
    }
    if let Some(step) = raw.steps.system {
        steps.insert(Phase::System, ctx.step("steps.system", &dir, step)?);
    }
    if let Some(step) = raw.steps.session {
        steps.insert(Phase::Session, ctx.step("steps.session", &dir, step)?);
    }

    Ok(Module {
        requires: ctx.module_names("requires", raw.requires)?,
        after: ctx.module_names("after", raw.after)?,
        packages,
        track,
        generated: ctx.tracked_paths("files.generated", raw.files.generated)?,
        units,
        unit_files,
        steps,
        description: raw.description,
        name,
        dir,
    })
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

/// The files in `<dir>/units/`: only `user/` and `system/` folders may be there, holding
/// regular files and folders (drop-ins). Symlinks and special files are errors. Sorted.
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
        let scope = match entry.file_name().to_str() {
            Some("user") => UnitScope::User,
            Some("system") => UnitScope::System,
            _ => {
                return Err(layout(
                    &path,
                    "only `user/` and `system/` folders are allowed in units/",
                ));
            }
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
/// the *other* scope's folder is listed under the wrong scope.
fn check_unit_scopes(
    ctx: &Ctx<'_>,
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
        let key = format!("units.{}[{i}]", unit.scope);
        *i += 1;
        let other = match unit.scope {
            UnitScope::System => UnitScope::User,
            UnitScope::User => UnitScope::System,
        };
        let names: Vec<String> = std::iter::once(unit.name.clone())
            .chain(template_of(&unit.name))
            .collect();
        let here = names.iter().any(|n| ships(unit.scope, n));
        if let Some(there) = names.iter().find(|n| ships(other, n))
            && !here
        {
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
fn check_units_not_tracked(
    ctx: &Ctx<'_>,
    track: &[TrackedPath],
    files: &[UnitFile],
) -> Result<(), ConfigError> {
    for (i, t) in track.iter().enumerate() {
        if let Some(f) = files
            .iter()
            .find(|f| f.tracked().is_within(t) || t.is_within(&f.tracked()))
        {
            return Err(ctx.invalid(
                format!("files.track[{i}]"),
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
