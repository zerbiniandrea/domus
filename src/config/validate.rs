//! Turn raw serde structs into validated `model` types.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use super::ConfigError;
use super::raw::{RawModule, RawProfile, RawScript, StringOr};
use crate::model::{
    Module, ModuleName, PackageSpec, Phase, Profile, Source, Step, TrackedPath, UnitScope, UnitSpec,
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
    Ok(Profile {
        requires: ctx.module_names("requires", raw.requires)?,
    })
}

/// Validate a `module.toml` found in `dir` (absolute).
pub(super) fn module(
    name: ModuleName,
    dir: PathBuf,
    file: &Path,
    raw: RawModule,
) -> Result<Module, ConfigError> {
    let ctx = Ctx { file };

    if raw.why.trim().is_empty() {
        return Err(ctx.invalid("why", "must not be empty: say why this module exists"));
    }

    let packages = raw
        .packages
        .into_iter()
        .enumerate()
        .map(|(i, pkg)| {
            let (name, source) = match pkg {
                StringOr::String(name) => (name, Source::Pacman),
                StringOr::Table(t) => (t.name, t.from),
            };
            if is_blank_or_spaced(&name) {
                Err(ctx.invalid(
                    format!("packages[{i}]"),
                    format!("invalid package name {name:?}"),
                ))
            } else {
                Ok(PackageSpec { name, source })
            }
        })
        .collect::<Result<_, _>>()?;

    let mut units = ctx.units("units.system", raw.units.system, UnitScope::System)?;
    units.extend(ctx.units("units.user", raw.units.user, UnitScope::User)?);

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
        track: ctx.tracked_paths("files.track", raw.files.track)?,
        generated: ctx.tracked_paths("files.generated", raw.files.generated)?,
        units,
        steps,
        why: raw.why,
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
