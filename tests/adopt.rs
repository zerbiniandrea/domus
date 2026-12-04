//! End-to-end tests of `domus adopt` against a temp `--root` holding a GNU-stow-like
//! symlink farm.

use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use assert_cmd::cargo::cargo_bin_cmd;
use tempfile::TempDir;
use walkdir::WalkDir;

const HOME: &str = "/home/me";
const STATE: &str = "root/home/me/.local/state/domus/state.json";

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

    /// Modules `kitty` (`~/.config/kitty`), `noctalia` (`~/.config/noctalia`) and `zsh`
    /// (`~/.zshrc`), all live as symlinks into a stow dir at `~/stow`:
    ///
    /// - `~/.config/kitty/kitty.conf` → file link, no repo copy;
    /// - `~/.config/noctalia` → directory link (tree folding) with a file equal to the
    ///   repo, one different from it, a nested link to a file and a dangling link;
    /// - `~/.zshrc` → file link whose repo copy is equal.
    fn stowed() -> Self {
        let env = Self::new();
        env.write("cfg/domus.toml", "");
        for (m, track) in [
            ("kitty", "~/.config/kitty"),
            ("noctalia", "~/.config/noctalia"),
            ("zsh", "~/.zshrc"),
        ] {
            env.write(
                &format!("cfg/modules/{m}/module.toml"),
                &format!("description = \"{m}\"\n[files]\ntrack = [\"{track}\"]\n"),
            );
        }
        env.write(
            "root/home/me/stow/kitty/.config/kitty/kitty.conf",
            "font 12\n",
        );
        let noct = "root/home/me/stow/noctalia/.config/noctalia";
        env.write(&format!("{noct}/settings.json"), "{}\n");
        env.write(&format!("{noct}/colors.json"), "live colors\n");
        env.write("root/home/me/stow/shared/theme.conf", "theme\n");
        env.link("../../../shared/theme.conf", &format!("{noct}/theme.conf"));
        env.link("missing", &format!("{noct}/dangling"));
        env.write("root/home/me/stow/zsh/.zshrc", "export A=1\n");

        env.link(
            "../../stow/kitty/.config/kitty/kitty.conf",
            "root/home/me/.config/kitty/kitty.conf",
        );
        env.link(
            "../stow/noctalia/.config/noctalia",
            "root/home/me/.config/noctalia",
        );
        env.link("stow/zsh/.zshrc", "root/home/me/.zshrc");

        env.write(NOCT_REPO_SETTINGS, "{}\n");
        env.write(NOCT_REPO_COLORS, "repo colors\n");
        env.write("cfg/modules/zsh/files/home/.zshrc", "export A=1\n");
        env
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.tmp.path().join(rel)
    }

    fn write(&self, rel: &str, data: &str) {
        let p = self.path(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, data).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
    }

    fn link(&self, target: &str, rel: &str) {
        let p = self.path(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        symlink(target, p).unwrap();
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.path(rel)).unwrap()
    }

    fn is_symlink(&self, rel: &str) -> bool {
        fs::symlink_metadata(self.path(rel))
            .unwrap()
            .file_type()
            .is_symlink()
    }

    fn domus(&self, args: &[&str]) -> Command {
        let mut cmd = cargo_bin_cmd!("domus");
        cmd.env_clear()
            .env("HOME", HOME)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(self.path("cfg"))
            .arg("--root")
            .arg(self.path("root"))
            .args(args);
        cmd
    }

    fn stdout(&self, args: &[&str], code: i32) -> String {
        let out = self.domus(args).assert().code(code).get_output().clone();
        String::from_utf8(out.stdout).unwrap()
    }

    /// Every entry under the temp dir: path, kind, link target or content, mode.
    fn snapshot(&self) -> Vec<String> {
        let base = self.tmp.path();
        WalkDir::new(base)
            .sort_by_file_name()
            .into_iter()
            .map(|e| {
                let e = e.unwrap();
                let rel = e.path().strip_prefix(base).unwrap().display().to_string();
                let meta = fs::symlink_metadata(e.path()).unwrap();
                let mode = meta.permissions().mode() & 0o7777;
                if meta.file_type().is_symlink() {
                    format!("{rel} -> {}", fs::read_link(e.path()).unwrap().display())
                } else if meta.is_dir() {
                    format!("{rel}/ {mode:o}")
                } else {
                    format!("{rel} {mode:o} {:?}", fs::read(e.path()).unwrap())
                }
            })
            .collect()
    }
}

const KITTY_LIVE: &str = "root/home/me/.config/kitty/kitty.conf";
const KITTY_REPO: &str = "cfg/modules/kitty/files/home/.config/kitty/kitty.conf";
const NOCT_LIVE: &str = "root/home/me/.config/noctalia";
const NOCT_REPO_SETTINGS: &str = "cfg/modules/noctalia/files/home/.config/noctalia/settings.json";
const NOCT_REPO_COLORS: &str = "cfg/modules/noctalia/files/home/.config/noctalia/colors.json";

fn stow_targets(env: &Env) -> Vec<String> {
    let all = env.snapshot();
    all.into_iter()
        .filter(|l| l.starts_with("root/home/me/stow"))
        .collect()
}

#[test]
fn adopts_a_stow_farm() {
    let env = Env::stowed();
    let targets_before = stow_targets(&env);

    // Before: the expansion warning (stdout or stderr) points at `domus adopt`.
    let status = env.domus(&["status"]).assert().get_output().clone();
    let shown =
        String::from_utf8(status.stdout).unwrap() + &String::from_utf8(status.stderr).unwrap();
    assert!(
        shown.contains("~/.config/noctalia is a symlink (live side), skipped; run `domus adopt`"),
        "{shown}"
    );

    let out = env.stdout(&["adopt"], 0);
    assert_eq!(
        out,
        "==> adopting ~/.config/kitty/kitty.conf (file, was a symlink to \
         ../../stow/kitty/.config/kitty/kitty.conf)\n    \
         copy ~/.config/kitty/kitty.conf into the repo (kitty)\n\
         ==> adopting ~/.config/noctalia (directory with 3 files, was a symlink to \
         ../stow/noctalia/.config/noctalia)\n    \
         conflict ~/.config/noctalia/colors.json (noctalia): first sync and repo and live \
         differ; keep live with `domus fetch --force ~/.config/noctalia/colors.json` or repo \
         with `domus apply --force`\n    \
         copy ~/.config/noctalia/theme.conf into the repo (noctalia)\n\
         ==> adopting ~/.zshrc (file, was a symlink to stow/zsh/.zshrc)\n\
         skipped ~/.config/noctalia/dangling (noctalia): dangling symlink to missing\n\
         \n\
         ✓ Done: 3 symlinks adopted\n"
    );

    // Live side: real files with the targets' content.
    assert!(!env.is_symlink(KITTY_LIVE));
    assert_eq!(env.read(KITTY_LIVE), "font 12\n");
    assert!(!env.is_symlink(NOCT_LIVE));
    assert!(!env.is_symlink(&format!("{NOCT_LIVE}/theme.conf")));
    assert_eq!(env.read(&format!("{NOCT_LIVE}/theme.conf")), "theme\n");
    assert_eq!(
        env.read(&format!("{NOCT_LIVE}/colors.json")),
        "live colors\n"
    );
    assert!(!env.path(&format!("{NOCT_LIVE}/dangling")).exists());
    assert!(!env.is_symlink("root/home/me/.zshrc"));
    // The stow dir is untouched.
    assert_eq!(stow_targets(&env), targets_before);

    // Repo side: missing copies written, the conflicting one left alone.
    assert_eq!(env.read(KITTY_REPO), "font 12\n");
    assert_eq!(env.read(NOCT_REPO_COLORS), "repo colors\n");
    assert_eq!(
        env.read("cfg/modules/noctalia/files/home/.config/noctalia/theme.conf"),
        "theme\n"
    );
    let state: serde_json::Value = serde_json::from_str(&env.read(STATE)).unwrap();
    let keys: Vec<&str> = state["files"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "~/.config/kitty/kitty.conf",
            "~/.config/noctalia/settings.json",
            "~/.config/noctalia/theme.conf",
            "~/.zshrc",
        ]
    );

    // Only the conflict is left; status no longer warns about symlinks.
    let status = env.domus(&["status"]).assert().code(2).get_output().clone();
    let shown =
        String::from_utf8(status.stdout).unwrap() + &String::from_utf8(status.stderr).unwrap();
    assert!(
        shown.contains(
            "conflict      ~/.config/noctalia/colors.json (noctalia): first sync and repo and \
             live differ\n"
        ),
        "{shown}"
    );
    assert!(!shown.contains("symlink"), "{shown}");

    // Nothing left to adopt.
    assert_eq!(env.stdout(&["adopt"], 0), "Nothing to adopt.\n");
}

#[test]
fn dry_run_writes_nothing() {
    let env = Env::stowed();
    let before = env.snapshot();
    let out = env.stdout(&["adopt", "--dry-run"], 0);
    assert!(
        out.starts_with(
            "==> would adopt ~/.config/kitty/kitty.conf (file, was a symlink to \
             ../../stow/kitty/.config/kitty/kitty.conf)\n    \
             would copy ~/.config/kitty/kitty.conf into the repo (kitty)\n"
        ),
        "{out}"
    );
    assert!(
        out.contains("conflict ~/.config/noctalia/colors.json"),
        "{out}"
    );
    assert_eq!(env.snapshot(), before);
    assert!(!env.path(STATE).exists());
}

#[test]
fn selected_paths_only() {
    let env = Env::stowed();
    let out = env.stdout(&["adopt", "~/.zshrc"], 0);
    assert_eq!(
        out,
        "==> adopting ~/.zshrc (file, was a symlink to stow/zsh/.zshrc)\n\n✓ Done: 1 symlink adopted\n"
    );
    assert!(env.is_symlink(KITTY_LIVE));
    assert!(env.is_symlink(NOCT_LIVE));
    // Equal to the repo: base recorded, nothing else printed.
    let state: serde_json::Value = serde_json::from_str(&env.read(STATE)).unwrap();
    assert!(state["files"]["~/.zshrc"].is_object());

    // A path inside a tracked directory works through a shell-expanded home path.
    env.domus(&["adopt", "/home/me/.config/kitty/kitty.conf"])
        .assert()
        .success();
    assert!(!env.is_symlink(KITTY_LIVE));

    env.domus(&["adopt", "~/.bashrc"])
        .assert()
        .code(1)
        .stderr("error: ~/.bashrc is not tracked by any enabled module\n");
}

#[test]
fn symlinked_parent_of_a_tracked_path_is_reported() {
    let env = Env::new();
    env.write("cfg/domus.toml", "");
    env.write(
        "cfg/modules/app/module.toml",
        "description = \"app\"\n[files]\ntrack = [\"~/.config/app\"]\n",
    );
    env.write("root/home/me/stow/app/conf", "x\n");
    env.link("stow", "root/home/me/.config");
    let before = env.snapshot();
    let out = env.stdout(&["adopt"], 0);
    assert_eq!(
        out,
        "skipped ~/.config/app (app): ~/.config is a symlink above the tracked path; \
         replace it by hand\nNothing to adopt.\n"
    );
    assert_eq!(env.snapshot(), before);
    assert!(Path::new(&env.path("root/home/me/.config")).is_symlink());
}

#[test]
fn adopts_unit_files_but_not_other_links_in_the_unit_dir() {
    let env = Env::new();
    env.write("cfg/domus.toml", "");
    env.write(
        "cfg/modules/timers/module.toml",
        "description = \"timers\"\n[units]\nuser = [\"foo.timer\"]\n",
    );
    env.write("cfg/modules/timers/units/user/foo.timer", "[Timer]\n");
    env.write("root/home/me/stow/timers/foo.timer", "[Timer]\n");
    let unit_dir = "root/home/me/.config/systemd/user";
    env.link(
        "../../../stow/timers/foo.timer",
        &format!("{unit_dir}/foo.timer"),
    );
    // systemd's enable link and another app's unit: not domus's to adopt.
    env.link(
        "../foo.timer",
        &format!("{unit_dir}/timers.target.wants/foo.timer"),
    );
    env.link(
        "/usr/lib/other.service",
        &format!("{unit_dir}/other.service"),
    );

    let dry = env.stdout(&["adopt", "-n", "~/.config/systemd/user"], 0);
    assert_eq!(
        dry,
        "==> would adopt ~/.config/systemd/user/foo.timer (file, was a symlink to \
         ../../../stow/timers/foo.timer)\n"
    );
    assert!(env.is_symlink(&format!("{unit_dir}/foo.timer")));

    let out = env.stdout(&["adopt"], 0);
    assert_eq!(
        out,
        dry.replacen("would adopt", "adopting", 1) + "\n✓ Done: 1 symlink adopted\n"
    );
    assert!(!env.is_symlink(&format!("{unit_dir}/foo.timer")));
    assert_eq!(env.read(&format!("{unit_dir}/foo.timer")), "[Timer]\n");
    assert!(env.is_symlink(&format!("{unit_dir}/timers.target.wants/foo.timer")));
    assert!(env.is_symlink(&format!("{unit_dir}/other.service")));
    // Equal to the repo copy: in sync, base recorded.
    assert_eq!(env.stdout(&["status"], 0), "");
    assert!(env.read(STATE).contains("~/.config/systemd/user/foo.timer"));
}
