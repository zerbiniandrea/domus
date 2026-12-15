//! Fixture-based tests: write small config trees into a temp dir and load them.

use tempfile::TempDir;

use super::*;
use crate::model::{
    FlatpakInstallation, PackageSpec, Step, StepCommand, UnitFile, UnitScope, UnitSpec,
};

/// A temp config dir; `files` are `(relative path, contents)`.
fn tree(files: &[(&str, &str)]) -> TempDir {
    // Canonical, so paths in errors match whether or not the code canonicalized them
    // (on macOS the temp dir sits behind the `/var` -> `/private/var` symlink).
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    for (rel, contents) in files {
        let path = tmp.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
    tmp
}

/// A config with a trivial profile plus one module `m` with the given `module.toml`.
fn single(module_toml: &str) -> TempDir {
    tree(&[("domus.toml", ""), ("modules/m/module.toml", module_toml)])
}

/// Load expecting an error; render it with the temp dir replaced by `[CONFIG]`.
fn load_err(tmp: &TempDir) -> String {
    let err = load(tmp.path(), Platform::Arch).unwrap_err();
    let root = tmp.path().canonicalize().unwrap();
    err.to_string()
        .replace(&*root.to_string_lossy(), "[CONFIG]")
}

#[test]
fn happy_path_full_module() {
    let tmp = tree(&[
        ("domus.toml", "aur_helper = \"paru\"\n"),
        ("modules/desktop/module.toml", r#"description = "Group""#),
        ("modules/hyprland/module.toml", r#"description = "WM""#),
        (
            "modules/sddm/module.toml",
            "description = \"Login\"\ndisabled = true\n",
        ),
        (
            "modules/wm/noctalia/module.toml",
            r#"
description = "Shell: bar, notifications"
requires = ["hyprland"]
after = ["sddm"]

[packages]
flatpak = ["app.zen_browser.zen"]
aur = ["visual-studio-code-bin"]
pacman = ["noctalia", "explicit"]

[files]
track = ["~/.config/noctalia/", "/etc/sysctl.d/99-sysrq.conf", "~/./a//b"]
generated = ["~/.config/hypr/noctalia.lua"]

[units]
system = ["earlyoom.service"]
user = ["syncthing.service"]

[steps]
system = "sysctl --system"
session = { script = "scripts/session.sh" }
"#,
        ),
        ("modules/wm/noctalia/scripts/session.sh", "echo hi"),
    ]);
    let config = load(tmp.path(), Platform::Arch).unwrap();
    let root = tmp.path().canonicalize().unwrap();
    assert_eq!(config.dir, root);
    assert!(config.modules[&ModuleName("sddm".into())].disabled);
    assert!(config.is_disabled(&ModuleName("sddm".into())));
    assert!(!config.is_disabled(&ModuleName("desktop".into())));
    assert!(!config.is_disabled(&ModuleName("ghost".into())));
    assert_eq!(
        config.disabled().collect::<Vec<_>>(),
        [&ModuleName("sddm".into())]
    );
    assert_eq!(config.modules.len(), 4);

    let desktop = &config.modules[&ModuleName("desktop".into())];
    assert_eq!(desktop.description, "Group");
    assert_eq!(desktop.dir, root.join("modules/desktop"));
    assert!(desktop.packages.is_empty() && desktop.steps.is_empty());

    let m = &config.modules[&ModuleName("noctalia".into())];
    assert_eq!(m.dir, root.join("modules/wm/noctalia"));
    assert!(m.dir.is_absolute());
    assert_eq!(m.requires, [ModuleName("hyprland".into())]);
    assert_eq!(m.after, [ModuleName("sddm".into())]);
    let pkg = |name: &str, source| PackageSpec {
        name: name.into(),
        source,
    };
    assert_eq!(
        m.packages,
        [
            pkg("noctalia", Source::Pacman),
            pkg("explicit", Source::Pacman),
            pkg("visual-studio-code-bin", Source::Aur),
            pkg("app.zen_browser.zen", Source::Flatpak),
        ]
    );
    assert_eq!(
        m.track,
        [
            TrackedPath::Home(".config/noctalia".into()),
            TrackedPath::Root("etc/sysctl.d/99-sysrq.conf".into()),
            TrackedPath::Home("a/b".into()),
        ]
    );
    assert_eq!(
        m.generated,
        [TrackedPath::Home(".config/hypr/noctalia.lua".into())]
    );
    assert_eq!(
        m.units,
        [
            UnitSpec {
                name: "earlyoom.service".into(),
                scope: UnitScope::System
            },
            UnitSpec {
                name: "syncthing.service".into(),
                scope: UnitScope::User
            },
        ]
    );
    assert_eq!(
        m.steps[&StepPhase::System],
        Step {
            command: StepCommand::Inline("sysctl --system".into()),
            on_change: false
        }
    );
    assert_eq!(
        m.steps[&StepPhase::Session],
        Step {
            command: StepCommand::Script(PathBuf::from("scripts/session.sh")),
            on_change: false
        }
    );
}

#[test]
fn missing_modules_dir_means_no_modules() {
    let tmp = tree(&[("domus.toml", "")]);
    let config = load(tmp.path(), Platform::Arch).unwrap();
    assert_eq!(config.profile, Profile::default());
    assert_eq!(config.modules.len(), 0);
}

#[test]
fn relative_config_dir_is_made_absolute() {
    let tmp = single(r#"description = "x""#);
    let nested = tmp.path().join("modules/..");
    let config = load(&nested, Platform::Arch).unwrap();
    assert!(config.dir.is_absolute());
    assert!(!config.dir.ends_with(".."));
}

#[test]
fn missing_config_dir() {
    let tmp = tree(&[]);
    let err = load(&tmp.path().join("nope"), Platform::Arch).unwrap_err();
    assert!(matches!(err, ConfigError::NoConfig { .. }), "{err}");
}

#[test]
fn missing_profile() {
    let tmp = tree(&[("modules/a/module.toml", r#"description = "x""#)]);
    insta::assert_snapshot!(
        load_err(&tmp),
        @"no domus config at [CONFIG] (no domus.toml there)"
    );
}

#[test]
fn profile_unknown_key() {
    let tmp = tree(&[("domus.toml", "aur_helper = \"paru\"\nmodules = []\n")]);
    insta::assert_snapshot!(load_err(&tmp), @r"
    invalid [CONFIG]/domus.toml: TOML parse error at line 2, column 1
      |
    2 | modules = []
      | ^^^^^^^
    unknown field `modules`, expected one of `min_version`, `aur_helper`, `sudo`, `merge`, `commit`, `flatpak`
    ");
}

#[test]
fn profile_aur_helper() {
    let tmp = tree(&[
        ("domus.toml", "aur_helper = \"yay\""),
        (
            "modules/a/module.toml",
            "description = \"x\"\n[packages]\naur = [\"p\"]\n",
        ),
    ]);
    let config = load(tmp.path(), Platform::Arch).unwrap();
    assert_eq!(config.profile.aur_helper.as_deref(), Some("yay"));
}

#[test]
fn profile_sudo() {
    let tmp = tree(&[("domus.toml", "sudo = \"doas\"")]);
    let config = load(tmp.path(), Platform::Arch).unwrap();
    assert_eq!(config.profile.sudo.as_deref(), Some("doas"));

    let tmp = tree(&[("domus.toml", "")]);
    assert_eq!(load(tmp.path(), Platform::Arch).unwrap().profile.sudo, None);

    let tmp = tree(&[("domus.toml", "sudo = \"doas -n\"")]);
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/domus.toml: `sudo`: "doas -n" must be a plain command name (no spaces or slashes), e.g. "doas" or "run0""#);
}

#[test]
fn profile_commit() {
    let tmp = tree(&[("domus.toml", "commit = true")]);
    assert!(load(tmp.path(), Platform::Arch).unwrap().profile.commit);
    let tmp = tree(&[("domus.toml", "")]);
    assert!(!load(tmp.path(), Platform::Arch).unwrap().profile.commit);
}

#[test]
fn profile_flatpak() {
    let tmp = tree(&[("domus.toml", "")]);
    assert_eq!(
        load(tmp.path(), Platform::Arch).unwrap().profile.flatpak,
        FlatpakInstallation::System
    );
    let tmp = tree(&[("domus.toml", "flatpak = \"user\"")]);
    assert_eq!(
        load(tmp.path(), Platform::Arch).unwrap().profile.flatpak,
        FlatpakInstallation::User
    );

    let tmp = tree(&[("domus.toml", "flatpak = \"root\"")]);
    insta::assert_snapshot!(load_err(&tmp), @r#"
    invalid [CONFIG]/domus.toml: TOML parse error at line 1, column 11
      |
    1 | flatpak = "root"
      |           ^^^^^^
    unknown variant `root`, expected `system` or `user`
    "#);
}

#[test]
fn profile_merge() {
    let tmp = tree(&[("domus.toml", "merge = \"nvim -d {live} {repo}\"")]);
    let config = load(tmp.path(), Platform::Arch).unwrap();
    assert_eq!(
        config.profile.merge.as_deref(),
        Some("nvim -d {live} {repo}")
    );

    for bad in ["", "meld", "meld {repo}", "{live} {repo}"] {
        let tmp = tree(&[("domus.toml", &format!("merge = {bad:?}"))]);
        let err = load_err(&tmp);
        assert!(
            err.starts_with("[CONFIG]/domus.toml: `merge`: ")
                && err.contains("must be a command with `{live}` and `{repo}`"),
            "{bad}: {err}"
        );
    }
}

#[test]
fn profile_min_version_met() {
    let tmp = tree(&[("domus.toml", "min_version = \"0.1\"")]);
    load(tmp.path(), Platform::Arch).unwrap();
}

#[test]
fn profile_min_version_too_new_comes_before_unknown_keys() {
    let tmp = tree(&[("domus.toml", "min_version = \"999.0\"\nnew_key = true\n")]);
    let err = load_err(&tmp);
    assert!(
        err.starts_with(
            "[CONFIG]/domus.toml: `min_version`: this config needs domus 999.0 or newer"
        ),
        "{err}"
    );
}

#[test]
fn profile_min_version_must_be_a_version() {
    for bad in ["", "v0.2", "0.2.", "1.2.3.4", "0.2.0-rc.1", ">=0.2"] {
        let tmp = tree(&[("domus.toml", &format!("min_version = {bad:?}"))]);
        let err = load_err(&tmp);
        assert!(
            err.starts_with("[CONFIG]/domus.toml: `min_version`: ")
                && err.contains("must be a version like"),
            "{bad}: {err}"
        );
    }
}

#[test]
fn min_version_compares_numbers() {
    let file = Path::new("domus.toml");
    let check = |required, running| {
        validate::check_min_version_against(file, required, running).map_err(|e| e.to_string())
    };
    assert!(check("0.2", "0.2.0").is_ok());
    assert!(check("0.2.1", "0.10.0").is_ok());
    assert!(check("1", "1.0.0").is_ok());
    assert!(check("0.2", "0.2.0-rc.1").is_ok());
    insta::assert_snapshot!(check("0.10", "0.9.3").unwrap_err(), @"domus.toml: `min_version`: this config needs domus 0.10 or newer, and this is domus 0.9.3: update domus");
}

#[test]
fn profile_aur_helper_must_be_a_plain_command() {
    for bad in ["", "paru -S", "/usr/bin/paru", "-paru"] {
        let tmp = tree(&[("domus.toml", &format!("aur_helper = {bad:?}"))]);
        let err = load_err(&tmp);
        assert!(
            err.starts_with("[CONFIG]/domus.toml: `aur_helper`: ")
                && err.contains("must be a plain command name"),
            "{err}"
        );
    }
}

#[test]
fn aur_packages_need_aur_helper() {
    let aur = "description = \"x\"\n[packages]\naur = [\"p\"]\n";
    let off = "description = \"x\"\ndisabled = true\n[packages]\naur = [\"p\"]\n";
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/toolchains/module.toml", aur),
        ("modules/docker/module.toml", aur),
        ("modules/off/module.toml", off),
        (
            "modules/plain/module.toml",
            "description = \"x\"\n[packages]\npacman = [\"q\"]\n",
        ),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/domus.toml: modules `docker`, `toolchains` list AUR packages: set `aur_helper` in domus.toml (e.g. "paru" or "yay")"#);

    let tmp = tree(&[("domus.toml", ""), ("modules/docker/module.toml", aur)]);
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/domus.toml: module `docker` lists AUR packages: set `aur_helper` in domus.toml (e.g. "paru" or "yay")"#);
}

#[test]
fn aur_helper_unset_without_aur_packages_is_fine() {
    let off = "description = \"x\"\ndisabled = true\n[packages]\naur = [\"p\"]\n";
    let tmp = tree(&[
        // The only module listing AUR packages is disabled.
        ("domus.toml", ""),
        ("modules/off/module.toml", off),
        (
            "modules/plain/module.toml",
            "description = \"x\"\n[packages]\npacman = [\"q\"]\n",
        ),
    ]);
    let config = load(tmp.path(), Platform::Arch).unwrap();
    assert_eq!(config.profile.aur_helper, None);
}

#[test]
fn profile_requires_was_removed() {
    let tmp = tree(&[
        ("domus.toml", r#"requires = ["a"]"#),
        ("modules/a/module.toml", r#"description = "x""#),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/domus.toml: `requires` was removed from domus.toml: every module under modules/ is enabled; put `disabled = true` in a module's module.toml to turn it off");
}

#[test]
fn profile_requires_was_removed_even_next_to_disabled() {
    let tmp = tree(&[("domus.toml", "disabled = []\nrequires = []\n")]);
    let err = load_err(&tmp);
    assert!(err.contains("`requires` was removed"), "{err}");
}

#[test]
fn profile_disabled_moved_to_the_modules() {
    let tmp = tree(&[
        (
            "domus.toml",
            "disabled = [\"niri\", \"alacritty\"]\naur_helper = \"paru\"\n",
        ),
        ("modules/niri/module.toml", r#"description = "y""#),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/domus.toml: `disabled` moved to the modules: put `disabled = true` in each module's module.toml (it listed `niri`, `alacritty`)");

    // Not a list of names: no names to show.
    for text in ["disabled = []", "disabled = 3", "disabled = [1]"] {
        let tmp = tree(&[("domus.toml", text)]);
        assert_eq!(
            load_err(&tmp),
            "[CONFIG]/domus.toml: `disabled` moved to the modules: put `disabled = true` in \
             each module's module.toml",
            "{text}"
        );
    }
}

#[test]
fn module_disabled_flag() {
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/a/module.toml", r#"description = "x""#),
        (
            "modules/wm/niri/module.toml",
            "description = \"y\"\ndisabled = true\n",
        ),
        (
            "modules/kitty/module.toml",
            "description = \"z\"\ndisabled = false\n",
        ),
    ]);
    let config = load(tmp.path(), Platform::Arch).unwrap();
    assert!(config.modules[&ModuleName("niri".into())].disabled);
    assert!(!config.modules[&ModuleName("kitty".into())].disabled);
    assert!(!config.modules[&ModuleName("a".into())].disabled);
    let order = crate::graph::resolve(&config).unwrap();
    assert_eq!(order, [ModuleName("a".into()), ModuleName("kitty".into())]);
}

#[test]
fn module_disabled_must_be_a_bool() {
    let tmp = single("description = \"x\"\ndisabled = \"yes\"\n");
    let err = load_err(&tmp);
    assert!(
        err.starts_with("invalid [CONFIG]/modules/m/module.toml")
            && err.contains("expected a boolean"),
        "{err}"
    );
}

#[test]
fn requires_a_disabled_module() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/desktop/hyprland/module.toml",
            "description = \"x\"\nrequires = [\"kitty\"]\n",
        ),
        (
            "modules/apps/kitty/module.toml",
            "description = \"y\"\ndisabled = true\n",
        ),
    ]);
    let config = load(tmp.path(), Platform::Arch).unwrap();
    let err = crate::graph::resolve(&config).unwrap_err();
    insta::assert_snapshot!(err, @"module `hyprland` requires `kitty`, which is disabled (modules/apps/kitty/module.toml)");
}

#[test]
fn toml_syntax_error() {
    let tmp = single("description = \"x\"\n[steps\n");
    insta::assert_snapshot!(load_err(&tmp), @r"
    invalid [CONFIG]/modules/m/module.toml: TOML parse error at line 2, column 7
      |
    2 | [steps
      |       ^
    unclosed table, expected `]`
    ");
}

#[test]
fn module_unknown_top_level_key() {
    let tmp = single("description = \"x\"\npackage = [\"a\"]\n");
    let err = load_err(&tmp);
    assert!(err.contains("modules/m/module.toml"), "{err}");
    assert!(err.contains("unknown field `package`"), "{err}");
    assert!(err.contains("line 2"), "{err}");
}

#[test]
fn module_unknown_nested_keys() {
    for (toml, field) in [
        ("[files]\ntrak = []", "trak"),
        ("[units]\nsytem = []", "sytem"),
        ("[steps]\nboot = \"x\"", "boot"),
        ("[steps]\nsystem = { script = \"s.sh\", args = [] }", "args"),
    ] {
        let tmp = single(&format!("description = \"x\"\n{toml}\n"));
        let err = load_err(&tmp);
        assert!(err.contains(&format!("unknown field `{field}`")), "{err}");
    }
}

#[test]
fn missing_description() {
    let tmp = single("requires = []\n");
    let err = load_err(&tmp);
    assert!(err.contains("missing field `description`"), "{err}");
    assert!(err.contains("modules/m/module.toml"), "{err}");
}

#[test]
fn empty_description() {
    let tmp = single("description = \"  \"\n");
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `description`: must not be empty: say why this module exists");
}

#[test]
fn why_was_renamed() {
    let tmp = single("why = \"x\"\n");
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `why` was renamed to `description`");
    // Also next to `description`, and before the packages migration error.
    let tmp = single("description = \"x\"\nwhy = \"x\"\npackages = [\"a\"]\n");
    let err = load_err(&tmp);
    assert!(err.ends_with("`why` was renamed to `description`"), "{err}");
}

#[test]
fn packages_array_is_now_a_table() {
    for toml in [
        "packages = [\"a\"]",
        "packages = []",
        "packages = [{ name = \"a\", from = \"aur\" }]",
    ] {
        let tmp = single(&format!("description = \"x\"\n{toml}\n"));
        assert_eq!(
            load_err(&tmp),
            "[CONFIG]/modules/m/module.toml: `packages` is now a table: \
             [packages] pacman = [...], aur = [...], flatpak = [...]",
        );
    }
}

#[test]
fn unknown_package_source() {
    let tmp = single("description = \"x\"\n[packages]\npacman = [\"a\"]\nsnap = [\"b\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @r#"
    invalid [CONFIG]/modules/m/module.toml: TOML parse error at line 4, column 1
      |
    4 | snap = ["b"]
      | ^^^^
    unknown field `snap`, expected one of `pacman`, `apt`, `dnf`, `zypper`, `brew`, `cask`, `aur`, `flatpak`
    "#);
}

#[test]
fn bad_package_list_shape() {
    let tmp = single("description = \"x\"\n[packages]\npacman = \"kitty\"\n");
    let err = load_err(&tmp);
    assert!(err.contains("expected a sequence"), "{err}");
}

#[test]
fn bad_package_name() {
    let tmp = single("description = \"x\"\n[packages]\naur = [\"ok\", \"\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `packages.aur[1]`: invalid package name """#);
    let tmp = single("description = \"x\"\n[packages]\npacman = [\"a b\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `packages.pacman[0]`: invalid package name "a b""#);
}

#[test]
fn duplicate_package_in_one_list() {
    let tmp = single("description = \"x\"\n[packages]\nflatpak = [\"a\", \"b\", \"a\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `packages.flatpak[2]`: duplicate package "a""#);
}

#[test]
fn package_under_two_sources_in_one_module() {
    let tmp = single("description = \"x\"\n[packages]\npacman = [\"a\"]\naur = [\"a\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `packages.aur[0]`: package "a" is also listed in `packages.pacman`"#);
}

#[test]
fn same_package_same_source_in_several_modules_is_fine() {
    let tmp = tree(&[
        ("domus.toml", "aur_helper = \"paru\""),
        (
            "modules/a/module.toml",
            "description = \"x\"\n[packages]\naur = [\"p\"]\n",
        ),
        (
            "modules/b/module.toml",
            "description = \"y\"\n[packages]\naur = [\"p\"]\n",
        ),
    ]);
    load(tmp.path(), Platform::Arch).unwrap();
}

#[test]
fn bad_tracked_paths() {
    let cases = [
        (
            "files.track",
            ".config/x",
            r#"path ".config/x" must start with `~/` or `/`"#,
        ),
        (
            "files.track",
            "~",
            r#"path "~" must start with `~/` or `/`"#,
        ),
        (
            "files.track",
            "~user/x",
            r#"path "~user/x" must start with `~/` or `/`"#,
        ),
        ("files.track", "", r#"path "" must start with `~/` or `/`"#),
        (
            "files.track",
            "~/",
            r#"path "~/" must name something below `~` or `/`, not the directory itself"#,
        ),
        (
            "files.track",
            "/",
            r#"path "/" must name something below `~` or `/`, not the directory itself"#,
        ),
        (
            "files.track",
            "/./",
            r#"path "/./" must name something below `~` or `/`, not the directory itself"#,
        ),
        (
            "files.generated",
            "~/a/../../etc",
            r#"path "~/a/../../etc" must not contain `..`"#,
        ),
        (
            "files.generated",
            "/etc/..",
            r#"path "/etc/.." must not contain `..`"#,
        ),
    ];
    for (key, value, message) in cases {
        let field = key.trim_start_matches("files.");
        let tmp = single(&format!(
            "description = \"x\"\n[files]\n{field} = [\"~/ok\", {value:?}]\n"
        ));
        assert_eq!(
            load_err(&tmp),
            format!("[CONFIG]/modules/m/module.toml: `{key}[1]`: {message}"),
        );
    }
}

#[test]
fn bad_unit_name() {
    let tmp = single("description = \"x\"\n[units]\nuser = [\"a b.service\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `units.user[0]`: invalid unit name "a b.service""#);
}

#[test]
fn empty_requires_and_after_names() {
    let tmp = single("description = \"x\"\nrequires = [\"\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `requires[0]`: module name must not be empty");
    let tmp = single("description = \"x\"\nafter = [\"a\", \" \"]\n");
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `after[1]`: module name must not be empty");
}

#[test]
fn empty_inline_step() {
    let tmp = single("description = \"x\"\n[steps]\nsession = \"\"\n");
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `steps.session`: inline command must not be empty");
}

#[test]
fn bad_step_shape() {
    let tmp = single("description = \"x\"\n[steps]\nsystem = [\"a\"]\n");
    let err = load_err(&tmp);
    assert!(err.contains("a string or a table"), "{err}");
}

#[test]
fn step_table_with_command_and_on_change() {
    let tmp = single(
        "description = \"x\"\n[steps]\nsystem = { command = \"sysctl --system\", on_change = true }\n",
    );
    let config = load(tmp.path(), Platform::Arch).unwrap();
    assert_eq!(
        config.modules[&ModuleName("m".into())].steps[&StepPhase::System],
        Step {
            command: StepCommand::Inline("sysctl --system".into()),
            on_change: true
        }
    );
}

#[test]
fn bad_step_tables() {
    let cases = [
        ("system = {}", "`steps.system`: set `command` or `script`"),
        (
            "system = { command = \"a\", script = \"b\" }",
            "`steps.system`: set `command` or `script`, not both",
        ),
        (
            "system = { command = \" \" }",
            "`steps.system.command`: inline command must not be empty",
        ),
        (
            "prepare = { command = \"a\", on_change = true }",
            "`steps.prepare.on_change`: a `prepare` step runs before the files are written: \
             use `on_change` on a `system` or `session` step",
        ),
    ];
    for (step, message) in cases {
        let tmp = single(&format!("description = \"x\"\n[steps]\n{step}\n"));
        assert_eq!(
            load_err(&tmp),
            format!("[CONFIG]/modules/m/module.toml: {message}"),
            "{step}"
        );
    }
}

#[test]
fn missing_script() {
    let tmp = single("description = \"x\"\n[steps]\nsystem = { script = \"nope.sh\" }\n");
    let err = load_err(&tmp);
    assert!(
        err.starts_with(
            r#"[CONFIG]/modules/m/module.toml: `steps.system.script`: script "nope.sh" not found in the module directory"#
        ),
        "{err}"
    );
}

#[test]
fn script_escaping_module_dir() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/m/module.toml",
            "description = \"x\"\n[steps]\nsystem = { script = \"../other/s.sh\" }\n",
        ),
        ("modules/other/s.sh", "echo"),
        ("modules/other/module.toml", "description = \"y\""),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `steps.system.script`: script "../other/s.sh" escapes the module directory"#);
}

#[test]
fn script_symlink_escaping_module_dir() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/m/module.toml",
            "description = \"x\"\n[steps]\nsystem = { script = \"link.sh\" }\n",
        ),
        ("outside.sh", "echo"),
    ]);
    std::os::unix::fs::symlink(
        tmp.path().join("outside.sh"),
        tmp.path().join("modules/m/link.sh"),
    )
    .unwrap();
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `steps.system.script`: script "link.sh" escapes the module directory"#);
}

#[test]
fn script_absolute() {
    let tmp = single("description = \"x\"\n[steps]\nsystem = { script = \"/bin/true\" }\n");
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `steps.system.script`: script "/bin/true" must be relative to the module directory"#);
}

#[test]
fn script_is_directory() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/m/module.toml",
            "description = \"x\"\n[steps]\nsystem = { script = \"dir\" }\n",
        ),
        ("modules/m/dir/f", ""),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `steps.system.script`: script "dir" is not a file"#);
}

#[test]
fn script_empty() {
    let tmp = single("description = \"x\"\n[steps]\nsystem = { script = \"\" }\n");
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `steps.system.script`: script path must not be empty");
}

#[test]
fn duplicate_module_names() {
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/a/kitty/module.toml", r#"description = "x""#),
        ("modules/b/kitty/module.toml", r#"description = "y""#),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"duplicate module `kitty`: [CONFIG]/modules/a/kitty and [CONFIG]/modules/b/kitty");
}

#[test]
fn nested_module_folders() {
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/desktop/module.toml", r#"description = "x""#),
        (
            "modules/desktop/sub/noctalia/module.toml",
            r#"description = "y""#,
        ),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"module folder [CONFIG]/modules/desktop/sub/noctalia is nested inside module folder [CONFIG]/modules/desktop; module folders cannot contain other modules");
}

#[test]
fn module_file_directly_in_modules_dir() {
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/module.toml", r#"description = "x""#),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/module.toml must be inside a module folder, not directly in modules/");
}

#[test]
fn deep_grouping_folders_are_fine() {
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/a/b/c/leaf/module.toml", r#"description = "x""#),
        ("modules/a/other/module.toml", r#"description = "y""#),
        ("modules/a/b/notes.txt", "not a module"),
    ]);
    let config = load(tmp.path(), Platform::Arch).unwrap();
    let names: Vec<_> = config.modules.keys().map(|n| n.0.as_str()).collect();
    assert_eq!(names, ["leaf", "other"]);
}

#[test]
fn module_files_payload_is_not_scanned() {
    // A tracked copy named module.toml (even invalid TOML) is payload, not a module.
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/m/module.toml", r#"description = "x""#),
        ("modules/m/files/home/module.toml", "not = [valid"),
        ("modules/m/files/home/sub/module.toml", ""),
    ]);
    let config = load(tmp.path(), Platform::Arch).unwrap();
    let names: Vec<_> = config.modules.keys().map(|n| n.0.as_str()).collect();
    assert_eq!(names, ["m"]);
}

#[test]
fn files_folder_outside_a_module_is_scanned() {
    // `files/` is only special directly inside a module folder.
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/files/kitty/module.toml", r#"description = "x""#),
        ("modules/m/other/files/module.toml", r#"description = "y""#),
    ]);
    let config = load(tmp.path(), Platform::Arch).unwrap();
    let names: Vec<_> = config.modules.keys().map(|n| n.0.as_str()).collect();
    assert_eq!(names, ["files", "kitty"]);
}

#[test]
fn other_subfolders_of_a_module_are_still_checked_for_nesting() {
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/m/module.toml", r#"description = "x""#),
        ("modules/m/scripts/module.toml", r#"description = "y""#),
    ]);
    let err = load(tmp.path(), Platform::Arch).unwrap_err();
    assert!(matches!(err, ConfigError::NestedModule { .. }), "{err}");
}

#[test]
fn hidden_directories_are_skipped() {
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/m/module.toml", r#"description = "x""#),
        ("modules/.git/m/module.toml", "garbage ["),
        ("modules/.trash/x/module.toml", r#"description = "y""#),
        ("modules/g/.cache/m/module.toml", r#"description = "dup""#),
    ]);
    let config = load(tmp.path(), Platform::Arch).unwrap();
    let names: Vec<_> = config.modules.keys().map(|n| n.0.as_str()).collect();
    assert_eq!(names, ["m"]);
}

#[test]
fn hidden_config_dir_itself_is_allowed() {
    let tmp = tree(&[
        (".dotfiles/domus.toml", ""),
        (".dotfiles/modules/m/module.toml", r#"description = "x""#),
    ]);
    let config = load(&tmp.path().join(".dotfiles"), Platform::Arch).unwrap();
    assert_eq!(config.modules.len(), 1);
}

#[test]
fn after_unknown_module_is_an_error() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/a/module.toml",
            "description = \"x\"\nafter = [\"b\", \"sdm\"]",
        ),
        ("modules/b/module.toml", r#"description = "y""#),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/a/module.toml: `after[1]`: unknown module `sdm`");
}

#[test]
fn after_existing_but_disabled_module_is_fine() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/a/module.toml",
            "description = \"x\"\nafter = [\"sddm\"]",
        ),
        (
            "modules/sddm/module.toml",
            "description = \"y\"\ndisabled = true\n",
        ),
    ]);
    let config = load(tmp.path(), Platform::Arch).unwrap();
    let order = crate::graph::resolve(&config).unwrap();
    assert_eq!(order, [ModuleName("a".into())]);
}

#[test]
fn error_type_is_reasonably_small() {
    assert!(
        size_of::<ConfigError>() <= 128,
        "{}",
        size_of::<ConfigError>()
    );
}

#[test]
fn loaded_config_resolves() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/desktop/module.toml",
            "description = \"g\"\nrequires = [\"kitty\"]",
        ),
        (
            "modules/apps/kitty/module.toml",
            "description = \"t\"\nafter = [\"desktop\"]",
        ),
    ]);
    let config = load(tmp.path(), Platform::Arch).unwrap();
    let err = crate::graph::resolve(&config).unwrap_err();
    assert_eq!(
        err.to_string(),
        "dependency cycle: desktop -> kitty -> desktop"
    );
}

#[test]
fn unit_files_are_read_from_the_units_folder() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/backup/module.toml",
            "description = \"x\"\n[units]\nuser = [\"backup@wow.timer\", \"syncthing.service\"]\n",
        ),
        ("modules/backup/units/user/backup@.timer", "[Timer]"),
        ("modules/backup/units/user/backup@.service", "[Service]"),
        (
            "modules/backup/units/user/backup@.service.d/override.conf",
            "[Service]",
        ),
        (
            "modules/backup/units/system/sddm.service.d/override.conf",
            "[Service]",
        ),
        // Payload, never scanned for modules.
        ("modules/backup/units/user/module.toml", "not = [valid"),
    ]);
    let config = load(tmp.path(), Platform::Arch).unwrap();
    let m = &config.modules[&ModuleName("backup".into())];
    let shown: Vec<String> = m.unit_files.iter().map(UnitFile::shown).collect();
    assert_eq!(
        shown,
        [
            "units/system/sddm.service.d/override.conf",
            "units/user/backup@.service",
            "units/user/backup@.service.d/override.conf",
            "units/user/backup@.timer",
            "units/user/module.toml",
        ]
    );
    assert_eq!(
        m.unit_files[0].tracked(),
        TrackedPath::Root("etc/systemd/system/sddm.service.d/override.conf".into())
    );
    assert_eq!(
        m.unit_files[3].tracked(),
        TrackedPath::Home(".config/systemd/user/backup@.timer".into())
    );
    assert_eq!(
        m.unit_files[3].repo(&m.dir),
        m.dir.join("units/user/backup@.timer")
    );
}

#[test]
fn symlink_in_units_is_an_error() {
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/m/module.toml", "description = \"x\""),
        ("modules/m/units/user/real.service", "[Service]"),
    ]);
    std::os::unix::fs::symlink(
        "real.service",
        tmp.path().join("modules/m/units/user/a.service"),
    )
    .unwrap();
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/units/user/a.service: symlinks are not allowed in units/: put the real file here");
}

#[test]
fn units_folder_layout_errors() {
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/m/module.toml", "description = \"x\""),
        ("modules/m/units/foo.service", "[Service]"),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/units/foo.service: only `system/`, `user/`, `daemon/` and `agent/` folders are allowed in units/");

    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/m/module.toml", "description = \"x\""),
        ("modules/m/units/user", "not a dir"),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/units/user: must be a real directory");
}

#[test]
fn unit_listed_under_the_wrong_scope() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/m/module.toml",
            "description = \"x\"\n[units]\nsystem = [\"a.service\", \"backup@x.timer\"]\n",
        ),
        ("modules/m/units/system/a.service", ""),
        ("modules/m/units/user/backup@.timer", ""),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `units.system[1]`: `backup@.timer` is in units/user/, not units/system/; list `backup@x.timer` under `units.user`");
}

#[test]
fn unit_file_also_in_track_of_the_same_module() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/m/module.toml",
            "description = \"x\"\n[files]\ntrack = [\"~/.zshrc\", \"~/.config/systemd\"]\n",
        ),
        ("modules/m/units/user/a.service", ""),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `files.track[1]`: ~/.config/systemd overlaps ~/.config/systemd/user/a.service from units/user/a.service: unit files are tracked from units/, do not also list them in `track`");
}

#[test]
fn two_modules_tracking_the_same_path() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/a/module.toml",
            "description = \"x\"\n[files]\ntrack = [\"~/.config/x\"]\n",
        ),
        (
            "modules/b/module.toml",
            "description = \"x\"\n[files]\ntrack = [\"~/.config/x/y\"]\n",
        ),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"module `a` tracks ~/.config/x (files.track) and module `b` tracks ~/.config/x/y (files.track): a file can belong to one module only");

    // Disabling one of them is enough.
    fs::write(
        tmp.path().join("modules/a/module.toml"),
        "description = \"x\"\ndisabled = true\n[files]\ntrack = [\"~/.config/x\"]\n",
    )
    .unwrap();
    load(tmp.path(), Platform::Arch).unwrap();
}

#[test]
fn unit_file_tracked_by_another_module() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/a/module.toml",
            "description = \"x\"\n[files]\ntrack = [\"/etc/systemd/system\"]\n",
        ),
        ("modules/b/module.toml", "description = \"x\""),
        ("modules/b/units/system/sddm.service.d/override.conf", ""),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"module `a` tracks /etc/systemd/system (files.track) and module `b` tracks /etc/systemd/system/sddm.service.d/override.conf (units/system/sddm.service.d/override.conf): a file can belong to one module only");

    // The same unit file in two modules.
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/a/module.toml", "description = \"x\""),
        ("modules/a/units/user/x.timer", ""),
        ("modules/b/module.toml", "description = \"x\""),
        ("modules/b/units/user/x.timer", ""),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"module `a` tracks ~/.config/systemd/user/x.timer (units/user/x.timer) and module `b` tracks ~/.config/systemd/user/x.timer (units/user/x.timer): a file can belong to one module only");
}

#[test]
fn path_generated_by_the_outer_module_may_be_tracked_by_another() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/hypr/module.toml",
            "description = \"x\"\n[files]\ntrack = [\"~/.config/hypr\"]\ngenerated = [\"~/.config/hypr/noctalia.lua\"]\n",
        ),
        (
            "modules/noctalia/module.toml",
            "description = \"x\"\n[files]\ntrack = [\"~/.config/hypr/noctalia.lua\", \"~/.config/hyprx\"]\n",
        ),
    ]);
    load(tmp.path(), Platform::Arch).unwrap();
}

// --- Platforms -------------------------------------------------------------------------

fn module_of<'c>(config: &'c Config, name: &str) -> &'c Module {
    &config.modules[&ModuleName(name.into())]
}

const KITTY: &str = r#"
description = "Terminal"
platforms = ["arch", "debian", "macos"]
requires = ["base"]

[packages]
pacman = ["kitty"]
cask = ["kitty"]
flatpak = ["org.shared.App"]

[files]
track = ["~/.config/kitty"]

[units]
user = ["kitty.service"]
agent = ["net.kitty.plist"]

[steps]
prepare = "echo top"

[platform.debian]
requires = ["deb"]
packages.apt = ["kitty"]
files.track = ["~/.config/kitty-debian"]
steps.system = "echo debian"

[platform.macos]
files.generated = ["~/Library/kitty.log"]
units.agent = ["net.kitty.extra.plist"]
"#;

fn kitty_tree() -> TempDir {
    tree(&[
        ("domus.toml", ""),
        ("modules/kitty/module.toml", KITTY),
        ("modules/base/module.toml", "description = \"x\""),
        (
            "modules/deb/module.toml",
            "description = \"x\"\nplatforms = [\"debian\"]\n",
        ),
        ("modules/kitty/units/user/kitty.service", ""),
        ("modules/kitty/units/agent/net.kitty.plist", ""),
    ])
}

#[test]
fn effective_module_is_top_level_plus_the_platform_block() {
    let tmp = kitty_tree();
    let pkg = |name: &str, source| PackageSpec {
        name: name.into(),
        source,
    };

    let arch = load(tmp.path(), Platform::Arch).unwrap();
    assert_eq!(arch.platform, Platform::Arch);
    let m = module_of(&arch, "kitty");
    assert_eq!(
        m.platforms,
        Some(vec![Platform::Arch, Platform::Debian, Platform::Macos])
    );
    assert_eq!(m.requires, [ModuleName("base".into())]);
    assert_eq!(
        m.packages,
        [
            pkg("kitty", Source::Pacman),
            pkg("org.shared.App", Source::Flatpak)
        ]
    );
    assert_eq!(m.track, [TrackedPath::Home(".config/kitty".into())]);
    assert_eq!(
        m.units,
        [UnitSpec {
            name: "kitty.service".into(),
            scope: UnitScope::User,
        }]
    );
    // agent/ is validated but only tracked where launchd exists.
    let shown: Vec<String> = m.unit_files.iter().map(UnitFile::shown).collect();
    assert_eq!(shown, ["units/user/kitty.service"]);
    assert_eq!(
        m.steps.keys().copied().collect::<Vec<_>>(),
        [StepPhase::Prepare]
    );
    // Everything declared is kept, for `why`.
    assert_eq!(m.declared.top.packages.len(), 3);
    assert_eq!(m.declared.unit_files.len(), 2);
    assert_eq!(
        m.declared.blocks.keys().copied().collect::<Vec<_>>(),
        [Platform::Debian, Platform::Macos]
    );

    let debian = load(tmp.path(), Platform::Debian).unwrap();
    let m = module_of(&debian, "kitty");
    assert_eq!(
        m.requires,
        [ModuleName("base".into()), ModuleName("deb".into())]
    );
    assert_eq!(
        m.packages,
        [
            pkg("org.shared.App", Source::Flatpak),
            pkg("kitty", Source::Apt)
        ]
    );
    assert_eq!(
        m.track,
        [
            TrackedPath::Home(".config/kitty".into()),
            TrackedPath::Home(".config/kitty-debian".into())
        ]
    );
    assert_eq!(
        m.steps,
        BTreeMap::from([
            (
                StepPhase::Prepare,
                Step {
                    command: StepCommand::Inline("echo top".into()),
                    on_change: false
                }
            ),
            (
                StepPhase::System,
                Step {
                    command: StepCommand::Inline("echo debian".into()),
                    on_change: false
                }
            ),
        ])
    );

    let macos = load(tmp.path(), Platform::Macos).unwrap();
    let m = module_of(&macos, "kitty");
    assert_eq!(m.packages, [pkg("kitty", Source::Cask)]);
    assert_eq!(m.generated, [TrackedPath::Home("Library/kitty.log".into())]);
    let units: Vec<&str> = m.units.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(units, ["net.kitty.plist", "net.kitty.extra.plist"]);
    let shown: Vec<String> = m.unit_files.iter().map(UnitFile::shown).collect();
    assert_eq!(shown, ["units/agent/net.kitty.plist"]);
    assert_eq!(
        m.unit_files[0].tracked(),
        TrackedPath::Home("Library/LaunchAgents/net.kitty.plist".into())
    );
}

#[test]
fn modules_of_other_platforms_are_skipped() {
    let tmp = kitty_tree();
    let config = load(tmp.path(), Platform::Arch).unwrap();
    assert!(config.is_applied(&ModuleName("kitty".into())));
    assert!(!config.is_applied(&ModuleName("deb".into())));
    assert_eq!(
        config.other_platforms().collect::<Vec<_>>(),
        [&ModuleName("deb".into())]
    );
    let order = crate::graph::resolve(&config).unwrap();
    assert_eq!(
        order,
        [ModuleName("base".into()), ModuleName("kitty".into())]
    );

    let config = load(tmp.path(), Platform::Debian).unwrap();
    let order = crate::graph::resolve(&config).unwrap();
    assert_eq!(
        order,
        [
            ModuleName("base".into()),
            ModuleName("deb".into()),
            ModuleName("kitty".into())
        ]
    );
}

#[test]
fn platforms_list_errors() {
    let tmp = single("description = \"x\"\nplatforms = []\n");
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `platforms`: must not be empty: remove it to run the module everywhere");
    let tmp = single("description = \"x\"\nplatforms = [\"arch\", \"macos\", \"arch\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `platforms[2]`: duplicate platform `arch`");
    let tmp = single("description = \"x\"\nplatforms = [\"ubuntu\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @r#"
    invalid [CONFIG]/modules/m/module.toml: TOML parse error at line 2, column 14
      |
    2 | platforms = ["ubuntu"]
      |              ^^^^^^^^
    unknown variant `ubuntu`, expected one of `arch`, `debian`, `fedora`, `opensuse`, `macos`
    "#);
}

#[test]
fn platform_block_errors() {
    let tmp = single("description = \"x\"\n[platform.ubuntu]\npackages.apt = [\"a\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @r#"
    invalid [CONFIG]/modules/m/module.toml: TOML parse error at line 2, column 11
      |
    2 | [platform.ubuntu]
      |           ^^^^^^
    unknown field `ubuntu`, expected one of `arch`, `debian`, `fedora`, `opensuse`, `macos`
    "#);
    let tmp = single("description = \"x\"\n[platform.debian]\ndescription = \"y\"\n");
    let err = load_err(&tmp);
    assert!(err.contains("unknown field `description`"), "{err}");

    let tmp = single("description = \"x\"\n[platform.macos]\nunits.user = [\"a.service\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `platform.macos.units.user`: macos has no user units (scopes there: daemon, agent)");
    let tmp = single("description = \"x\"\n[platform.arch]\npackages.cask = [\"a\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `platform.arch.packages.cask`: arch has no cask (sources there: pacman, aur, flatpak)");

    let tmp =
        single("description = \"x\"\nplatforms = [\"macos\"]\n[units]\nsystem = [\"a.service\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `units.system`: system units are on arch, debian, fedora, opensuse only, none of platforms = ["macos"]: they would never apply"#);
}

#[test]
fn every_platform_is_validated() {
    // A mistake in a block of another platform fails on arch too.
    let tmp = single("description = \"x\"\n[platform.fedora]\nfiles.track = [\"relative\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `platform.fedora.files.track[0]`: path "relative" must start with `~/` or `/`"#);
    let tmp = single(
        "description = \"x\"\n[packages]\nflatpak = [\"a\"]\n[platform.opensuse]\npackages.flatpak = [\"a\"]\n",
    );
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `platform.opensuse.packages.flatpak[0]`: package "a" is also listed in `packages.flatpak`"#);
    let tmp = single(
        "description = \"x\"\n[packages]\nflatpak = [\"a\"]\n[platform.debian]\npackages.apt = [\"a\"]\n",
    );
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `platform.debian.packages.apt[0]`: package "a" is also listed in `packages.flatpak`"#);
    // The same name under the native managers of two platforms is the intended pattern.
    let tmp = single(
        "description = \"x\"\n[packages]\npacman = [\"a\"]\nbrew = [\"a\"]\napt = [\"a\"]\n",
    );
    load(tmp.path(), Platform::Arch).unwrap();

    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/m/module.toml",
            "description = \"x\"\n[platform.macos]\nfiles.track = [\"~/Library/LaunchAgents\"]\n",
        ),
        ("modules/m/units/agent/a.plist", ""),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `platform.macos.files.track[0]`: ~/Library/LaunchAgents overlaps ~/Library/LaunchAgents/a.plist from units/agent/a.plist: unit files are tracked from units/, do not also list them in `track`");

    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/m/module.toml",
            "description = \"x\"\n[platform.macos]\nunits.daemon = [\"a.plist\"]\n",
        ),
        ("modules/m/units/agent/a.plist", ""),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `platform.macos.units.daemon[0]`: `a.plist` is in units/agent/, not units/daemon/; list `a.plist` under `units.agent`");
}

#[test]
fn step_set_at_the_top_level_and_in_a_block() {
    let tmp = single(
        "description = \"x\"\n[steps]\nsystem = \"a\"\n[platform.debian]\nsteps.system = \"b\"\n",
    );
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: steps.system is set at the top level and in platform.debian: keep one (a shared script can branch on $DOMUS_PLATFORM)");
    // Different phases are fine.
    let tmp = single(
        "description = \"x\"\n[steps]\nsystem = \"a\"\n[platform.debian]\nsteps.prepare = \"b\"\n",
    );
    load(tmp.path(), Platform::Arch).unwrap();
}

#[test]
fn requires_and_after_in_blocks() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/a/module.toml",
            "description = \"x\"\n[platform.macos]\nrequires = [\"ghost\"]\n",
        ),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/a/module.toml: `platform.macos.requires[0]`: unknown module `ghost`");
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/a/module.toml",
            "description = \"x\"\n[platform.macos]\nafter = [\"ghost\"]\n",
        ),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/a/module.toml: `platform.macos.after[0]`: unknown module `ghost`");

    // A block may require a module that runs only on its platform.
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/a/module.toml",
            "description = \"x\"\n[platform.macos]\nrequires = [\"mac\"]\n",
        ),
        (
            "modules/mac/module.toml",
            "description = \"x\"\nplatforms = [\"macos\"]\n",
        ),
    ]);
    load(tmp.path(), Platform::Arch).unwrap();
    // At the top level it may not.
    fs::write(
        tmp.path().join("modules/a/module.toml"),
        "description = \"x\"\nrequires = [\"mac\"]\n",
    )
    .unwrap();
    insta::assert_snapshot!(load_err(&tmp), @r#"module `a` requires `mac`, which does not run on arch (platforms = ["macos"])"#);
}

#[test]
fn overlaps_are_checked_per_platform() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/a/module.toml",
            "description = \"x\"\nplatforms = [\"arch\"]\n[files]\ntrack = [\"~/.config/x\"]\n",
        ),
        (
            "modules/b/module.toml",
            "description = \"x\"\n[platform.macos]\nfiles.track = [\"~/.config/x\"]\n",
        ),
    ]);
    load(tmp.path(), Platform::Arch).unwrap();

    fs::write(
        tmp.path().join("modules/b/module.toml"),
        "description = \"x\"\n[platform.arch]\nfiles.track = [\"~/.config/x/y\"]\n",
    )
    .unwrap();
    insta::assert_snapshot!(load_err(&tmp), @"module `a` tracks ~/.config/x (files.track) and module `b` tracks ~/.config/x/y (platform.arch.files.track): a file can belong to one module only");
}

#[test]
fn aur_helper_is_needed_on_the_current_platform_only() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/a/module.toml",
            "description = \"x\"\nplatforms = [\"arch\"]\n[packages]\naur = [\"x-bin\"]\n",
        ),
    ]);
    load(tmp.path(), Platform::Debian).unwrap();
    let err = load(tmp.path(), Platform::Arch).unwrap_err().to_string();
    assert!(err.contains("module `a` lists AUR packages"), "{err}");
}

#[test]
fn duplicate_platform_table_gets_a_hint() {
    let tmp = single(
        "description = \"x\"\n[platform.debian]\npackages.apt = [\"a\"]\n[platform.debian]\nsteps.system = \"b\"\n",
    );
    insta::assert_snapshot!(load_err(&tmp), @r#"
    invalid [CONFIG]/modules/m/module.toml: TOML parse error at line 4, column 11
      |
    4 | [platform.debian]
      |           ^^^^^^
    duplicate key
    hint: write one [platform.<name>] header per platform, with dotted keys under it (packages.flatpak = [...], steps.system = "...")
    "#);
    // Reopening a table that dotted keys defined.
    let tmp = single(
        "description = \"x\"\n[platform.debian]\npackages.apt = [\"a\"]\n[platform.debian.packages]\nflatpak = [\"b\"]\n",
    );
    let err = load_err(&tmp);
    assert!(
        err.contains("duplicate key") && err.contains("hint: "),
        "{err}"
    );
    // The same dotted key twice in a block.
    let tmp = single(
        "description = \"x\"\n[platform.debian]\npackages.apt = [\"a\"]\npackages.apt = [\"b\"]\n",
    );
    let err = load_err(&tmp);
    assert!(
        err.contains("duplicate key") && err.contains("hint: "),
        "{err}"
    );
    // Other duplicate keys get no hint.
    let tmp = single("description = \"x\"\n[files]\ntrack = []\ntrack = []\n");
    let err = load_err(&tmp);
    assert!(
        err.contains("duplicate key") && !err.contains("hint"),
        "{err}"
    );
}

#[test]
fn machines_are_short_lowercase_hostnames() {
    let tmp = single("description = \"x\"\nmachines = [\"Desktop\", \"laptop\"]\n");
    let config = load(tmp.path(), Platform::Arch).unwrap();
    let m = &config.modules[&ModuleName("m".into())];
    assert_eq!(
        m.machines.as_deref(),
        Some(&["desktop".to_owned(), "laptop".to_owned()][..])
    );
    assert!(m.runs_on_machine(Some("laptop")));
    assert!(!m.runs_on_machine(Some("server")));
    assert!(!m.runs_on_machine(None));
}

#[test]
fn machines_list_errors() {
    let tmp = single("description = \"x\"\nmachines = []\n");
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `machines`: must not be empty: remove it to run the module on every machine");
    let tmp = single("description = \"x\"\nmachines = [\"desk.home.lan\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `machines[0]`: "desk.home.lan" is not a machine name: use the short hostname (letters, digits and `-`, without the domain), e.g. "laptop""#);
    let tmp = single("description = \"x\"\nmachines = [\"desk\", \"DESK\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `machines[1]`: "desk" is listed twice"#);
}

#[test]
fn only_modules_of_this_machine_are_applied() {
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/all/module.toml", "description = \"x\"\n"),
        (
            "modules/nvidia/module.toml",
            "description = \"x\"\nmachines = [\"desktop\"]\n",
        ),
    ]);
    let mut config = load(tmp.path(), Platform::Arch).unwrap();
    let nvidia = ModuleName("nvidia".into());
    config.machine = Some("desktop".into());
    assert!(config.is_applied(&nvidia));
    assert_eq!(config.other_machines().count(), 0);
    config.machine = Some("laptop".into());
    assert!(!config.is_applied(&nvidia));
    assert_eq!(config.other_machines().collect::<Vec<_>>(), [&nvidia]);
    config.machine = None;
    assert!(!config.is_applied(&nvidia));
    assert!(config.is_applied(&ModuleName("all".into())));
}

#[test]
fn requires_stays_within_the_required_machines() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/a/module.toml",
            "description = \"x\"\nmachines = [\"desktop\"]\nrequires = [\"gpu\"]\n",
        ),
        (
            "modules/gpu/module.toml",
            "description = \"x\"\nmachines = [\"desktop\", \"server\"]\n",
        ),
    ]);
    load(tmp.path(), Platform::Arch).unwrap();
    fs::write(
        tmp.path().join("modules/a/module.toml"),
        "description = \"x\"\nrequires = [\"gpu\"]\n",
    )
    .unwrap();
    insta::assert_snapshot!(load_err(&tmp), @r#"module `a` requires `gpu`, which runs only on some machines (machines = ["desktop", "server"]): give `a` a `machines` list within those"#);
}

#[test]
fn modules_of_different_machines_may_track_the_same_file() {
    let module = |machines: &str| {
        format!(
            "description = \"x\"\nmachines = {machines}\n[files]\ntrack = [\"~/.config/hypr/monitors.conf\"]\n"
        )
    };
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/desk/module.toml", &module("[\"desktop\"]")),
        ("modules/lap/module.toml", &module("[\"laptop\"]")),
    ]);
    load(tmp.path(), Platform::Arch).unwrap();
    fs::write(
        tmp.path().join("modules/lap/module.toml"),
        module("[\"laptop\", \"desktop\"]"),
    )
    .unwrap();
    assert!(load_err(&tmp).contains("a file can belong to one module only"));
}

#[test]
fn tokens_are_parsed() {
    let tmp = single(
        "description = \"x\"\n[tokens]\nprofile = { command = \"./p.sh\" }\nbase = { glob = \"~/.mozilla/firefox/*.default-release\" }\n[files]\ntrack = [\"~/.mozilla/firefox/{profile}/user.js\"]\n[platform.macos]\nfiles.generated = [\"~/x/{base}\"]\n",
    );
    let config = load(tmp.path(), Platform::Arch).unwrap();
    let m = &config.modules[&ModuleName("m".into())];
    assert_eq!(
        m.tokens["profile"],
        crate::model::TokenSource::Command("./p.sh".into())
    );
    assert_eq!(
        m.tokens["base"],
        crate::model::TokenSource::Glob(TrackedPath::Home(
            ".mozilla/firefox/*.default-release".into()
        ))
    );
    assert_eq!(
        m.track,
        [TrackedPath::Home(
            ".mozilla/firefox/{profile}/user.js".into()
        )]
    );
}

#[test]
fn bad_tokens() {
    for (toml, message) in [
        (
            "[tokens]\nProfile = { command = \"x\" }\n",
            "`tokens.Profile`: \"Profile\" is not a token name",
        ),
        ("[tokens]\np = {}\n", "`tokens.p`: set `command` or `glob`"),
        (
            "[tokens]\np = { command = \"x\", glob = \"~/*\" }\n",
            "`tokens.p`: set `command` or `glob`, not both",
        ),
        (
            "[tokens]\np = { command = \" \" }\n",
            "`tokens.p.command`: must not be empty",
        ),
        (
            "[tokens]\np = { glob = \"~/a/*/b\" }\n",
            "may have `*` and `?` in its last part only",
        ),
        ("[tokens]\np = { glob = \"~/a/b\" }\n", "has no `*` or `?`"),
        (
            "[tokens]\np = { glob = \"a/*\" }\n",
            "must start with `~/` or `/`",
        ),
        ("[tokens]\np = { other = \"x\" }\n", "unknown field `other`"),
        (
            "[files]\ntrack = [\"~/a/{p}/b\"]\n",
            "`files.track[0]`: ~/a/{p}/b: `{p}` is not defined: add it to [tokens]",
        ),
        (
            "[tokens]\np = { command = \"x\" }\n[files]\ntrack = [\"~/a/x{p}/b\"]\n",
            "`files.track[0]`: ~/a/x{p}/b: a token is a whole part of the path",
        ),
        (
            "[platform.fedora]\nfiles.generated = [\"/etc/{q}\"]\n",
            "`platform.fedora.files.generated[0]`: /etc/{q}: `{q}` is not defined",
        ),
    ] {
        let tmp = single(&format!("description = \"x\"\n{toml}"));
        let err = load_err(&tmp);
        assert!(err.contains(message), "{toml}\n{err}");
    }
}

#[test]
fn a_token_name_belongs_to_one_module() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/a/module.toml",
            "description = \"x\"\n[tokens]\np = { command = \"x\" }\n",
        ),
        (
            "modules/b/module.toml",
            "description = \"x\"\ndisabled = true\n[tokens]\np = { command = \"y\" }\n",
        ),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/a/module.toml and [CONFIG]/modules/b/module.toml both define `tokens.p`: rename one of them");
}
