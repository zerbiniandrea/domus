//! Parse and validate `domus.toml` and every `module.toml` under `modules/`.
//!
//! See DESIGN.md, "Config layout".

mod raw;
#[cfg(test)]
mod tests;
mod validate;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use walkdir::WalkDir;

use crate::model::{Config, Module, ModuleName};

/// File name of the machine profile, at the config root.
pub const PROFILE_FILE: &str = "domus.toml";
/// Directory holding the modules, at the config root.
pub const MODULES_DIR: &str = "modules";
/// File name marking a module directory.
pub const MODULE_FILE: &str = "module.toml";
/// A module's tracked-file payload directory; never scanned for modules.
pub const FILES_DIR: &str = "files";

/// Why a config directory could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The config directory itself is missing or unreadable.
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
    #[error("invalid {}: {error}", path.display())]
    Parse {
        path: PathBuf,
        /// Boxed: toml's error is large and would bloat every `Result`.
        error: Box<toml::de::Error>,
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
    /// Two module folders share the same (leaf) name.
    #[error("duplicate module `{name}`: {} and {}", first.display(), second.display())]
    DuplicateModule {
        name: ModuleName,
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

/// Load and validate the config directory `dir`.
///
/// Reads `<dir>/domus.toml` and every `module.toml` found at any depth under
/// `<dir>/modules/` (a missing `modules/` means no modules). A module folder inside another
/// module folder is that module's child: the parent requires it implicitly. All paths in the
/// result are absolute, rooted at the canonicalized `dir`.
pub fn load(dir: &Path) -> Result<Config, ConfigError> {
    let dir = dir
        .canonicalize()
        .map_err(|source| ConfigError::ConfigDir {
            path: dir.to_path_buf(),
            source,
        })?;

    let profile_path = dir.join(PROFILE_FILE);
    let profile = validate::profile(&profile_path, parse_file(&profile_path)?)?;

    let found = discover(&dir.join(MODULES_DIR))?;
    let mut modules = BTreeMap::new();
    for (name, module_dir) in &found {
        let file = module_dir.join(MODULE_FILE);
        let raw = parse_file(&file)?;
        let mut module = validate::module(name.clone(), module_dir.clone(), &file, raw)?;
        for child in children(name, &found) {
            if !module.requires.contains(&child) {
                module.requires.push(child);
            }
        }
        modules.insert(name.clone(), module);
    }
    check_after_targets(&modules)?;

    Ok(Config {
        dir,
        profile,
        modules,
    })
}

/// Read and deserialize a TOML file.
fn parse_file<T: DeserializeOwned>(path: &Path) -> Result<T, ConfigError> {
    let text = fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    toml::from_str(&text).map_err(|error| ConfigError::Parse {
        path: path.to_path_buf(),
        error: Box::new(error),
    })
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
    name == FILES_DIR
        && entry
            .path()
            .parent()
            .is_some_and(|parent| parent.join(MODULE_FILE).is_file())
}

/// Every `after` entry must name an existing module (enabled or not), to catch typos.
fn check_after_targets(modules: &BTreeMap<ModuleName, Module>) -> Result<(), ConfigError> {
    for module in modules.values() {
        for (i, target) in module.after.iter().enumerate() {
            if !modules.contains_key(target) {
                return Err(ConfigError::Invalid {
                    path: module.dir.join(MODULE_FILE),
                    key: format!("after[{i}]"),
                    message: format!("unknown module `{target}`"),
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

/// Modules whose closest enclosing module folder is `parent`'s, sorted by name.
fn children(parent: &ModuleName, found: &BTreeMap<ModuleName, PathBuf>) -> Vec<ModuleName> {
    let Some(parent_dir) = found.get(parent) else {
        return Vec::new();
    };
    found
        .iter()
        .filter(|(_, dir)| {
            dir.ancestors()
                .skip(1)
                .find(|a| found.values().any(|d| d == a))
                .is_some_and(|closest| closest == parent_dir)
        })
        .map(|(name, _)| name.clone())
        .collect()
}
