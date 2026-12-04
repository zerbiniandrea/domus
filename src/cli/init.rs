//! `domus init`: start or register this machine's config, and where that registration lives.
//!
//! See docs/src/setup.md and the `domus init` section of docs/src/commands.md.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use crate::config::{MODULES_DIR, PROFILE_FILE};
use crate::files::home_in_root;
use crate::model::Target;

/// The registration file, under the target's home.
pub const REGISTRATION: &str = ".config/domus/config.toml";

const AGENTS_FILE: &str = "AGENTS.md";
/// The guide section the `next:` line points to, also on the docs site.
const START_SECTION: &str = "Start a new config";
const START_URL: &str = "https://zerbiniandrea.github.io/domus/setup.html#start-a-new-config";
const BLOCK_BEGIN: &str = "<!-- domus:begin";
const BLOCK_END: &str = "<!-- domus:end -->";

const PROFILE_TEMPLATE: &str = "\
# Settings for this machine (`domus guide` has the reference). May stay empty.

# aur_helper = \"paru\"   # needed once an enabled module lists AUR packages (Arch)
";

/// The managed block of `AGENTS.md`: only what holds across domus versions; the details
/// come from `domus guide`, which always matches the installed binary.
const AGENTS_BLOCK: &str = "\
<!-- domus:begin (written by `domus init`; rerun it to refresh; edit outside these markers) -->
## domus

This folder is a [domus](https://github.com/zerbiniandrea/domus) config: it describes this
machine (packages, config files, services, setup steps) and domus makes the machine match it.

- Run `domus guide` for the full reference of the installed version (config format, every
  command); read it before changing modules.
- `domus.toml` holds machine settings; each folder under `modules/` with a `module.toml` is
  one module: one intent, with a `description` saying why it exists.
- Tracked files are copies, not symlinks: `modules/<name>/files/home/…` is `~/…` and
  `modules/<name>/files/root/…` is `/…`.
- Safe to run at any time (read-only): `domus plan`, `domus status`,
  `domus why <module|package|path>`.
- `domus fetch` copies files edited on the machine back into this folder.
- Ask the user before `domus apply` (installs packages, writes system files, may use sudo),
  any `--force`, `domus adopt` and `domus forget --delete`.
- Never edit `~/.local/state/domus/state.json`: it is domus's record of the last sync.
<!-- domus:end -->
";

/// What [`init`] needs.
pub struct InitInput<'a> {
    /// Where domus operates; the registration lives under its home.
    pub target: &'a Target,
    /// The working directory, absolute.
    pub cwd: &'a Path,
    /// The folder given on the command line, relative to `cwd`; `None` offers `cwd`.
    pub dir: Option<&'a Path>,
    /// Offer an `AGENTS.md` for a new config.
    pub agents: bool,
}

/// What [`init`] asks the user; `Ok(false)` declines.
pub trait Ask {
    fn ask(&mut self, question: &str, default: bool) -> Result<bool>;
    /// One line of free text; empty takes the default the prompt names.
    fn line(&mut self, prompt: &str) -> Result<String>;
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    config: PathBuf,
}

/// Where the registration file lives for `target`.
pub fn registration_path(target: &Target) -> Result<PathBuf> {
    Ok(home_in_root(target)?.join(REGISTRATION))
}

/// The folder `domus init` registered for this machine, if any.
pub fn registered(target: &Target) -> Result<Option<PathBuf>> {
    let path = registration_path(target)?;
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    let reg: Registration = toml::from_str(&text).with_context(|| {
        format!(
            "invalid {}: run `domus init` in your config folder to rewrite it",
            path.display()
        )
    })?;
    if !reg.config.is_absolute() {
        bail!(
            "invalid {}: `config` must be an absolute path: run `domus init` in your config \
             folder to rewrite it",
            path.display()
        );
    }
    Ok(Some(reg.config))
}

fn register(target: &Target, dir: &Path) -> Result<()> {
    let path = registration_path(target)?;
    let text = toml::to_string(&Registration {
        config: dir.to_path_buf(),
    })
    .context("cannot encode the registration")?;
    let parent = path.parent().unwrap_or(&path);
    fs::create_dir_all(parent).with_context(|| format!("cannot create {}", parent.display()))?;
    fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))
}

/// Sets up the chosen folder as this machine's config: creates it when it has no
/// `domus.toml`, then registers it.
pub fn init(input: &InitInput<'_>, ask: &mut dyn Ask, out: &mut dyn Write) -> Result<()> {
    let previous = registered(input.target)?;
    let dir = &match input.dir {
        Some(dir) => input.cwd.join(dir),
        None => choose_dir(input, ask, out)?,
    };
    let shown = dir.display();
    let exists = dir.join(PROFILE_FILE).is_file();

    if exists {
        refresh_agents_block(dir, out)?;
    } else {
        // Without a folder argument, choosing the folder was the confirmation.
        if input.dir.is_some()
            && !ask.ask(
                &format!("Create a domus config ({PROFILE_FILE}, {MODULES_DIR}/) in {shown}?"),
                true,
            )?
        {
            bail!("aborted");
        }
        // Asked before anything is written, so declining leaves no half-made config.
        let agents = input.agents
            && !dir.join(AGENTS_FILE).exists()
            && ask.ask("Add an AGENTS.md for coding agents working in it?", true)?;
        create(dir, agents, out)?;
    }
    // Registered symlink-free, as the lookup from a working directory sees it.
    let dir = &dir
        .canonicalize()
        .with_context(|| format!("cannot access {shown}"))?;
    let shown = dir.display();

    match previous {
        Some(prev) if prev == *dir => {
            writeln!(out, "{shown} is already this machine's config")?;
        }
        Some(prev) => {
            let question = format!(
                "This machine's config is {}. Switch to {shown}? (state.json keeps the last \
                 sync of the old one: run `domus status` after switching)",
                prev.display()
            );
            if !ask.ask(&question, false)? {
                bail!("aborted: this machine's config is still {}", prev.display());
            }
            register(input.target, dir)?;
            writeln!(out, "this machine's config is now {shown}")?;
        }
        None => {
            register(input.target, dir)?;
            writeln!(out, "this machine's config is now {shown}")?;
        }
    }
    if exists {
        writeln!(out, "next: run `domus plan`")?;
        return Ok(());
    }
    // From elsewhere the registered config is found too, but `cd` puts the user where the
    // guide's steps (writing module files) happen.
    let cd = if input.cwd.canonicalize().ok().as_ref() == Some(dir) {
        String::new()
    } else {
        format!("cd {shown}, then ")
    };
    writeln!(
        out,
        "next: {cd}follow \"{START_SECTION}\" in `domus guide`\n      (also at {START_URL})"
    )?;
    Ok(())
}

/// Without a folder argument: says which folder domus would use, and lets the user type
/// another. A `cwd` that already is a config is taken as it is.
fn choose_dir(input: &InitInput<'_>, ask: &mut dyn Ask, out: &mut dyn Write) -> Result<PathBuf> {
    let cwd = input.cwd;
    if cwd.join(PROFILE_FILE).is_file() {
        return Ok(cwd.to_path_buf());
    }
    let home = home_in_root(input.target)?;
    let is_home = cwd.canonicalize().ok() == home.canonicalize().ok();
    let note = if is_home {
        ", which is your home folder: a subfolder such as ~/domus keeps the config apart"
    } else {
        ""
    };
    writeln!(
        out,
        "domus will set up a config in {} (the current directory{note}).",
        cwd.display()
    )?;
    let answer = ask.line("Press Enter to use it, or type another folder:")?;
    let answer = answer.trim();
    Ok(match answer {
        "" => cwd.to_path_buf(),
        "~" => home,
        _ => match answer.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => cwd.join(answer),
        },
    })
}

fn create(dir: &Path, agents: bool, out: &mut dyn Write) -> Result<()> {
    let modules = dir.join(MODULES_DIR);
    fs::create_dir_all(&modules).with_context(|| format!("cannot create {}", modules.display()))?;
    writeln!(out, "created {}/", modules.display())?;
    write_new(&dir.join(PROFILE_FILE), PROFILE_TEMPLATE, out)?;
    if agents {
        write_new(&dir.join(AGENTS_FILE), AGENTS_BLOCK, out)?;
    }
    // One written by hand before keeps its content; only the block is domus's.
    refresh_agents_block(dir, out)
}

fn write_new(path: &Path, text: &str, out: &mut dyn Write) -> Result<()> {
    fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))?;
    writeln!(out, "created {}", path.display())?;
    Ok(())
}

/// Rewrites the domus block of an existing `AGENTS.md`; a file without one stays as is
/// (the block was removed on purpose, or never wanted).
fn refresh_agents_block(dir: &Path, out: &mut dyn Write) -> Result<()> {
    let path = dir.join(AGENTS_FILE);
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(());
    };
    let Some(updated) = replace_block(&text, AGENTS_BLOCK) else {
        return Ok(());
    };
    if updated != text {
        fs::write(&path, updated).with_context(|| format!("cannot write {}", path.display()))?;
        writeln!(out, "updated the domus section of {}", path.display())?;
    }
    Ok(())
}

/// `text` with its domus block replaced by `block`; `None` without a complete block.
fn replace_block(text: &str, block: &str) -> Option<String> {
    let start = text.find(BLOCK_BEGIN)?;
    let end = start + text[start..].find(BLOCK_END)? + BLOCK_END.len();
    let end = if text[end..].starts_with('\n') {
        end + 1
    } else {
        end
    };
    Some(format!("{}{block}{}", &text[..start], &text[end..]))
}

/// The reference printed by `domus guide`: the guide pages of the docs site
/// (docs/src/SUMMARY.md), in its order.
pub const GUIDE: &str = concat!(
    "# domus reference\n\n",
    include_str!("../../docs/src/setup.md"),
    "\n",
    include_str!("../../docs/src/concepts.md"),
    "\n",
    include_str!("../../docs/src/modules.md"),
    "\n",
    include_str!("../../docs/src/packages.md"),
    "\n",
    include_str!("../../docs/src/files.md"),
    "\n",
    include_str!("../../docs/src/units.md"),
    "\n",
    include_str!("../../docs/src/steps.md"),
    "\n",
    include_str!("../../docs/src/platforms.md"),
    "\n",
    include_str!("../../docs/src/commands.md"),
    "\n",
    include_str!("../../docs/src/stow.md"),
    "\n",
    include_str!("../../docs/src/why.md"),
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guide_has_every_page_of_the_docs_site_in_order() {
        let summary = include_str!("../../docs/src/SUMMARY.md");
        let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/src");
        let mut rest = GUIDE;
        for page in summary
            .lines()
            .filter_map(|l| l.split_once("](")?.1.strip_suffix(')'))
            .filter(|p| *p != "introduction.md")
        {
            let text = fs::read_to_string(docs.join(page)).unwrap();
            let at = rest
                .find(&text)
                .unwrap_or_else(|| panic!("{page} is missing from GUIDE or out of order"));
            rest = &rest[at + text.len()..];
        }
    }

    /// Canned answers, in order; `asked` records every question and prompt.
    #[derive(Default)]
    struct Answers {
        yes_no: Vec<bool>,
        lines: Vec<&'static str>,
        asked: Vec<String>,
    }

    impl Ask for Answers {
        fn ask(&mut self, question: &str, _default: bool) -> Result<bool> {
            self.asked.push(question.to_owned());
            Ok(self.yes_no.remove(0))
        }

        fn line(&mut self, prompt: &str) -> Result<String> {
            self.asked.push(prompt.to_owned());
            Ok(self.lines.remove(0).to_owned())
        }
    }

    fn target(tmp: &Path) -> Target {
        Target {
            root: tmp.join("root"),
            home: PathBuf::from("/home/me"),
        }
    }

    /// `init` canonicalizes the config path, and on macOS the temp dir sits behind a
    /// symlink (`/var` -> `/private/var`), so start from the canonical path.
    fn tempdir() -> tempfile::TempDir {
        tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
    }

    /// `domus init <dir>`, run from `tmp`.
    fn run(tmp: &Path, dir: &Path, answers: Vec<bool>) -> (Result<()>, Vec<String>, String) {
        run_in(
            tmp,
            tmp,
            Some(dir),
            Answers {
                yes_no: answers,
                ..Answers::default()
            },
        )
    }

    fn run_in(
        tmp: &Path,
        cwd: &Path,
        dir: Option<&Path>,
        mut ask: Answers,
    ) -> (Result<()>, Vec<String>, String) {
        let mut out = Vec::new();
        let res = init(
            &InitInput {
                target: &target(tmp),
                cwd,
                dir,
                agents: true,
            },
            &mut ask,
            &mut out,
        );
        let tmp = &*tmp.to_string_lossy();
        let out = String::from_utf8(out).unwrap().replace(tmp, "[TMP]");
        let asked = ask.asked.iter().map(|q| q.replace(tmp, "[TMP]")).collect();
        (res, asked, out)
    }

    #[test]
    fn creates_and_registers_a_new_config() {
        let tmp = tempdir();
        let dir = tmp.path().join("domus");
        let (res, asked, out) = run(tmp.path(), &dir, vec![true, true]);
        res.unwrap();
        assert_eq!(
            asked,
            [
                "Create a domus config (domus.toml, modules/) in [TMP]/domus?".to_owned(),
                "Add an AGENTS.md for coding agents working in it?".to_owned()
            ]
        );
        insta::assert_snapshot!(out, @r#"
        created [TMP]/domus/modules/
        created [TMP]/domus/domus.toml
        created [TMP]/domus/AGENTS.md
        this machine's config is now [TMP]/domus
        next: cd [TMP]/domus, then follow "Start a new config" in `domus guide`
              (also at https://zerbiniandrea.github.io/domus/setup.html#start-a-new-config)
        "#);
        assert!(dir.join("modules").is_dir());
        assert_eq!(
            fs::read_to_string(dir.join("AGENTS.md")).unwrap(),
            AGENTS_BLOCK
        );
        assert_eq!(registered(&target(tmp.path())).unwrap(), Some(dir.clone()));
        // The template is a valid, empty profile.
        crate::config::load(&dir, crate::model::Platform::Arch).unwrap();
    }

    #[test]
    fn declining_agents_md_skips_only_it() {
        let tmp = tempdir();
        let dir = tmp.path().join("domus");
        let (res, _, out) = run(tmp.path(), &dir, vec![true, false]);
        res.unwrap();
        assert!(!out.contains("AGENTS.md"), "{out}");
        assert!(!dir.join("AGENTS.md").exists());
        assert!(dir.join("domus.toml").is_file());
    }

    #[test]
    fn an_agents_md_already_there_is_not_asked_about() {
        let tmp = tempdir();
        let dir = tmp.path().join("domus");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("AGENTS.md"), "# Mine\n").unwrap();
        let (res, asked, _) = run(tmp.path(), &dir, vec![true]);
        res.unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(
            fs::read_to_string(dir.join("AGENTS.md")).unwrap(),
            "# Mine\n"
        );
    }

    #[test]
    fn declining_creates_nothing() {
        let tmp = tempdir();
        let dir = tmp.path().join("domus");
        let (res, _, _) = run(tmp.path(), &dir, vec![false]);
        assert_eq!(res.unwrap_err().to_string(), "aborted");
        assert!(!dir.exists());
        assert_eq!(registered(&target(tmp.path())).unwrap(), None);
    }

    #[test]
    fn without_a_folder_enter_takes_the_current_directory() {
        let tmp = tempdir();
        let cwd = tmp.path().join("work");
        fs::create_dir_all(&cwd).unwrap();
        let (res, asked, out) = run_in(
            tmp.path(),
            &cwd,
            None,
            Answers {
                yes_no: vec![false],
                lines: vec![""],
                ..Answers::default()
            },
        );
        res.unwrap();
        // Choosing the folder was the confirmation: only AGENTS.md is asked about.
        assert_eq!(
            asked,
            [
                "Press Enter to use it, or type another folder:",
                "Add an AGENTS.md for coding agents working in it?",
            ]
        );
        insta::assert_snapshot!(out, @r#"
        domus will set up a config in [TMP]/work (the current directory).
        created [TMP]/work/modules/
        created [TMP]/work/domus.toml
        this machine's config is now [TMP]/work
        next: follow "Start a new config" in `domus guide`
              (also at https://zerbiniandrea.github.io/domus/setup.html#start-a-new-config)
        "#);
    }

    #[test]
    fn without_a_folder_in_home_a_typed_folder_is_used() {
        let tmp = tempdir();
        let home = tmp.path().join("root/home/me");
        fs::create_dir_all(&home).unwrap();
        let (res, _, out) = run_in(
            tmp.path(),
            &home,
            None,
            Answers {
                yes_no: vec![false],
                lines: vec!["~/domus"],
                ..Answers::default()
            },
        );
        res.unwrap();
        insta::assert_snapshot!(out, @r#"
        domus will set up a config in [TMP]/root/home/me (the current directory, which is your home folder: a subfolder such as ~/domus keeps the config apart).
        created [TMP]/root/home/me/domus/modules/
        created [TMP]/root/home/me/domus/domus.toml
        this machine's config is now [TMP]/root/home/me/domus
        next: cd [TMP]/root/home/me/domus, then follow "Start a new config" in `domus guide`
              (also at https://zerbiniandrea.github.io/domus/setup.html#start-a-new-config)
        "#);
        assert!(!home.join("domus.toml").exists());

        // A relative answer is taken from the current directory.
        let (res, _, _) = run_in(
            tmp.path(),
            &home,
            None,
            Answers {
                yes_no: vec![false, true],
                lines: vec!["configs/mine"],
                ..Answers::default()
            },
        );
        res.unwrap();
        assert!(home.join("configs/mine/domus.toml").is_file());
    }

    #[test]
    fn without_a_folder_a_config_in_the_current_directory_is_not_asked_about() {
        let tmp = tempdir();
        let cwd = tmp.path().join("cloned");
        fs::create_dir_all(&cwd).unwrap();
        fs::write(cwd.join("domus.toml"), "").unwrap();
        let (res, asked, out) = run_in(tmp.path(), &cwd, None, Answers::default());
        res.unwrap();
        assert_eq!(asked, Vec::<String>::new());
        insta::assert_snapshot!(out, @r"
        this machine's config is now [TMP]/cloned
        next: run `domus plan`
        ");
    }

    #[test]
    fn the_next_line_names_a_section_of_the_guide() {
        assert!(GUIDE.contains(&format!("\n## {START_SECTION}\n")));
        assert!(START_URL.ends_with("#start-a-new-config"));
    }

    #[test]
    fn an_existing_config_is_registered_untouched() {
        let tmp = tempdir();
        let dir = tmp.path().join("cloned");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("domus.toml"), "").unwrap();
        let (res, asked, out) = run(tmp.path(), &dir, vec![]);
        res.unwrap();
        assert_eq!(asked, Vec::<String>::new());
        insta::assert_snapshot!(out, @r"
        this machine's config is now [TMP]/cloned
        next: run `domus plan`
        ");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        let (res, _, out) = run(tmp.path(), &dir, vec![]);
        res.unwrap();
        insta::assert_snapshot!(out, @r"
        [TMP]/cloned is already this machine's config
        next: run `domus plan`
        ");
    }

    #[test]
    fn switching_configs_asks_first() {
        let tmp = tempdir();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        for d in [&a, &b] {
            fs::create_dir_all(d).unwrap();
            fs::write(d.join("domus.toml"), "").unwrap();
        }
        run(tmp.path(), &a, vec![]).0.unwrap();

        let (res, asked, _) = run(tmp.path(), &b, vec![false]);
        insta::assert_snapshot!(
            res.unwrap_err().to_string().replace(&*tmp.path().to_string_lossy(), "[TMP]"),
            @"aborted: this machine's config is still [TMP]/a"
        );
        assert_eq!(asked.len(), 1);
        assert_eq!(registered(&target(tmp.path())).unwrap(), Some(a));

        run(tmp.path(), &b, vec![true]).0.unwrap();
        assert_eq!(registered(&target(tmp.path())).unwrap(), Some(b));
    }

    #[test]
    fn rerunning_refreshes_only_the_block() {
        let tmp = tempdir();
        let dir = tmp.path().join("domus");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("domus.toml"), "").unwrap();
        let mine =
            "# Mine\n\nkeep\n\n<!-- domus:begin old -->\nstale\n<!-- domus:end -->\n\nafter\n";
        fs::write(dir.join("AGENTS.md"), mine).unwrap();
        let (res, _, out) = run(tmp.path(), &dir, vec![]);
        res.unwrap();
        assert!(
            out.starts_with("updated the domus section of [TMP]/domus/AGENTS.md\n"),
            "{out}"
        );
        let text = fs::read_to_string(dir.join("AGENTS.md")).unwrap();
        assert_eq!(text, format!("# Mine\n\nkeep\n\n{AGENTS_BLOCK}\nafter\n"));
    }

    #[test]
    fn replace_block_needs_both_markers() {
        assert_eq!(replace_block("a <!-- domus:begin x", "B"), None);
        assert_eq!(replace_block("no block", "B"), None);
        assert_eq!(
            replace_block("a\n<!-- domus:begin -->\nx\n<!-- domus:end -->\nz", "B\n").as_deref(),
            Some("a\nB\nz")
        );
    }

    #[test]
    fn a_bad_registration_says_how_to_fix_it() {
        let tmp = tempdir();
        let path = registration_path(&target(tmp.path())).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "config = \"rel\"\n").unwrap();
        let err = registered(&target(tmp.path())).unwrap_err().to_string();
        assert!(err.ends_with("`config` must be an absolute path: run `domus init` in your config folder to rewrite it"), "{err}");
    }
}
