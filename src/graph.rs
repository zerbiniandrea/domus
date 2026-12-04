//! Enabled module set and execution order. See docs/src/modules.md, "Order".

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::config::MODULE_FILE;
use crate::model::{Config, ModuleName};

/// Why the enabled set or its order could not be computed.
#[derive(Debug, thiserror::Error)]
pub enum GraphError {
    /// A `requires` entry names a module that doesn't exist.
    #[error("unknown module `{name}`, required by module `{required_by}`")]
    UnknownModule {
        name: ModuleName,
        required_by: ModuleName,
    },
    /// An enabled module requires a module that has `disabled = true`.
    #[error(
        "module `{module}` requires `{required}`, which is disabled ({})",
        file.display()
    )]
    RequiresDisabled {
        module: ModuleName,
        required: ModuleName,
        /// The required module's `module.toml`, relative to the config directory.
        file: PathBuf,
    },
    /// `requires`/`after` edges form a cycle. `path` starts and ends with the same module;
    /// each module depends on the next one.
    #[error("dependency cycle: {}", fmt_path(path))]
    Cycle { path: Vec<ModuleName> },
}

fn fmt_path(path: &[ModuleName]) -> String {
    path.iter()
        .map(|n| n.0.as_str())
        .collect::<Vec<_>>()
        .join(" -> ")
}

/// Compute the enabled modules in execution order.
///
/// Every module is enabled except those with `disabled = true` and those whose `platforms`
/// leave out the config's platform. A module's
/// `requires` enables nothing: each entry must exist (checked for every module) and be
/// enabled (checked for enabled modules). The order is a topological sort where each module comes after everything it
/// `requires` and every *enabled* module it lists in `after`; ties are broken by name.
pub fn resolve(config: &Config) -> Result<Vec<ModuleName>, GraphError> {
    let enabled = enabled_set(config)?;

    // deps[m] = enabled modules that must run before m.
    let deps: BTreeMap<&ModuleName, BTreeSet<&ModuleName>> = enabled
        .iter()
        .map(|name| {
            let module = &config.modules[*name];
            let before = module
                .requires
                .iter()
                .chain(module.after.iter().filter(|a| enabled.contains(a)))
                .collect();
            (*name, before)
        })
        .collect();

    // Kahn's algorithm with a name-ordered ready set.
    let mut dependents: BTreeMap<&ModuleName, Vec<&ModuleName>> = BTreeMap::new();
    let mut pending: BTreeMap<&ModuleName, usize> = BTreeMap::new();
    for (name, before) in &deps {
        pending.insert(name, before.len());
        for dep in before {
            dependents.entry(dep).or_default().push(name);
        }
    }
    let mut ready: BTreeSet<&ModuleName> = pending
        .iter()
        .filter(|(_, n)| **n == 0)
        .map(|(name, _)| *name)
        .collect();
    let mut order = Vec::with_capacity(enabled.len());
    while let Some(name) = ready.pop_first() {
        pending.remove(name);
        order.push(name.clone());
        for dependent in dependents.get(name).into_iter().flatten() {
            if let Some(count) = pending.get_mut(dependent) {
                *count -= 1;
                if *count == 0 {
                    ready.insert(dependent);
                }
            }
        }
    }

    if pending.is_empty() {
        Ok(order)
    } else {
        Err(GraphError::Cycle {
            path: find_cycle(&deps, &pending),
        })
    }
}

/// Every module without `disabled = true` that runs on the config's platform, after
/// checking that their `requires` hold.
fn enabled_set(config: &Config) -> Result<BTreeSet<&ModuleName>, GraphError> {
    for module in config.modules.values() {
        for dep in &module.requires {
            if !config.modules.contains_key(dep) {
                return Err(GraphError::UnknownModule {
                    name: dep.clone(),
                    required_by: module.name.clone(),
                });
            }
            if !config.is_disabled(&module.name) && config.is_disabled(dep) {
                let dir = &config.modules[dep].dir;
                return Err(GraphError::RequiresDisabled {
                    module: module.name.clone(),
                    required: dep.clone(),
                    file: dir
                        .strip_prefix(&config.dir)
                        .unwrap_or(dir)
                        .join(MODULE_FILE),
                });
            }
        }
    }
    Ok(config
        .modules
        .keys()
        .filter(|name| config.is_applied(name))
        .collect())
}

/// Every module left in `pending` has a dependency also in `pending`, so following
/// dependencies from any of them must revisit a module. Start from the smallest name and
/// always follow the smallest pending dependency, for a deterministic answer.
fn find_cycle(
    deps: &BTreeMap<&ModuleName, BTreeSet<&ModuleName>>,
    pending: &BTreeMap<&ModuleName, usize>,
) -> Vec<ModuleName> {
    let mut walk: Vec<&ModuleName> = Vec::new();
    let mut current = pending.keys().next().copied();
    while let Some(name) = current {
        if let Some(start) = walk.iter().position(|n| *n == name) {
            let mut cycle: Vec<&ModuleName> = walk.split_off(start);
            // Rotate so the cycle starts at its smallest member.
            if let Some(min) = cycle
                .iter()
                .enumerate()
                .min_by_key(|(_, n)| **n)
                .map(|(i, _)| i)
            {
                cycle.rotate_left(min);
            }
            let first = cycle[0];
            cycle.push(first);
            return cycle.into_iter().cloned().collect();
        }
        walk.push(name);
        current = deps
            .get(name)
            .and_then(|before| before.iter().find(|d| pending.contains_key(**d)))
            .copied();
    }
    // Unreachable in practice (see above); report what we walked rather than panic.
    walk.into_iter().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Module, Profile};

    fn name(s: &str) -> ModuleName {
        ModuleName(s.to_owned())
    }

    fn names(list: &[&str]) -> Vec<ModuleName> {
        list.iter().copied().map(name).collect()
    }

    /// `modules`: `(name, requires, after)`; the modules named in `disabled` get
    /// `disabled = true`.
    fn config(disabled: &[&str], modules: &[(&str, &[&str], &[&str])]) -> Config {
        Config {
            dir: PathBuf::from("/config"),
            profile: Profile::default(),
            platform: crate::model::Platform::Arch,
            machine: None,
            modules: modules
                .iter()
                .map(|(n, requires, after)| {
                    let module = Module {
                        name: name(n),
                        dir: PathBuf::from(format!("/config/modules/{n}")),
                        description: "test".to_owned(),
                        requires: names(requires),
                        after: names(after),
                        packages: Vec::new(),
                        track: Vec::new(),
                        generated: Vec::new(),
                        units: Vec::new(),
                        unit_files: Vec::new(),
                        disabled: disabled.contains(n),
                        platforms: None,
                        machines: None,
                        declared: crate::model::Declared::default(),
                        steps: BTreeMap::new(),
                    };
                    (name(n), module)
                })
                .collect(),
        }
    }

    fn order(config: &Config) -> Vec<String> {
        resolve(config).unwrap().into_iter().map(|n| n.0).collect()
    }

    fn error(config: &Config) -> String {
        resolve(config).unwrap_err().to_string()
    }

    #[test]
    fn no_modules_enables_nothing() {
        let c = config(&[], &[]);
        assert_eq!(order(&c), Vec::<String>::new());
    }

    #[test]
    fn every_module_is_enabled_unless_disabled() {
        let c = config(
            &["niri"],
            &[
                ("noctalia", &["hyprland"], &[]),
                ("hyprland", &[], &[]),
                ("niri", &[], &[]),
                ("unrequired", &[], &[]),
            ],
        );
        assert_eq!(order(&c), ["hyprland", "noctalia", "unrequired"]);
    }

    #[test]
    fn ties_are_broken_by_name() {
        let c = config(&[], &[("z", &[], &[]), ("a", &[], &[]), ("m", &[], &[])]);
        assert_eq!(order(&c), ["a", "m", "z"]);
    }

    #[test]
    fn requires_orders_before() {
        let c = config(
            &[],
            &[
                ("base", &[], &[]),
                ("x", &["base"], &[]),
                ("y", &["base"], &[]),
                ("a_top", &["y", "x"], &[]),
            ],
        );
        assert_eq!(order(&c), ["base", "x", "y", "a_top"]);
    }

    #[test]
    fn ready_modules_are_picked_by_name_as_they_unlock() {
        // `b` unlocks only after `c`; `a` and `d` are free.
        let c = config(
            &[],
            &[
                ("a", &[], &[]),
                ("b", &["c"], &[]),
                ("c", &[], &[]),
                ("d", &[], &[]),
            ],
        );
        assert_eq!(order(&c), ["a", "c", "b", "d"]);
    }

    #[test]
    fn after_orders_when_target_enabled() {
        let c = config(&[], &[("a", &[], &["sddm"]), ("sddm", &[], &[])]);
        assert_eq!(order(&c), ["sddm", "a"]);
    }

    #[test]
    fn after_ignored_when_target_disabled_or_unknown() {
        let c = config(
            &["sddm"],
            &[("a", &[], &["sddm", "nonexistent"]), ("sddm", &[], &[])],
        );
        assert_eq!(order(&c), ["a"]);
    }

    #[test]
    fn disabled_module_may_require_anything_existing() {
        // `old` is off and requires another disabled module: not an error.
        let c = config(
            &["old", "older"],
            &[
                ("old", &["older"], &[]),
                ("older", &[], &[]),
                ("a", &[], &[]),
            ],
        );
        assert_eq!(order(&c), ["a"]);
    }

    #[test]
    fn requires_disabled_module() {
        let c = config(
            &["kitty"],
            &[("hyprland", &["kitty"], &[]), ("kitty", &[], &[])],
        );
        insta::assert_snapshot!(error(&c), @"module `hyprland` requires `kitty`, which is disabled (modules/kitty/module.toml)");
    }

    #[test]
    fn unknown_module_from_module() {
        let c = config(&[], &[("a", &["ghost"], &[])]);
        insta::assert_snapshot!(error(&c), @"unknown module `ghost`, required by module `a`");
    }

    #[test]
    fn unknown_module_from_disabled_module() {
        let c = config(&["a"], &[("a", &["ghost"], &[])]);
        insta::assert_snapshot!(error(&c), @"unknown module `ghost`, required by module `a`");
    }

    #[test]
    fn requires_cycle() {
        let c = config(&[], &[("a", &["b"], &[]), ("b", &["a"], &[])]);
        insta::assert_snapshot!(error(&c), @"dependency cycle: a -> b -> a");
    }

    #[test]
    fn self_cycle() {
        let c = config(&[], &[("a", &["a"], &[])]);
        insta::assert_snapshot!(error(&c), @"dependency cycle: a -> a");
    }

    #[test]
    fn cycle_through_after_reports_only_the_cycle() {
        // `top` depends on the cycle but is not part of it.
        let c = config(
            &[],
            &[
                ("top", &["c"], &[]),
                ("c", &["d"], &[]),
                ("d", &["e"], &[]),
                ("e", &[], &["c"]),
            ],
        );
        insta::assert_snapshot!(error(&c), @"dependency cycle: c -> d -> e -> c");
    }

    #[test]
    fn after_cycle_ignored_when_disabled() {
        // b is after a and a is after b, but b is disabled: no cycle.
        let c = config(&["b"], &[("a", &[], &["b"]), ("b", &[], &["a"])]);
        assert_eq!(order(&c), ["a"]);
    }
}
