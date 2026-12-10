//! Parse and validate `domus.toml` and every `module.toml` under `modules/`.
//!
//! See docs/src/concepts.md and docs/src/modules.md.

mod raw;
#[cfg(test)]
mod tests;
mod validate;

pub(crate) use validate::parse_version;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use walkdir::WalkDir;

use crate::model::{
    Config, Items, Module, ModuleName, Platform, Profile, Source, StepPhase, TrackedPath, UNITS_DIR,
};

/// File name of the machine profile, at the config root.
pub const PROFILE_FILE: &str = "domus.toml";
/// Directory holding the modules, at the config root.
pub const MODULES_DIR: &str = "modules";
/// File name marking a module directory.
pub const MODULE_FILE: &str = "module.toml";
/// A module's tracked-file payload directory; never scanned for modules.
pub const FILES_DIR: &str = "files";
/// A module's payload folders: never scanned for modules.
const PAYLOAD_DIRS: [&str; 2] = [FILES_DIR, UNITS_DIR];

/// Why a config directory could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// No `domus.toml` at the config directory (or no directory at all).
    #[error("no domus config at {} (no {PROFILE_FILE} there)", dir.display())]
    NoConfig { dir: PathBuf },
    /// The config directory itself is unreadable.
    #[error("cannot access config directory {}", path.display())]
    ConfigDir {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// A config file could not be read.
    #[error("cannot read {}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// A config file is not valid TOML or does not match the expected schema.
    #[error("invalid {}: {error}{}", path.display(), hint.map_or_default(|h| format!("hint: {h}\n")))]
    Parse {
        path: PathBuf,
        /// Boxed: toml's error is large and would bloat every `Result`.
        error: Box<toml::de::Error>,
        /// Printed after the error, for mistakes with a known fix.
        hint: Option<&'static str>,
    },
    /// Walking `modules/` failed.
    #[error("cannot scan {}", path.display())]
    Walk {
        path: PathBuf,
        #[source]
        source: walkdir::Error,
    },
    /// A `module.toml` sits directly in `modules/`, so it would have no name of its own.
    #[error("{} must be inside a module folder, not directly in {MODULES_DIR}/", path.display())]
    ModuleAtRoot { path: PathBuf },
    /// A module folder's name is not valid UTF-8.
    #[error("module folder name is not valid UTF-8: {}", path.display())]
    NonUtf8Name { path: PathBuf },
    /// A module folder contains another module folder.
    #[error(
        "module folder {} is nested inside module folder {}; module folders cannot contain other modules",
        inner.display(),
        outer.display()
    )]
    NestedModule { outer: PathBuf, inner: PathBuf },
    /// Two module folders share the same (leaf) name.
    #[error("duplicate module `{name}`: {} and {}", first.display(), second.display())]
    DuplicateModule {
        name: ModuleName,
        first: PathBuf,
        second: PathBuf,
    },
    /// `domus.toml` still has the `requires` key of the old enable model.
    #[error(
        "{}: `requires` was removed from domus.toml: every module under {MODULES_DIR}/ is \
         enabled; put `disabled = true` in a module's {MODULE_FILE} to turn it off",
        path.display()
    )]
    ProfileRequires { path: PathBuf },
    /// `domus.toml` still has the `disabled` list: disabling is now per module.
    #[error(
        "{}: `disabled` moved to the modules: put `disabled = true` in each module's \
         {MODULE_FILE}{}",
        path.display(),
        fmt_listed(names)
    )]
    ProfileDisabled {
        path: PathBuf,
        /// The names the old list contained, when it was a list of strings.
        names: Vec<String>,
    },
    /// A `module.toml` still has the old `why` key.
    #[error("{}: `why` was renamed to `description`", path.display())]
    ModuleWhy { path: PathBuf },
    /// A `module.toml` still has `packages` as an array.
    #[error(
        "{}: `packages` is now a table: [packages] pacman = [...], aur = [...], flatpak = [...]",
        path.display()
    )]
    ModulePackagesArray { path: PathBuf },
    /// Enabled modules list AUR packages but `domus.toml` names no AUR helper.
    #[error(
        "{}: {} AUR packages: set `aur_helper` in domus.toml (e.g. \"paru\" or \"yay\")",
        path.display(),
        fmt_aur_modules(modules)
    )]
    AurHelperMissing {
        /// `domus.toml`.
        path: PathBuf,
        /// The enabled modules listing AUR packages, sorted.
        modules: Vec<ModuleName>,
    },
    /// A module's `units/` folder has something other than unit files in `user/` and
    /// `system/`.
    #[error("{}: {message}", path.display())]
    UnitsLayout { path: PathBuf, message: String },
    /// Two enabled modules track the same file (or one tracks a directory containing a
    /// path the other tracks).
    #[error(
        "module `{}` tracks {} ({}) and module `{}` tracks {} ({}): a file can belong to one \
         module only",
        first.module, first.path, first.via, second.module, second.path, second.via
    )]
    Overlap {
        first: Box<Claim>,
        second: Box<Claim>,
    },
    /// A step phase is set both at the top level and in a platform block.
    #[error(
        "{}: steps.{phase} is set at the top level and in platform.{platform}: keep one (a \
         shared script can branch on $DOMUS_PLATFORM)",
        path.display()
    )]
    StepTwice {
        path: PathBuf,
        phase: StepPhase,
        platform: Platform,
    },
    /// A module requires, on a platform it runs on, a module that does not run there.
    #[error(
        "module `{module}` requires `{required}`, which does not run on {platform} \
         (platforms = {})",
        validate::fmt_platforms(platforms)
    )]
    RequiresOtherPlatform {
        module: ModuleName,
        required: ModuleName,
        platform: Platform,
        /// The required module's `platforms`.
        platforms: Vec<Platform>,
    },
    /// A module requires a module that runs only on some machines, and may itself run on
    /// others.
    #[error(
        "module `{module}` requires `{required}`, which runs only on some machines \
         (machines = {}): give `{module}` a `machines` list within those",
        fmt_machines(machines)
    )]
    RequiresOtherMachine {
        module: ModuleName,
        required: ModuleName,
        /// The required module's `machines`.
        machines: Vec<String>,
    },
    /// Two modules define a token of the same name; tracked paths name a token without
    /// their module, so a name means one token.
    #[error(
        "{} and {} both define `tokens.{name}`: rename one of them",
        first.display(),
        second.display()
    )]
    TokenTwice {
        name: String,
        /// The `module.toml` of each module.
        first: PathBuf,
        second: PathBuf,
    },
    /// A value parsed fine but is semantically invalid.
    #[error("{}: `{key}`: {message}", path.display())]
    Invalid {
        /// The offending file.
        path: PathBuf,
        /// Dotted key, e.g. `files.track[2]`.
        key: String,
        /// What is wrong, quoting the value where useful.
        message: String,
    },
}

/// A path a module tracks, and where it comes from (for [`ConfigError::Overlap`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub module: ModuleName,
    pub path: TrackedPath,
    /// `files.track` or `units/<scope>/<rel>`.
    pub via: String,
}

/// ` (it listed `a`, `b`)`, or nothing when no names are known.
/// `["desktop", "laptop"]`, as written in `machines`.
fn fmt_machines(list: &[String]) -> String {
    let names: Vec<String> = list.iter().map(|m| format!("\"{m}\"")).collect();
    format!("[{}]", names.join(", "))
}

fn fmt_listed(names: &[String]) -> String {
    if names.is_empty() {
        String::new()
    } else {
        let names = names
            .iter()
            .map(|n| format!("`{n}`"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(" (it listed {names})")
    }
}

/// "module `a` lists" / "modules `a`, `b` list".
fn fmt_aur_modules(modules: &[ModuleName]) -> String {
    let names = modules
        .iter()
        .map(|m| format!("`{m}`"))
        .collect::<Vec<_>>()
        .join(", ");
    if modules.len() == 1 {
        format!("module {names} lists")
    } else {
        format!("modules {names} list")
    }
}

/// Load and validate the config directory `dir`, for every platform; the modules' effective
/// fields are those of `platform`.
///
/// Reads `<dir>/domus.toml` and every `module.toml` found at any depth under
/// `<dir>/modules/` (a missing `modules/` means no modules). All paths in the result are
/// absolute, rooted at the canonicalized `dir`.
pub fn load(dir: &Path, platform: Platform) -> Result<Config, ConfigError> {
    let no_config = || ConfigError::NoConfig {
        dir: dir.to_path_buf(),
    };
    let dir = dir.canonicalize().map_err(|source| {
        if source.kind() == io::ErrorKind::NotFound {
            no_config()
        } else {
            ConfigError::ConfigDir {
                path: dir.to_path_buf(),
                source,
            }
        }
    })?;

    let profile_path = dir.join(PROFILE_FILE);
    let raw_profile = parse_profile(&profile_path).map_err(|err| match err {
        ConfigError::Read { source, .. } if source.kind() == io::ErrorKind::NotFound => no_config(),
        err => err,
    })?;
    let profile = validate::profile(&profile_path, raw_profile)?;

    let mut modules = BTreeMap::new();
    for (name, module_dir) in discover(&dir.join(MODULES_DIR))? {
        let file = module_dir.join(MODULE_FILE);
        let raw = parse_module(&file)?;
        let module = validate::module(name.clone(), module_dir, &file, raw, platform)?;
        modules.insert(name, module);
    }
    check_after_targets(&modules)?;
    check_requires(&modules)?;
    check_aur_helper(&profile_path, &profile, &modules, platform)?;
    check_overlaps(&modules)?;
    check_token_names(&modules)?;

    Ok(Config {
        dir,
        profile,
        platform,
        machine: None,
        modules,
    })
}

/// No two modules define a token of the same name, disabled modules included: enabling one
/// must not change what a path means.
fn check_token_names(modules: &BTreeMap<ModuleName, Module>) -> Result<(), ConfigError> {
    let mut seen: BTreeMap<&str, &Module> = BTreeMap::new();
    for module in modules.values() {
        for name in module.tokens.keys() {
            if let Some(first) = seen.insert(name, module) {
                return Err(ConfigError::TokenTwice {
                    name: name.clone(),
                    first: first.dir.join(MODULE_FILE),
                    second: module.dir.join(MODULE_FILE),
                });
            }
        }
    }
    Ok(())
}

/// Read and deserialize a TOML file.
fn parse_file<T: DeserializeOwned>(path: &Path) -> Result<T, ConfigError> {
    parse_str(path, &read_file(path)?)
}

fn read_file(path: &Path) -> Result<String, ConfigError> {
    fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.to_path_buf(),
        source,
    })
}

/// Deserialize `text`, read from `path`.
fn parse_str<T: DeserializeOwned>(path: &Path, text: &str) -> Result<T, ConfigError> {
    toml::from_str(text).map_err(|error| ConfigError::Parse {
        path: path.to_path_buf(),
        hint: duplicate_platform_hint(text, &error),
        error: Box::new(error),
    })
}

/// TOML forbids defining a table twice, an easy mistake with `[platform.<name>]` blocks.
fn duplicate_platform_hint(text: &str, error: &toml::de::Error) -> Option<&'static str> {
    if !error.message().contains("duplicate key") {
        return None;
    }
    let start = error.span()?.start;
    // The table the duplicate is in: the last header at or before the error.
    let header = text
        .get(..start)?
        .lines()
        .chain(text.get(start..)?.lines().take(1))
        .filter(|l| l.trim_start().starts_with('['))
        .last()?;
    header
        .trim_start()
        .trim_start_matches('[')
        .trim_start()
        .starts_with("platform")
        .then_some(
            "write one [platform.<name>] header per platform, with dotted keys under it \
             (packages.flatpak = [...], steps.system = \"...\")",
        )
}

/// Read `domus.toml`. Leftover keys of older formats (`requires`, `disabled`) get dedicated
/// errors explaining the current model instead of serde's generic "unknown field", and a
/// `min_version` newer than this domus is reported before any other error.
fn parse_profile(path: &Path) -> Result<raw::RawProfile, ConfigError> {
    parse_file(path).map_err(|err| {
        let Some(table) = fs::read_to_string(path)
            .ok()
            .and_then(|text| toml::from_str::<toml::Table>(&text).ok())
        else {
            return err;
        };
        // A config for a newer domus may use keys this one does not know.
        if let Some(Err(too_new)) = table
            .get("min_version")
            .and_then(toml::Value::as_str)
            .map(|required| validate::check_min_version(path, required))
        {
            return too_new;
        }
        if table.contains_key("requires") {
            ConfigError::ProfileRequires {
                path: path.to_path_buf(),
            }
        } else if let Some(disabled) = table.get("disabled") {
            let names = disabled
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            ConfigError::ProfileDisabled {
                path: path.to_path_buf(),
                names,
            }
        } else {
            err
        }
    })
}

/// Read a `module.toml`. Keys from the old format (`why`, `packages` as an array) get
/// dedicated errors explaining the new one. Checked before deserializing: serde would
/// otherwise accept an array for the `[packages]` struct (as a tuple).
fn parse_module(path: &Path) -> Result<raw::RawModule, ConfigError> {
    let text = read_file(path)?;
    if let Ok(table) = toml::from_str::<toml::Table>(&text) {
        if table.contains_key("why") {
            return Err(ConfigError::ModuleWhy {
                path: path.to_path_buf(),
            });
        }
        if table.get("packages").is_some_and(toml::Value::is_array) {
            return Err(ConfigError::ModulePackagesArray {
                path: path.to_path_buf(),
            });
        }
    }
    parse_str(path, &text)
}

/// Directories discovery never descends into: hidden ones (`.git`, …) and a module's
/// `files/` payload, whose tracked copies may legitimately be named `module.toml`.
fn is_skipped_dir(entry: &walkdir::DirEntry) -> bool {
    if !entry.file_type().is_dir() {
        return false;
    }
    let name = entry.file_name();
    if name.as_encoded_bytes().starts_with(b".") {
        return true;
    }
    PAYLOAD_DIRS.iter().any(|d| name == *d)
        && entry
            .path()
            .parent()
            .is_some_and(|parent| parent.join(MODULE_FILE).is_file())
}

/// The top level and every platform block of `module`, with their key prefixes.
fn all_layers(module: &Module) -> impl Iterator<Item = (String, &Items)> {
    std::iter::once((String::new(), &module.declared.top)).chain(
        module
            .declared
            .blocks
            .iter()
            .map(|(p, items)| (validate::block_prefix(*p), items)),
    )
}

/// Every `after` entry (top level and blocks) must name an existing module (enabled or
/// not), to catch typos.
fn check_after_targets(modules: &BTreeMap<ModuleName, Module>) -> Result<(), ConfigError> {
    for module in modules.values() {
        for (prefix, items) in all_layers(module) {
            for (i, target) in items.after.iter().enumerate() {
                if !modules.contains_key(target) {
                    return Err(ConfigError::Invalid {
                        path: module.dir.join(MODULE_FILE),
                        key: format!("{prefix}after[{i}]"),
                        message: format!("unknown module `{target}`"),
                    });
                }
            }
        }
    }
    Ok(())
}

/// On every platform a module runs on, each `requires` entry must name an existing module
/// that also runs there. (Whether it is disabled is checked by [`crate::graph`].)
fn check_requires(modules: &BTreeMap<ModuleName, Module>) -> Result<(), ConfigError> {
    for module in modules.values() {
        for (prefix, items) in all_layers(module) {
            for (i, target) in items.requires.iter().enumerate() {
                if !modules.contains_key(target) {
                    return Err(ConfigError::Invalid {
                        path: module.dir.join(MODULE_FILE),
                        key: format!("{prefix}requires[{i}]"),
                        message: format!("unknown module `{target}`"),
                    });
                }
            }
        }
        for platform in module.targets() {
            let effective = module.declared.effective(platform);
            check_requires_machines(module, &effective.requires, modules)?;
            for target in &effective.requires {
                let required = &modules[target];
                if !required.runs_on(platform) {
                    return Err(ConfigError::RequiresOtherPlatform {
                        module: module.name.clone(),
                        required: target.clone(),
                        platform,
                        platforms: required.platforms.clone().unwrap_or_default(),
                    });
                }
            }
        }
    }
    Ok(())
}

/// A module that requires another must run only on machines where the other runs.
fn check_requires_machines(
    module: &Module,
    requires: &[ModuleName],
    modules: &BTreeMap<ModuleName, Module>,
) -> Result<(), ConfigError> {
    for target in requires {
        let required = &modules[target];
        let Some(theirs) = &required.machines else {
            continue;
        };
        let covered = module
            .machines
            .as_ref()
            .is_some_and(|ours| ours.iter().all(|m| theirs.contains(m)));
        if !covered {
            return Err(ConfigError::RequiresOtherMachine {
                module: module.name.clone(),
                required: target.clone(),
                machines: theirs.clone(),
            });
        }
    }
    Ok(())
}

/// Enabled modules of `platform` listing AUR packages need `aur_helper`: there is no
/// hidden default.
fn check_aur_helper(
    file: &Path,
    profile: &Profile,
    modules: &BTreeMap<ModuleName, Module>,
    platform: Platform,
) -> Result<(), ConfigError> {
    if profile.aur_helper.is_some() {
        return Ok(());
    }
    let listing: Vec<ModuleName> = modules
        .values()
        .filter(|m| !m.disabled && m.runs_on(platform))
        .filter(|m| m.packages.iter().any(|p| p.source == Source::Aur))
        .map(|m| m.name.clone())
        .collect();
    if listing.is_empty() {
        Ok(())
    } else {
        Err(ConfigError::AurHelperMissing {
            path: file.to_path_buf(),
            modules: listing,
        })
    }
}

/// On each platform, no path may be claimed by two enabled modules running there, through
/// `track` or `units/`: equal paths, or one inside the other (a tracked directory
/// containing another module's file). A path inside one of the outer module's `generated`
/// entries is not claimed by it, so it may belong to another module.
fn check_overlaps(modules: &BTreeMap<ModuleName, Module>) -> Result<(), ConfigError> {
    for platform in Platform::ALL {
        check_overlaps_on(modules, platform)?;
    }
    Ok(())
}

fn check_overlaps_on(
    modules: &BTreeMap<ModuleName, Module>,
    platform: Platform,
) -> Result<(), ConfigError> {
    // (the claiming module's effective `generated`, claim)
    let mut claims: Vec<(Vec<TrackedPath>, Claim)> = Vec::new();
    for m in modules
        .values()
        .filter(|m| !m.disabled && m.runs_on(platform))
    {
        let generated = m.declared.effective(platform).generated;
        for (prefix, items) in validate::layers(&m.declared, platform) {
            for t in items.track {
                let claim = Claim {
                    module: m.name.clone(),
                    path: t,
                    via: format!("{prefix}files.track"),
                };
                claims.push((generated.clone(), claim));
            }
        }
        for u in m.declared.unit_files_on(platform) {
            let claim = Claim {
                module: m.name.clone(),
                path: u.tracked(),
                via: u.shown(),
            };
            claims.push((generated.clone(), claim));
        }
    }
    let covers = |(generated, outer): &(Vec<TrackedPath>, Claim), inner: &Claim| {
        inner.path.is_within(&outer.path) && !generated.iter().any(|g| inner.path.is_within(g))
    };
    for (i, a) in claims.iter().enumerate() {
        for b in &claims[i + 1..] {
            if a.1.module != b.1.module
                && modules[&a.1.module].shares_a_machine(&modules[&b.1.module])
                && (covers(a, &b.1) || covers(b, &a.1))
            {
                return Err(ConfigError::Overlap {
                    first: Box::new(a.1.clone()),
                    second: Box::new(b.1.clone()),
                });
            }
        }
    }
    Ok(())
}

/// Find every module folder under `root`, keyed (and thus sorted) by module name.
fn discover(root: &Path) -> Result<BTreeMap<ModuleName, PathBuf>, ConfigError> {
    if !root.is_dir() {
        return Ok(BTreeMap::new());
    }

    let mut dirs = BTreeSet::new();
    let walker = WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !is_skipped_dir(e));
    for entry in walker {
        let entry = entry.map_err(|source| ConfigError::Walk {
            path: root.to_path_buf(),
            source,
        })?;
        if !entry.file_type().is_file() || entry.file_name() != MODULE_FILE {
            continue;
        }
        if entry.depth() == 1 {
            return Err(ConfigError::ModuleAtRoot {
                path: entry.into_path(),
            });
        }
        if let Some(dir) = entry.path().parent() {
            dirs.insert(dir.to_path_buf());
        }
    }

    for inner in &dirs {
        let outer = inner
            .ancestors()
            .skip(1)
            .take_while(|a| *a != root)
            .find(|a| dirs.contains(*a));
        if let Some(outer) = outer {
            return Err(ConfigError::NestedModule {
                outer: outer.to_path_buf(),
                inner: inner.clone(),
            });
        }
    }

    let mut modules: BTreeMap<ModuleName, PathBuf> = BTreeMap::new();
    for dir in dirs {
        let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
            return Err(ConfigError::NonUtf8Name { path: dir });
        };
        let name = ModuleName(name.to_owned());
        if let Some(first) = modules.get(&name) {
            return Err(ConfigError::DuplicateModule {
                name,
                first: first.clone(),
                second: dir,
            });
        }
        modules.insert(name, dir);
    }
    Ok(modules)
}
