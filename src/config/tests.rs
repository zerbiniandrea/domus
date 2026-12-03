//! Fixture-based tests: write small config trees into a temp dir and load them.

use tempfile::TempDir;

use super::*;
use crate::model::{PackageSpec, Phase, Source, Step, TrackedPath, UnitScope, UnitSpec};

/// A temp config dir; `files` are `(relative path, contents)`.
fn tree(files: &[(&str, &str)]) -> TempDir {
    let tmp = tempfile::tempdir().unwrap();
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
    let err = load(tmp.path()).unwrap_err();
    let root = tmp.path().canonicalize().unwrap();
    err.to_string()
        .replace(&*root.to_string_lossy(), "[CONFIG]")
}

#[test]
fn happy_path_full_module() {
    let tmp = tree(&[
        ("domus.toml", r#"disabled = ["sddm"]"#),
        ("modules/desktop/module.toml", r#"why = "Group""#),
        ("modules/sddm/module.toml", r#"why = "Login""#),
        (
            "modules/wm/noctalia/module.toml",
            r#"
why = "Shell: bar, notifications"
requires = ["hyprland"]
after = ["sddm"]
packages = [
  "noctalia",
  { name = "visual-studio-code-bin", from = "aur" },
  { name = "app.zen_browser.zen", from = "flatpak" },
  { name = "explicit", from = "pacman" },
  { name = "defaulted" },
]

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
    let config = load(tmp.path()).unwrap();
    let root = tmp.path().canonicalize().unwrap();
    assert_eq!(config.dir, root);
    assert_eq!(config.profile.disabled, [ModuleName("sddm".into())]);
    assert!(config.is_disabled(&ModuleName("sddm".into())));
    assert!(!config.is_disabled(&ModuleName("desktop".into())));
    assert_eq!(config.modules.len(), 3);

    let desktop = &config.modules[&ModuleName("desktop".into())];
    assert_eq!(desktop.why, "Group");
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
            pkg("visual-studio-code-bin", Source::Aur),
            pkg("app.zen_browser.zen", Source::Flatpak),
            pkg("explicit", Source::Pacman),
            pkg("defaulted", Source::Pacman),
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
        m.steps[&Phase::System],
        Step::Inline("sysctl --system".into())
    );
    assert_eq!(
        m.steps[&Phase::Session],
        Step::Script(PathBuf::from("scripts/session.sh"))
    );
}

#[test]
fn missing_modules_dir_means_no_modules() {
    let tmp = tree(&[("domus.toml", "")]);
    let config = load(tmp.path()).unwrap();
    assert_eq!(config.profile.disabled, []);
    assert_eq!(config.modules.len(), 0);
}

#[test]
fn relative_config_dir_is_made_absolute() {
    let tmp = single(r#"why = "x""#);
    let nested = tmp.path().join("modules/..");
    let config = load(&nested).unwrap();
    assert!(config.dir.is_absolute());
    assert!(!config.dir.ends_with(".."));
}

#[test]
fn missing_config_dir() {
    let tmp = tree(&[]);
    let err = load(&tmp.path().join("nope")).unwrap_err();
    assert!(matches!(err, ConfigError::ConfigDir { .. }), "{err}");
}

#[test]
fn missing_profile() {
    let tmp = tree(&[("modules/a/module.toml", r#"why = "x""#)]);
    insta::assert_snapshot!(load_err(&tmp), @"cannot read [CONFIG]/domus.toml");
}

#[test]
fn profile_unknown_key() {
    let tmp = tree(&[("domus.toml", "disabled = []\nmodules = []\n")]);
    insta::assert_snapshot!(load_err(&tmp), @r"
    invalid [CONFIG]/domus.toml: TOML parse error at line 2, column 1
      |
    2 | modules = []
      | ^^^^^^^
    unknown field `modules`, expected `disabled`
    ");
}

#[test]
fn profile_empty_module_name() {
    let tmp = tree(&[
        ("domus.toml", r#"disabled = ["a", ""]"#),
        ("modules/a/module.toml", r#"why = "x""#),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/domus.toml: `disabled[1]`: module name must not be empty");
}

#[test]
fn profile_requires_was_removed() {
    let tmp = tree(&[
        ("domus.toml", r#"requires = ["a"]"#),
        ("modules/a/module.toml", r#"why = "x""#),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/domus.toml: `requires` was removed from domus.toml: every module under modules/ is enabled; list exceptions in `disabled`");
}

#[test]
fn profile_requires_was_removed_even_next_to_disabled() {
    let tmp = tree(&[("domus.toml", "disabled = []\nrequires = []\n")]);
    let err = load_err(&tmp);
    assert!(err.contains("`requires` was removed"), "{err}");
}

#[test]
fn profile_disabled_unknown_module() {
    let tmp = tree(&[
        ("domus.toml", r#"disabled = ["a", "nirri"]"#),
        ("modules/a/module.toml", r#"why = "x""#),
        ("modules/niri/module.toml", r#"why = "y""#),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/domus.toml: `disabled[1]`: unknown module `nirri`");
}

#[test]
fn profile_disabled_excludes_module() {
    let tmp = tree(&[
        ("domus.toml", r#"disabled = ["niri"]"#),
        ("modules/a/module.toml", r#"why = "x""#),
        ("modules/wm/niri/module.toml", r#"why = "y""#),
    ]);
    let config = load(tmp.path()).unwrap();
    let order = crate::graph::resolve(&config).unwrap();
    assert_eq!(order, [ModuleName("a".into())]);
}

#[test]
fn toml_syntax_error() {
    let tmp = single("why = \"x\"\n[steps\n");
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
    let tmp = single("why = \"x\"\npackage = [\"a\"]\n");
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
        ("packages = [{ name = \"a\", source = \"aur\" }]", "source"),
        ("[steps]\nsystem = { script = \"s.sh\", args = [] }", "args"),
    ] {
        let tmp = single(&format!("why = \"x\"\n{toml}\n"));
        let err = load_err(&tmp);
        assert!(err.contains(&format!("unknown field `{field}`")), "{err}");
    }
}

#[test]
fn missing_why() {
    let tmp = single("requires = []\n");
    let err = load_err(&tmp);
    assert!(err.contains("missing field `why`"), "{err}");
    assert!(err.contains("modules/m/module.toml"), "{err}");
}

#[test]
fn empty_why() {
    let tmp = single("why = \"  \"\n");
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `why`: must not be empty: say why this module exists");
}

#[test]
fn bad_package_source() {
    let tmp = single("why = \"x\"\npackages = [{ name = \"a\", from = \"snap\" }]\n");
    let err = load_err(&tmp);
    assert!(err.contains("unknown variant `snap`"), "{err}");
    assert!(err.contains("pacman"), "{err}");
}

#[test]
fn bad_package_shape() {
    let tmp = single("why = \"x\"\npackages = [42]\n");
    let err = load_err(&tmp);
    assert!(err.contains("a string or a table"), "{err}");
}

#[test]
fn bad_package_name() {
    let tmp = single("why = \"x\"\npackages = [\"ok\", { name = \"\" }]\n");
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `packages[1]`: invalid package name """#);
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
            "why = \"x\"\n[files]\n{field} = [\"~/ok\", {value:?}]\n"
        ));
        assert_eq!(
            load_err(&tmp),
            format!("[CONFIG]/modules/m/module.toml: `{key}[1]`: {message}"),
        );
    }
}

#[test]
fn bad_unit_name() {
    let tmp = single("why = \"x\"\n[units]\nuser = [\"a b.service\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `units.user[0]`: invalid unit name "a b.service""#);
}

#[test]
fn empty_requires_and_after_names() {
    let tmp = single("why = \"x\"\nrequires = [\"\"]\n");
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `requires[0]`: module name must not be empty");
    let tmp = single("why = \"x\"\nafter = [\"a\", \" \"]\n");
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `after[1]`: module name must not be empty");
}

#[test]
fn empty_inline_step() {
    let tmp = single("why = \"x\"\n[steps]\nsession = \"\"\n");
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `steps.session`: inline command must not be empty");
}

#[test]
fn bad_step_shape() {
    let tmp = single("why = \"x\"\n[steps]\nsystem = [\"a\"]\n");
    let err = load_err(&tmp);
    assert!(err.contains("a string or a table"), "{err}");
}

#[test]
fn missing_script() {
    let tmp = single("why = \"x\"\n[steps]\nsystem = { script = \"nope.sh\" }\n");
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
            "why = \"x\"\n[steps]\nsystem = { script = \"../other/s.sh\" }\n",
        ),
        ("modules/other/s.sh", "echo"),
        ("modules/other/module.toml", "why = \"y\""),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `steps.system.script`: script "../other/s.sh" escapes the module directory"#);
}

#[test]
fn script_symlink_escaping_module_dir() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/m/module.toml",
            "why = \"x\"\n[steps]\nsystem = { script = \"link.sh\" }\n",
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
    let tmp = single("why = \"x\"\n[steps]\nsystem = { script = \"/bin/true\" }\n");
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `steps.system.script`: script "/bin/true" must be relative to the module directory"#);
}

#[test]
fn script_is_directory() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/m/module.toml",
            "why = \"x\"\n[steps]\nsystem = { script = \"dir\" }\n",
        ),
        ("modules/m/dir/f", ""),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @r#"[CONFIG]/modules/m/module.toml: `steps.system.script`: script "dir" is not a file"#);
}

#[test]
fn script_empty() {
    let tmp = single("why = \"x\"\n[steps]\nsystem = { script = \"\" }\n");
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/m/module.toml: `steps.system.script`: script path must not be empty");
}

#[test]
fn duplicate_module_names() {
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/a/kitty/module.toml", r#"why = "x""#),
        ("modules/b/kitty/module.toml", r#"why = "y""#),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"duplicate module `kitty`: [CONFIG]/modules/a/kitty and [CONFIG]/modules/b/kitty");
}

#[test]
fn nested_module_folders() {
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/desktop/module.toml", r#"why = "x""#),
        ("modules/desktop/sub/noctalia/module.toml", r#"why = "y""#),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"module folder [CONFIG]/modules/desktop/sub/noctalia is nested inside module folder [CONFIG]/modules/desktop; module folders cannot contain other modules");
}

#[test]
fn module_file_directly_in_modules_dir() {
    let tmp = tree(&[("domus.toml", ""), ("modules/module.toml", r#"why = "x""#)]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/module.toml must be inside a module folder, not directly in modules/");
}

#[test]
fn deep_grouping_folders_are_fine() {
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/a/b/c/leaf/module.toml", r#"why = "x""#),
        ("modules/a/other/module.toml", r#"why = "y""#),
        ("modules/a/b/notes.txt", "not a module"),
    ]);
    let config = load(tmp.path()).unwrap();
    let names: Vec<_> = config.modules.keys().map(|n| n.0.as_str()).collect();
    assert_eq!(names, ["leaf", "other"]);
}

#[test]
fn module_files_payload_is_not_scanned() {
    // A tracked copy named module.toml (even invalid TOML) is payload, not a module.
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/m/module.toml", r#"why = "x""#),
        ("modules/m/files/home/module.toml", "not = [valid"),
        ("modules/m/files/home/sub/module.toml", ""),
    ]);
    let config = load(tmp.path()).unwrap();
    let names: Vec<_> = config.modules.keys().map(|n| n.0.as_str()).collect();
    assert_eq!(names, ["m"]);
}

#[test]
fn files_folder_outside_a_module_is_scanned() {
    // `files/` is only special directly inside a module folder.
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/files/kitty/module.toml", r#"why = "x""#),
        ("modules/m/other/files/module.toml", r#"why = "y""#),
    ]);
    let config = load(tmp.path()).unwrap();
    let names: Vec<_> = config.modules.keys().map(|n| n.0.as_str()).collect();
    assert_eq!(names, ["files", "kitty"]);
}

#[test]
fn other_subfolders_of_a_module_are_still_checked_for_nesting() {
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/m/module.toml", r#"why = "x""#),
        ("modules/m/scripts/module.toml", r#"why = "y""#),
    ]);
    let err = load(tmp.path()).unwrap_err();
    assert!(matches!(err, ConfigError::NestedModule { .. }), "{err}");
}

#[test]
fn hidden_directories_are_skipped() {
    let tmp = tree(&[
        ("domus.toml", ""),
        ("modules/m/module.toml", r#"why = "x""#),
        ("modules/.git/m/module.toml", "garbage ["),
        ("modules/.trash/x/module.toml", r#"why = "y""#),
        ("modules/g/.cache/m/module.toml", r#"why = "dup""#),
    ]);
    let config = load(tmp.path()).unwrap();
    let names: Vec<_> = config.modules.keys().map(|n| n.0.as_str()).collect();
    assert_eq!(names, ["m"]);
}

#[test]
fn hidden_config_dir_itself_is_allowed() {
    let tmp = tree(&[
        (".dotfiles/domus.toml", ""),
        (".dotfiles/modules/m/module.toml", r#"why = "x""#),
    ]);
    let config = load(&tmp.path().join(".dotfiles")).unwrap();
    assert_eq!(config.modules.len(), 1);
}

#[test]
fn after_unknown_module_is_an_error() {
    let tmp = tree(&[
        ("domus.toml", ""),
        (
            "modules/a/module.toml",
            "why = \"x\"\nafter = [\"b\", \"sdm\"]",
        ),
        ("modules/b/module.toml", r#"why = "y""#),
    ]);
    insta::assert_snapshot!(load_err(&tmp), @"[CONFIG]/modules/a/module.toml: `after[1]`: unknown module `sdm`");
}

#[test]
fn after_existing_but_disabled_module_is_fine() {
    let tmp = tree(&[
        ("domus.toml", r#"disabled = ["sddm"]"#),
        ("modules/a/module.toml", "why = \"x\"\nafter = [\"sddm\"]"),
        ("modules/sddm/module.toml", r#"why = "y""#),
    ]);
    let config = load(tmp.path()).unwrap();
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
            "why = \"g\"\nrequires = [\"kitty\"]",
        ),
        (
            "modules/apps/kitty/module.toml",
            "why = \"t\"\nafter = [\"desktop\"]",
        ),
    ]);
    let config = load(tmp.path()).unwrap();
    let err = crate::graph::resolve(&config).unwrap_err();
    assert_eq!(
        err.to_string(),
        "dependency cycle: desktop -> kitty -> desktop"
    );
}
