//! End-to-end tests of the `domus` binary against a temp `--root` and file-only configs
//! (no packages, units or steps that would touch the real system).
//!
//! The shared starting config lives in `tests/fixtures/`; single-command, read-only cases
//! live in `tests/cmd/` (trycmd, see `tests/cmd.rs`).

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;

use assert_cmd::Command;
use assert_cmd::cargo::cargo_bin_cmd;
use predicates::prelude::*;
use tempfile::TempDir;
use walkdir::WalkDir;

const HOME: &str = "/home/me";

/// A temp dir with a config at `cfg/` and a target root at `root/`.
struct Env {
    tmp: TempDir,
}

impl Env {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("cfg")).unwrap();
        fs::create_dir_all(tmp.path().join("root/home/me")).unwrap();
        // domus reads the platform from the target root.
        fs::create_dir_all(tmp.path().join("root/etc")).unwrap();
        fs::write(tmp.path().join("root/etc/os-release"), "ID=arch\n").unwrap();
        Self { tmp }
    }

    /// A copy of `tests/fixtures/standard/`: module `kitty` tracking `~/.config/kitty` and
    /// module `base` tracking `/etc/hostname`, with repo copies of both and an empty target.
    fn standard() -> Self {
        let env = Self::new();
        env.copy_fixture("standard");
        env
    }

    /// Copies `tests/fixtures/<name>/` over the temp dir, skipping `.keep` placeholders.
    fn copy_fixture(&self, name: &str) {
        let src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        for entry in WalkDir::new(&src) {
            let entry = entry.unwrap();
            let rel = entry.path().strip_prefix(&src).unwrap();
            let dest = self.tmp.path().join(rel);
            if entry.file_type().is_dir() {
                fs::create_dir_all(&dest).unwrap();
            } else if entry.file_name() != ".keep" {
                self.write(
                    rel.to_str().unwrap(),
                    &fs::read_to_string(entry.path()).unwrap(),
                );
            }
        }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.tmp.path().join(rel)
    }

    fn write(&self, rel: &str, data: &str) {
        let p = self.path(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, data).unwrap();
        // Independent of the umask, so modes in snapshots are stable.
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.path(rel)).unwrap()
    }

    fn domus(&self, args: &[&str]) -> Command {
        self.domus_in("cfg", args)
    }

    /// `domus` run from `cwd` (relative to the temp dir).
    fn domus_in(&self, cwd: &str, args: &[&str]) -> Command {
        let mut cmd = cargo_bin_cmd!("domus");
        cmd.env_clear()
            .env("HOME", HOME)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(self.path(cwd))
            .arg("--root")
            .arg(self.path("root"))
            .args(args);
        cmd
    }

    /// stdout of a run, with the temp dir replaced by `[TMP]`.
    fn stdout(&self, args: &[&str], code: i32) -> String {
        let out = self.domus(args).assert().code(code).get_output().clone();
        self.filter(&String::from_utf8(out.stdout).unwrap())
    }

    /// Like [`Self::stdout`], run from `cwd`.
    fn stdout_in(&self, cwd: &str, args: &[&str], code: i32) -> String {
        let out = self
            .domus_in(cwd, args)
            .assert()
            .code(code)
            .get_output()
            .clone();
        self.filter(&String::from_utf8(out.stdout).unwrap())
    }

    fn filter(&self, s: &str) -> String {
        let tmp = self.tmp.path().canonicalize().unwrap();
        s.replace(&*tmp.to_string_lossy(), "[TMP]")
            .replace(&*self.tmp.path().to_string_lossy(), "[TMP]")
    }
}

const KITTY_REPO: &str = "cfg/modules/kitty/files/home/.config/kitty/kitty.conf";
const KITTY_LIVE: &str = "root/home/me/.config/kitty/kitty.conf";
const STATE: &str = "root/home/me/.local/state/domus/state.json";

#[test]
fn plan_exit_codes_and_output() {
    let env = Env::standard();
    insta::assert_snapshot!("plan_initial_diff", env.stdout(&["plan", "--diff"], 2));
    env.domus(&["apply", "--yes"]).assert().success();
    insta::assert_snapshot!("plan_clean", env.stdout(&["plan"], 0));
}

#[test]
fn plan_on_debian_uses_the_debian_block() {
    // Ubuntu counts as debian: kitty's top level plus [platform.debian]. Under --root apt
    // and flatpak are listed as skipped, without running dpkg-query or flatpak.
    let env = Env::new();
    env.copy_fixture("platforms");
    env.write("root/etc/os-release", "ID=ubuntu\nID_LIKE=debian\n");
    insta::assert_snapshot!(env.stdout(&["plan"], 2), @r"
    packages
      - apt: kitty (skipped: apt installs need the live system (--root [TMP]/root))
      - flatpak: net.kovidgoyal.kitty (skipped: flatpak is not supported (--root [TMP]/root))
    files
      + ~/.config/kitty/kitty.conf (kitty): new, mode 644
    system
      > kitty: script debian.sh

    other platforms: iterm
    Plan: write 1 file, run 1 step; 2 skipped.
    ");
}

#[test]
fn modules_for_other_machines_are_listed_not_applied() {
    let env = Env::standard();
    env.write(
        "cfg/modules/kitty/module.toml",
        "description = \"Terminal\"\nmachines = [\"laptop\"]\n[files]\ntrack = [\"~/.config/kitty\"]\n",
    );
    // The hostname inside --root names the machine; the domain is dropped. Module `base`
    // tracks it: same content on both sides, so the plan lists only kitty.
    for path in [
        "root/etc/hostname",
        "cfg/modules/base/files/root/etc/hostname",
    ] {
        env.write(path, "Desktop.home.lan\n");
    }
    insta::assert_snapshot!(env.stdout(&["plan"], 0), @r"
    other machines: kitty (this is desktop)
    Nothing to do.
    ");
    insta::assert_snapshot!(env.stdout(&["--machine", "LAPTOP", "plan"], 2), @r"
    files
      + ~/.config/kitty/kitty.conf (kitty): new, mode 644

    Plan: write 1 file.
    ");
    env.domus(&["--machine", "my.laptop", "plan"])
        .assert()
        .code(1)
        .stderr(predicates::str::contains("is not a machine name"));
}

#[test]
fn plan_does_not_write() {
    let env = Env::standard();
    env.domus(&["plan"]).assert().code(2);
    assert!(!env.path(KITTY_LIVE).exists());
    assert!(!env.path(STATE).exists());
}

#[test]
fn apply_yes_writes_files_and_state() {
    let env = Env::standard();
    fs::set_permissions(env.path(KITTY_REPO), fs::Permissions::from_mode(0o600)).unwrap();
    insta::assert_snapshot!("apply_yes", env.stdout(&["apply", "--yes"], 0));
    assert_eq!(env.read(KITTY_LIVE), "font_size 12\n");
    assert_eq!(
        fs::metadata(env.path(KITTY_LIVE))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o600
    );
    assert_eq!(env.read("root/etc/hostname"), "box\n");
    let state: serde_json::Value = serde_json::from_str(&env.read(STATE)).unwrap();
    assert_eq!(state["version"], 1);
    let files = state["files"].as_object().unwrap();
    let keys: Vec<&str> = files.keys().map(String::as_str).collect();
    assert_eq!(keys, ["/etc/hostname", "~/.config/kitty/kitty.conf"]);
    // A second apply has nothing to do and needs no confirmation.
    let out = env.stdout(&["apply"], 0);
    assert_eq!(out, "Nothing to do.\n");
}

#[test]
fn apply_without_tty_or_yes_is_refused() {
    let env = Env::standard();
    env.domus(&["apply"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("pass --yes"));
    assert!(!env.path(KITTY_LIVE).exists());
}

#[test]
fn mode_only_change_is_shown() {
    let env = Env::standard();
    env.domus(&["apply", "--yes"]).assert().success();
    fs::set_permissions(env.path(KITTY_REPO), fs::Permissions::from_mode(0o755)).unwrap();
    let out = env.stdout(&["plan"], 2);
    assert!(
        out.contains("~ ~/.config/kitty/kitty.conf (kitty): mode 644 -> 755"),
        "{out}"
    );
}

#[test]
fn status_after_live_edit_then_fetch() {
    let env = Env::standard();
    env.domus(&["apply", "--yes"]).assert().success();
    env.domus(&["status"]).assert().code(0).stdout("");

    env.write(KITTY_LIVE, "font_size 14\n");
    insta::assert_snapshot!("status_live_changed", env.stdout(&["status"], 2));
    // plan warns but apply has nothing to write.
    let plan = env.stdout(&["plan"], 0);
    assert!(plan.contains("run `domus fetch`"), "{plan}");

    let out = env.stdout(&["fetch", "~/.config/kitty/kitty.conf"], 0);
    assert_eq!(
        out,
        "==> fetching ~/.config/kitty/kitty.conf\n\n✓ Done: 1 file fetched\n"
    );
    assert_eq!(env.read(KITTY_REPO), "font_size 14\n");
    env.domus(&["status"]).assert().code(0).stdout("");
}

#[test]
fn disabled_module_leaves_leftovers_until_deleted_or_forgotten() {
    let env = Env::standard();
    env.domus(&["apply", "--yes"]).assert().success();
    env.write(
        "cfg/modules/kitty/module.toml",
        "description = \"Terminal\"\ndisabled = true\n\n[files]\ntrack = [\"~/.config/kitty\"]\n",
    );
    env.write("cfg/modules/base/module.toml", "description = \"Base\"\n");

    // Listed, but not a change: apply leaves the files alone.
    insta::assert_snapshot!("plan_leftovers", env.stdout(&["plan"], 0));
    insta::assert_snapshot!("status_leftovers", env.stdout(&["status"], 2));

    env.domus(&["forget", "/etc/nope"])
        .assert()
        .code(1)
        .stderr("error: /etc/nope is not a leftover file: `domus status` lists them\n");
    let out = env.stdout(&["forget", "/home/me/.config/kitty"], 0);
    assert_eq!(
        out,
        "==> forgetting ~/.config/kitty/kitty.conf\n\n✓ Done: 1 leftover forgotten\n"
    );
    assert_eq!(env.read(KITTY_LIVE), "font_size 12\n");

    // Deleted by hand: the next apply drops the record, and nothing is left to report.
    fs::remove_file(env.path("root/etc/hostname")).unwrap();
    env.domus(&["apply", "--yes"]).assert().success();
    assert!(!env.read(STATE).contains("/etc/hostname"));
    env.domus(&["status"]).assert().code(0).stdout("");
}

#[test]
fn forget_delete_removes_unchanged_leftovers_only() {
    let env = Env::standard();
    env.domus(&["apply", "--yes"]).assert().success();
    env.write("cfg/modules/base/module.toml", "description = \"Base\"\n");
    env.write(
        "cfg/modules/kitty/module.toml",
        "description = \"Terminal\"\ndisabled = true\n\n[files]\ntrack = [\"~/.config/kitty\"]\n",
    );

    // Edited after domus wrote it: refused, and nothing else is deleted.
    env.write("root/etc/hostname", "edited\n");
    env.domus(&["forget", "--delete", "/etc/hostname", "~/.config/kitty"])
        .assert()
        .code(1)
        .stderr(
            "error: /etc/hostname changed since domus last synced it: delete it by hand, or \
             `domus forget` it without --delete\n",
        );
    assert!(env.path(KITTY_LIVE).exists());

    let out = env.stdout(&["forget", "--delete", "~/.config/kitty"], 0);
    assert_eq!(
        out,
        "==> deleting ~/.config/kitty/kitty.conf\n\n✓ Done: 1 leftover forgotten, 1 file deleted\n"
    );
    assert!(!env.path(KITTY_LIVE).exists());
    assert_eq!(env.read("root/etc/hostname"), "edited\n");
    assert!(!env.read(STATE).contains("kitty"));
}

#[test]
fn fetch_path_forms_and_untracked() {
    let env = Env::standard();
    env.domus(&["apply", "--yes"]).assert().success();
    env.write(KITTY_LIVE, "a\n");
    env.write("root/etc/hostname", "other\n");
    // A shell-expanded home path (absolute, inside --root) selecting a directory.
    env.domus(&["fetch", "/home/me/.config/kitty"])
        .assert()
        .success();
    assert_eq!(env.read(KITTY_REPO), "a\n");
    assert_eq!(
        env.read("cfg/modules/base/files/root/etc/hostname"),
        "box\n"
    );
    env.domus(&["fetch", "/etc/nope"])
        .assert()
        .code(1)
        .stderr("error: /etc/nope is not tracked by any enabled module\n");
    // Without paths: everything live-changed.
    env.domus(&["fetch"]).assert().success();
    assert_eq!(
        env.read("cfg/modules/base/files/root/etc/hostname"),
        "other\n"
    );
    env.domus(&["fetch"])
        .assert()
        .success()
        .stdout("Nothing to fetch.\n");
}

#[test]
fn conflict_refusal_and_force() {
    let env = Env::standard();
    env.write(KITTY_LIVE, "live\n");
    let out = env
        .domus(&["apply", "--yes"])
        .assert()
        .code(1)
        .get_output()
        .clone();
    insta::assert_snapshot!(
        "apply_conflict_stderr",
        env.filter(&String::from_utf8(out.stderr).unwrap())
    );
    assert_eq!(env.read(KITTY_LIVE), "live\n");

    env.domus(&["fetch"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("refusing to fetch"));
    assert_eq!(env.read(KITTY_REPO), "font_size 12\n");

    env.domus(&["fetch", "--force", "~/.config/kitty"])
        .assert()
        .success();
    assert_eq!(env.read(KITTY_REPO), "live\n");

    // Recreate a conflict and resolve it the other way.
    env.write(KITTY_LIVE, "live 2\n");
    env.write(KITTY_REPO, "repo 2\n");
    env.domus(&["apply", "--yes", "--force"]).assert().success();
    assert_eq!(env.read(KITTY_LIVE), "repo 2\n");
    env.domus(&["status"]).assert().code(0);
}

#[test]
fn session_steps_never_run_under_root() {
    let env = Env::new();
    env.write("cfg/domus.toml", "");
    // Would fail loudly if it ran.
    env.write(
        "cfg/modules/ui/module.toml",
        "description = \"UI\"\n[steps]\nsession = \"exit 7\"\n",
    );
    let out = env
        .domus(&["apply", "--yes"])
        .env("WAYLAND_DISPLAY", "wayland-1")
        .assert()
        .success()
        .get_output()
        .clone();
    let out = env.filter(&String::from_utf8(out.stdout).unwrap());
    assert!(out.contains("target is not the live system"), "{out}");
}

#[test]
fn usage_errors_exit_1_and_help_exits_0() {
    let env = Env::new();
    env.domus(&["frobnicate"]).assert().code(1);
    cargo_bin_cmd!("domus").arg("--help").assert().success();
}

/// Each expansion warning is shown exactly once per command (rendered, not also logged).
/// Standalone (no `Env`) on purpose.
#[test]
fn expansion_warnings_are_shown_once() {
    let tmp = tempfile::tempdir().unwrap();
    let p = |rel: &str| tmp.path().join(rel);
    let put = |rel: &str, data: &str| {
        let path = p(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
    };
    put("cfg/domus.toml", "");
    put("root/etc/os-release", "ID=arch\n");
    put(
        "cfg/modules/kitty/module.toml",
        "description = \"Terminal\"\n[files]\ntrack = [\"~/.config/kitty\"]\n",
    );
    put(
        "cfg/modules/kitty/files/home/.config/kitty/theme.conf",
        "x\n",
    );
    put("root/home/me/real.conf", "y\n");
    fs::create_dir_all(p("root/home/me/.config/kitty")).unwrap();
    std::os::unix::fs::symlink(
        "../../real.conf",
        p("root/home/me/.config/kitty/kitty.conf"),
    )
    .unwrap();

    let needle = "~/.config/kitty/kitty.conf is a symlink";
    for (args, code) in [
        (&["plan"][..], 2),
        (&["status"][..], 2),
        (&["fetch"][..], 0),
        (&["apply", "--yes"][..], 0),
    ] {
        let out = cargo_bin_cmd!("domus")
            .env_clear()
            .env("HOME", HOME)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(p("cfg"))
            .arg("--root")
            .arg(p("root"))
            .args(args)
            .assert()
            .code(code)
            .get_output()
            .clone();
        let all = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(all.matches(needle).count(), 1, "domus {args:?}:\n{all}");
    }
}

#[test]
fn init_creates_registers_and_is_found_from_anywhere() {
    let env = Env::new();
    fs::create_dir_all(env.path("new")).unwrap();
    // stdin is not a terminal: the folder defaults to the current directory and the
    // AGENTS.md question to yes, so nothing is asked. `--no-git` keeps the real git out.
    let out = env
        .domus_in("new", &["init", "--no-git"])
        .assert()
        .success()
        .get_output()
        .clone();
    insta::assert_snapshot!(env.filter(&String::from_utf8(out.stdout).unwrap()), @r#"
    domus will set up a config in the current directory, [TMP]/new

    Creating [TMP]/new
      + modules/
      + domus.toml
      + AGENTS.md

    ✓ This machine's config is now [TMP]/new

    Next
      follow "Start a new config" in `domus guide`
      (also at https://zerbiniandrea.github.io/domus/setup.html#start-a-new-config)
    "#);
    assert!(env.read("new/AGENTS.md").contains("`domus guide`"));
    assert!(!env.path("new/.git").exists());
    // The registration lives in the target's home, never the real one.
    let reg = env.read("root/home/me/.config/domus/config.toml");
    assert!(reg.contains("/new\""), "{reg}");

    // From outside any config, the registered one is used.
    insta::assert_snapshot!(env.stdout_in("root", &["plan"], 0), @"Nothing to do.");

    // A registered config that is gone says what to do.
    fs::remove_dir_all(env.path("new")).unwrap();
    let out = env
        .domus_in("root", &["plan"])
        .assert()
        .code(1)
        .get_output()
        .clone();
    insta::assert_snapshot!(env.filter(&String::from_utf8(out.stderr).unwrap()), @"error: no domus config at [TMP]/new (no domus.toml there): it is this machine's registered config ([TMP]/root/home/me/.config/domus/config.toml): clone your config back there, or run `domus init` in the folder it moved to");
}

#[test]
fn init_in_an_existing_config_only_registers() {
    let env = Env::standard();
    let before = fs::read_dir(env.path("cfg")).unwrap().count();
    env.domus(&["init", "--no-agents"]).assert().success();
    assert_eq!(fs::read_dir(env.path("cfg")).unwrap().count(), before);
    insta::assert_snapshot!(env.stdout_in("root", &["plan"], 2), @r"
    files
      + /etc/hostname (base): new, mode 644
      + ~/.config/kitty/kitty.conf (kitty): new, mode 644

    Plan: write 2 files.
    ");
}

#[test]
fn init_does_not_switch_configs_without_a_yes() {
    let env = Env::standard();
    env.domus(&["init"]).assert().success();
    env.write("other/domus.toml", "");
    env.domus_in("other", &["init"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("pass --yes to answer yes"));
    env.domus_in("other", &["init", "--yes"]).assert().success();
    assert!(
        env.read("root/home/me/.config/domus/config.toml")
            .contains("/other\"")
    );
}

#[test]
fn the_config_is_found_from_a_subfolder() {
    let env = Env::standard();
    insta::assert_snapshot!(env.stdout_in("cfg/modules/kitty", &["status"], 2), @r"
    repo-changed  /etc/hostname (base)
    repo-changed  ~/.config/kitty/kitty.conf (kitty)
    ");
}

#[test]
fn another_config_than_the_registered_one_gets_a_note_when_writing() {
    let env = Env::standard();
    env.write("other/domus.toml", "");
    env.domus_in("other", &["init"]).assert().success();
    // Read-only commands stay quiet; writing ones say which config they use.
    env.domus(&["plan"]).assert().code(2).stderr("");
    let out = env
        .domus(&["apply", "--yes"])
        .assert()
        .success()
        .get_output()
        .clone();
    insta::assert_snapshot!(env.filter(&String::from_utf8(out.stderr).unwrap()), @"note: using the config in [TMP]/cfg, not this machine's registered config [TMP]/other");
}

#[test]
fn guide_prints_the_reference_without_a_config() {
    let env = Env::new();
    let out = env
        .domus_in("root", &["guide"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .starts_with("# domus reference\n")
    );
}

#[test]
fn self_update_without_the_installer_says_how_to_update() {
    let env = Env::new();
    let out = env
        .domus(&["self", "update"])
        .assert()
        .code(1)
        .get_output()
        .clone();
    insta::assert_snapshot!(String::from_utf8(out.stderr).unwrap(), @"error: domus was not installed with its installer (there is no /home/me/.config/domus/domus-receipt.json): update it the way you installed it, for example `cargo install --git https://github.com/zerbiniandrea/domus --locked` or your package manager");
}
