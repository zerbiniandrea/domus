//! Enabled module set and execution order. See DESIGN.md, "Resolution".

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use crate::model::{Config, ModuleName};

/// Who asked for a module to be enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequiredBy {
    /// The machine profile, `domus.toml`.
    Profile,
    /// Another module's `requires`.
    Module(ModuleName),
}

impl fmt::Display for RequiredBy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Profile => f.write_str("the profile (domus.toml)"),
            Self::Module(name) => write!(f, "module `{name}`"),
        }
    }
}

/// Why the enabled set or its order could not be computed.
#[derive(Debug, thiserror::Error)]
pub enum GraphError {
    /// A `requires` entry names a module that doesn't exist.
    #[error("unknown module `{name}`, required by {required_by}")]
    UnknownModule {
        name: ModuleName,
        required_by: RequiredBy,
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
/// The enabled set is the profile's `requires`, closed transitively over each module's
/// `requires`. The order is a topological sort where each module comes after everything it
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

/// Close the profile's `requires` over modules' `requires`.
fn enabled_set(config: &Config) -> Result<BTreeSet<&ModuleName>, GraphError> {
    let mut enabled = BTreeSet::new();
    let mut queue: VecDeque<(&ModuleName, RequiredBy)> = config
        .profile
        .requires
        .iter()
        .map(|name| (name, RequiredBy::Profile))
        .collect();
    while let Some((name, required_by)) = queue.pop_front() {
        let Some((name, module)) = config.modules.get_key_value(name) else {
            return Err(GraphError::UnknownModule {
                name: name.clone(),
                required_by,
            });
        };
        if enabled.insert(name) {
            queue.extend(
                module
                    .requires
                    .iter()
                    .map(|dep| (dep, RequiredBy::Module(name.clone()))),
            );
        }
    }
    Ok(enabled)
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
    use std::path::PathBuf;

    use super::*;
    use crate::model::{Module, Profile};

    fn name(s: &str) -> ModuleName {
        ModuleName(s.to_owned())
    }

    fn names(list: &[&str]) -> Vec<ModuleName> {
        list.iter().copied().map(name).collect()
    }

    /// `modules`: `(name, requires, after)`.
    fn config(profile: &[&str], modules: &[(&str, &[&str], &[&str])]) -> Config {
        Config {
            dir: PathBuf::from("/config"),
            profile: Profile {
                requires: names(profile),
            },
            modules: modules
                .iter()
                .map(|(n, requires, after)| {
                    let module = Module {
                        name: name(n),
                        dir: PathBuf::from(format!("/config/modules/{n}")),
                        why: "test".to_owned(),
                        requires: names(requires),
                        after: names(after),
                        packages: Vec::new(),
                        track: Vec::new(),
                        generated: Vec::new(),
                        units: Vec::new(),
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
    fn empty_profile_enables_nothing() {
        let c = config(&[], &[("a", &[], &[])]);
        assert_eq!(order(&c), Vec::<String>::new());
    }

    #[test]
    fn requires_closure_is_transitive_and_excludes_unrequired() {
        let c = config(
            &["desktop"],
            &[
                ("desktop", &["noctalia"], &[]),
                ("noctalia", &["hyprland"], &[]),
                ("hyprland", &[], &[]),
                ("unused", &[], &[]),
            ],
        );
        assert_eq!(order(&c), ["hyprland", "noctalia", "desktop"]);
    }

    #[test]
    fn ties_are_broken_by_name() {
        let c = config(
            &["z", "a", "m"],
            &[("z", &[], &[]), ("a", &[], &[]), ("m", &[], &[])],
        );
        assert_eq!(order(&c), ["a", "m", "z"]);
    }

    #[test]
    fn order_is_deterministic_across_profile_order() {
        let modules: &[(&str, &[&str], &[&str])] = &[
            ("base", &[], &[]),
            ("x", &["base"], &[]),
            ("y", &["base"], &[]),
            ("top", &["y", "x"], &[]),
        ];
        let a = order(&config(&["top", "base"], modules));
        let b = order(&config(&["base", "top", "x"], modules));
        assert_eq!(a, b);
        assert_eq!(a, ["base", "x", "y", "top"]);
    }

    #[test]
    fn ready_modules_are_picked_by_name_as_they_unlock() {
        // `b` unlocks only after `c`; `a` and `d` are free.
        let c = config(
            &["a", "b", "c", "d"],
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
        let c = config(&["a", "sddm"], &[("a", &[], &["sddm"]), ("sddm", &[], &[])]);
        assert_eq!(order(&c), ["sddm", "a"]);
    }

    #[test]
    fn after_ignored_when_target_disabled_or_unknown() {
        let c = config(
            &["a"],
            &[("a", &[], &["sddm", "nonexistent"]), ("sddm", &[], &[])],
        );
        assert_eq!(order(&c), ["a"]);
    }

    #[test]
    fn after_does_not_enable() {
        let c = config(&["b"], &[("a", &[], &[]), ("b", &[], &["a"])]);
        assert_eq!(order(&c), ["b"]);
    }

    #[test]
    fn group_modules_resolve() {
        let c = config(
            &["desktop"],
            &[
                ("desktop", &["kitty", "sway"], &[]),
                ("kitty", &[], &[]),
                ("sway", &[], &[]),
            ],
        );
        assert_eq!(order(&c), ["kitty", "sway", "desktop"]);
    }

    #[test]
    fn unknown_module_from_profile() {
        let c = config(&["nope"], &[]);
        insta::assert_snapshot!(error(&c), @"unknown module `nope`, required by the profile (domus.toml)");
    }

    #[test]
    fn unknown_module_from_module() {
        let c = config(&["a"], &[("a", &["ghost"], &[])]);
        insta::assert_snapshot!(error(&c), @"unknown module `ghost`, required by module `a`");
    }

    #[test]
    fn requires_cycle() {
        let c = config(&["a"], &[("a", &["b"], &[]), ("b", &["a"], &[])]);
        insta::assert_snapshot!(error(&c), @"dependency cycle: a -> b -> a");
    }

    #[test]
    fn self_cycle() {
        let c = config(&["a"], &[("a", &["a"], &[])]);
        insta::assert_snapshot!(error(&c), @"dependency cycle: a -> a");
    }

    #[test]
    fn cycle_through_after_reports_only_the_cycle() {
        // `top` depends on the cycle but is not part of it.
        let c = config(
            &["top"],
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
        // b is after a and a is after b, but b is not enabled: no cycle.
        let c = config(&["a"], &[("a", &[], &["b"]), ("b", &[], &["a"])]);
        assert_eq!(order(&c), ["a"]);
    }
}
