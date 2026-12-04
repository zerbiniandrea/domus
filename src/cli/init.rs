//! `domus init`: start or register this machine's config, and where that registration lives.
//!
//! See docs/src/setup.md and the `domus init` section of docs/src/commands.md.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use crate::backend::{BackendError, Cmd, CommandRunner};
use crate::config::{MODULES_DIR, PROFILE_FILE};
use crate::files::home_in_root;
use crate::model::Target;

use super::render::{self, Paint};

/// The registration file, under the target's home.
pub const REGISTRATION: &str = ".config/domus/config.toml";

const AGENTS_FILE: &str = "AGENTS.md";
/// The guide section the `next:` line points to, also on the docs site.
const START_SECTION: &str = "Start a new config";
const START_URL: &str = "https://zerbiniandrea.github.io/domus/setup.html#start-a-new-config";
const BLOCK_BEGIN: &str = "<!-- domus:begin";
const BLOCK_END: &str = "<!-- domus:end -->";

/// The `domus.toml` of a new config. It pins `min_version` to the `X.Y` of this domus:
/// a new config needs nothing newer, and the line shows that the key exists.
fn profile_template() -> String {
    let version = env!("CARGO_PKG_VERSION");
    let major_minor = version.rsplit_once('.').map_or(version, |(mm, _)| mm);
    format!(
        "\
# Settings for this machine (`domus guide` has the reference).

min_version = \"{major_minor}\"   # the oldest domus that can use this config; raise it when you use a newer key
# aur_helper = \"paru\"   # needed once an enabled module lists AUR packages (Arch)
# sudo = \"doas\"         # the command that runs commands as root (default: sudo)
# merge = \"nvim -d {{live}} {{repo}}\"   # the tool for `domus merge` (default: $DIFFPROG, then vimdiff)
# commit = true          # commit what fetch, merge and adopt write into this folder
"
    )
}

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
    /// The folder given on the command line, relative to `cwd`, or a git URL to clone;
    /// `None` offers `cwd`.
    pub dir: Option<&'a Path>,
    /// What to do about a missing `AGENTS.md`.
    pub agents: Agents,
    /// Offer `git init` for a new config outside a git repository.
    pub git: bool,
    /// Use ANSI colors in the output.
    pub color: bool,
    /// Runs `git`.
    pub runner: &'a dyn CommandRunner,
}

/// `init`'s choice for a missing `AGENTS.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agents {
    /// Ask, for a new config only.
    Ask,
    /// Add it without asking, also to an existing config (`--agents`).
    Add,
    /// Neither ask nor add (`--no-agents`).
    Skip,
}

/// What [`init`] asks the user; `Ok(false)` declines.
pub trait Ask {
    fn ask(&mut self, question: &str, default: bool) -> Result<bool>;
    /// One line of free text; empty takes the default the prompt names.
    fn line(&mut self, prompt: &str) -> Result<String>;
    /// Whether a question was shown, so the output after it starts with a blank line.
    fn prompted(&self) -> bool;
}

/// `init`'s output: sections apart by a blank line, colored like `plan`'s.
struct Report<'a> {
    out: &'a mut dyn Write,
    color: bool,
    /// Something is on the screen already, so the next section starts with a blank line.
    started: bool,
}

impl Report<'_> {
    fn paint(&self, p: Paint, text: &str) -> String {
        render::paint(self.color, p, text)
    }

    fn line(&mut self, text: &str) -> Result<()> {
        writeln!(self.out, "{text}").context("cannot write output")?;
        self.started = true;
        Ok(())
    }

    fn gap(&mut self) -> Result<()> {
        if self.started {
            writeln!(self.out).context("cannot write output")?;
        }
        Ok(())
    }

    fn section(&mut self, title: &str) -> Result<()> {
        self.gap()?;
        let title = self.paint(Paint::Bold, title);
        self.line(&title)
    }

    /// `  + <text>`: something `init` made.
    fn item(&mut self, text: &str) -> Result<()> {
        let marker = self.paint(Paint::Green, "+");
        self.line(&format!("  {marker} {text}"))
    }

    /// `  ~ <text>`: something `init` changed.
    fn changed(&mut self, text: &str) -> Result<()> {
        let marker = self.paint(Paint::Yellow, "~");
        self.line(&format!("  {marker} {text}"))
    }

    /// Continuation lines (a command's stderr) are indented under the label.
    fn warning(&mut self, text: &str) -> Result<()> {
        let label = self.paint(Paint::Yellow, "warning:");
        let text = text.trim_end().replace('\n', "\n    ");
        self.line(&format!("  {label} {text}"))
    }

    /// The outcome, after a blank line.
    fn done(&mut self, text: &str) -> Result<()> {
        self.gap()?;
        let mark = self.paint(Paint::Green, "✓");
        self.line(&format!("{mark} {text}"))
    }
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

/// `path` as the user would type it: `~/…` under the home folder. Only on the real root:
/// under `--root`, `~` would name the user's own home, not the one in the root.
fn tilde(target: &Target, path: &Path) -> String {
    let rest = (target.root == Path::new("/"))
        .then(|| path.strip_prefix(&target.home).ok())
        .flatten();
    match rest {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// What a new config gets, all asked before anything is written, so that declining
/// leaves no half-made config.
struct NewConfig {
    agents: bool,
    git: bool,
    remote: Option<String>,
}

/// Sets up the chosen folder as this machine's config: creates it when it has no
/// `domus.toml`, then registers it.
pub fn init(input: &InitInput<'_>, ask: &mut dyn Ask, out: &mut dyn Write) -> Result<()> {
    let r = &mut Report {
        out,
        color: input.color,
        started: false,
    };
    let previous = registered(input.target)?;
    let dir = &match input.dir {
        Some(arg) => match arg.to_str().filter(|a| is_git_url(a)) {
            Some(url) => clone(input, url, ask)?,
            None => input.cwd.join(arg),
        },
        None => choose_dir(input, ask, r)?,
    };
    let shown = tilde(input.target, dir);
    let exists = dir.join(PROFILE_FILE).is_file();

    let new = if exists {
        None
    } else {
        Some(ask_new(input, dir, &shown, ask)?)
    };
    // Compared as registered, symlink-free; a folder still to be made has no symlinks to
    // resolve.
    let same = previous
        .as_ref()
        .is_some_and(|prev| *prev == dir.canonicalize().unwrap_or_else(|_| dir.clone()));
    if let Some(prev) = previous.as_ref().filter(|_| !same) {
        let prev = tilde(input.target, prev);
        let question = format!(
            "This machine's config is {prev}. Switch to {shown}? (state.json keeps the last \
             sync of the old one: run `domus status` after switching)"
        );
        if !ask.ask(&question, false)? {
            bail!("aborted: this machine's config is still {prev}");
        }
    }

    r.started |= ask.prompted();
    match &new {
        None => update_existing(input, dir, &shown, r)?,
        Some(new) => {
            r.section(&format!("Creating {shown}"))?;
            create(dir, new.agents, r)?;
            if new.git
                && git_init(input.runner, dir, &shown, r)?
                && let Some(url) = &new.remote
            {
                add_remote(input.runner, dir, url, r)?;
            }
        }
    }
    // Registered symlink-free, as the lookup from a working directory sees it.
    let dir = &dir
        .canonicalize()
        .with_context(|| format!("cannot access {}", dir.display()))?;
    let shown = tilde(input.target, dir);
    if same {
        r.done(&format!("{shown} is already this machine's config"))?;
    } else {
        register(input.target, dir)?;
        r.done(&format!("This machine's config is now {shown}"))?;
    }

    r.section("Next")?;
    if exists {
        return r.line("  domus plan");
    }
    // From elsewhere the registered config is found too, but `cd` puts the user where the
    // guide's steps (writing module files) happen.
    if input.cwd.canonicalize().ok().as_ref() != Some(dir) {
        r.line(&format!("  cd {shown}"))?;
    }
    r.line(&format!("  follow \"{START_SECTION}\" in `domus guide`"))?;
    let url = r.paint(Paint::Dim, &format!("(also at {START_URL})"));
    r.line(&format!("  {url}"))
}

/// The questions for a folder without a `domus.toml`.
fn ask_new(input: &InitInput<'_>, dir: &Path, shown: &str, ask: &mut dyn Ask) -> Result<NewConfig> {
    // Without a folder argument, choosing the folder was the confirmation.
    if input.dir.is_some()
        && !ask.ask(
            &format!("Create a domus config ({PROFILE_FILE}, {MODULES_DIR}/) in {shown}?"),
            true,
        )?
    {
        bail!("aborted");
    }
    let agents = !dir.join(AGENTS_FILE).exists()
        && match input.agents {
            Agents::Ask => ask.ask("Add an AGENTS.md for coding agents working in it?", true)?,
            Agents::Add => true,
            Agents::Skip => false,
        };
    // Not shown at all when the folder is already in a repository, as in a dotfiles
    // repo that holds the config in a subfolder.
    let git = input.git
        && !in_git_repo(dir)
        && git_available(input.runner)
        && ask.ask("Set up a git repository in it (`git init`)?", true)?;
    let remote = if git { ask_remote(ask)? } else { None };
    Ok(NewConfig {
        agents,
        git,
        remote,
    })
}

/// An existing config only gets its `AGENTS.md` added (`--agents`) or refreshed.
fn update_existing(input: &InitInput<'_>, dir: &Path, shown: &str, r: &mut Report) -> Result<()> {
    let path = dir.join(AGENTS_FILE);
    let add = input.agents == Agents::Add && !path.exists();
    if add {
        fs::write(&path, AGENTS_BLOCK)
            .with_context(|| format!("cannot write {}", path.display()))?;
    }
    let refreshed = refresh_agents_block(dir)?;
    if !add && !refreshed {
        return Ok(());
    }
    r.section(&format!("Updating {shown}"))?;
    if add {
        r.item(AGENTS_FILE)
    } else {
        r.changed(&format!("{AGENTS_FILE} (domus section updated)"))
    }
}

/// Without a folder argument: says which folder domus would use, and lets the user type
/// another. A `cwd` that already is a config is taken as it is.
fn choose_dir(input: &InitInput<'_>, ask: &mut dyn Ask, r: &mut Report) -> Result<PathBuf> {
    let cwd = input.cwd;
    if cwd.join(PROFILE_FILE).is_file() {
        return Ok(cwd.to_path_buf());
    }
    let home = home_in_root(input.target)?;
    let shown = tilde(input.target, cwd);
    r.line(&format!(
        "domus will set up a config in the current directory, {shown}"
    ))?;
    if cwd.canonicalize().ok() == home.canonicalize().ok() {
        let note = r.paint(Paint::Yellow, "note:");
        r.line(&format!(
            "{note} this is your home folder: a subfolder such as ~/domus keeps the config apart"
        ))?;
    }
    let answer = ask.line(
        "Press Enter to use it, type another folder, or paste a git URL to clone your config:",
    )?;
    let answer = answer.trim();
    if is_git_url(answer) {
        return clone(input, answer, ask);
    }
    resolve(input, answer, cwd)
}

/// A folder typed at a prompt: empty is `default`, `~` and `~/…` are in the home folder,
/// anything else is relative to the working directory.
fn resolve(input: &InitInput<'_>, answer: &str, default: &Path) -> Result<PathBuf> {
    let home = home_in_root(input.target)?;
    Ok(match answer {
        "" => default.to_path_buf(),
        "~" => home,
        _ => match answer.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => input.cwd.join(answer),
        },
    })
}

/// Whether `s` names a git repository rather than a folder, by git's own rule: a
/// `<scheme>://` URL, or the scp-like `[user@]host:path`, with no `/` before the first `:`.
fn is_git_url(s: &str) -> bool {
    if s.contains("://") {
        return true;
    }
    s.split_once(':')
        .is_some_and(|(host, path)| !host.is_empty() && !host.contains('/') && !path.is_empty())
}

/// The folder `git clone` would make for `url`: its last path part, without `.git`.
fn repo_name(url: &str) -> &str {
    let path = url.trim_end_matches('/');
    let last = path.rsplit(['/', ':']).next().unwrap_or(path);
    let name = last.strip_suffix(".git").unwrap_or(last);
    if name.is_empty() { "config" } else { name }
}

/// Clones `url` into a folder the user confirms (default: `<cwd>/<repo name>`), and
/// returns it. The clone must have a `domus.toml` at its root. git's own output says
/// that it cloned.
fn clone(input: &InitInput<'_>, url: &str, ask: &mut dyn Ask) -> Result<PathBuf> {
    if !git_available(input.runner) {
        bail!(
            "cloning {url} needs git: install it, or clone the repository yourself and run `domus init <folder>`"
        );
    }
    let default = input.cwd.join(repo_name(url));
    let answer = ask.line(&format!(
        "Clone into {}? Press Enter, or type another folder:",
        tilde(input.target, &default)
    ))?;
    let dir = resolve(input, answer.trim(), &default)?;
    // On the terminal, so git can show progress and ask for a passphrase or password.
    let cmd = Cmd::new("git").args(["clone", "--"]).arg(url).arg(&dir);
    let status = input.runner.interactive(&cmd)?;
    if !status.success() {
        bail!("`{cmd}` failed ({status})");
    }
    if !dir.join(PROFILE_FILE).is_file() {
        bail!(
            "{} has no {PROFILE_FILE} at its root, so it is not a domus config: if the config \
             is in a subfolder, run `domus init <that folder>`",
            dir.display()
        );
    }
    Ok(dir)
}

/// Asked with the other questions, before `git init`: a remote to push to. `None` for an
/// empty answer (the default without a terminal).
fn ask_remote(ask: &mut dyn Ask) -> Result<Option<String>> {
    let url =
        ask.line("Remote to push to, such as git@github.com:you/dotfiles (Enter to skip):")?;
    let url = url.trim();
    Ok((!url.is_empty()).then(|| url.to_owned()))
}

/// Adds `url` as `origin`; a failure only warns.
fn add_remote(runner: &dyn CommandRunner, dir: &Path, url: &str, r: &mut Report) -> Result<()> {
    let cmd = Cmd::new("git")
        .arg("-C")
        .arg(dir)
        .args(["remote", "add", "origin", url]);
    match runner.output(&cmd) {
        Ok(o) if o.status.success() => r.item(&format!("remote origin: {url}")),
        Ok(o) => r.warning(
            &BackendError::command_failed(cmd.to_string(), o.status, &o.stderr).to_string(),
        ),
        Err(e) => r.warning(&e.to_string()),
    }
}

fn create(dir: &Path, agents: bool, r: &mut Report) -> Result<()> {
    let modules = dir.join(MODULES_DIR);
    fs::create_dir_all(&modules).with_context(|| format!("cannot create {}", modules.display()))?;
    r.item(&format!("{MODULES_DIR}/"))?;
    write_new(dir, PROFILE_FILE, &profile_template(), r)?;
    if agents {
        write_new(dir, AGENTS_FILE, AGENTS_BLOCK, r)?;
    }
    // One written by hand before keeps its content; only the block is domus's.
    if refresh_agents_block(dir)? {
        r.changed(&format!("{AGENTS_FILE} (domus section updated)"))?;
    }
    Ok(())
}

/// Whether `dir` or a folder above it has a `.git` (a folder, or a file in a worktree).
fn in_git_repo(dir: &Path) -> bool {
    dir.ancestors().any(|d| d.join(".git").exists())
}

/// On macOS, `/usr/bin/git` is a stub that opens the Command Line Tools installer when the
/// tools are missing, so they must be there before domus runs it.
fn git_available(runner: &dyn CommandRunner) -> bool {
    if !runner.has_program("git") {
        return false;
    }
    !cfg!(target_os = "macos")
        || runner
            .output(&Cmd::new("xcode-select").arg("-p"))
            .is_ok_and(|o| o.status.success())
}

/// A failure only warns: the config is made, and `git init` can be run by hand. Returns
/// whether the repository was made.
fn git_init(runner: &dyn CommandRunner, dir: &Path, shown: &str, r: &mut Report) -> Result<bool> {
    let cmd = Cmd::new("git").args(["init", "--quiet"]).arg(dir);
    let failure = match runner.output(&cmd) {
        Ok(o) if o.status.success() => {
            r.item("git repository")?;
            return Ok(true);
        }
        Ok(o) => BackendError::command_failed(cmd.to_string(), o.status, &o.stderr),
        Err(e) => e,
    };
    r.warning(&format!("{failure}\nrun `git init` in {shown} yourself"))?;
    Ok(false)
}

fn write_new(dir: &Path, name: &str, text: &str, r: &mut Report) -> Result<()> {
    let path = dir.join(name);
    fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))?;
    r.item(name)
}

/// Rewrites the domus block of an existing `AGENTS.md`, and returns whether it changed; a
/// file without one stays as is (the block was removed on purpose, or never wanted).
fn refresh_agents_block(dir: &Path) -> Result<bool> {
    let path = dir.join(AGENTS_FILE);
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(false);
    };
    let Some(updated) = replace_block(&text, AGENTS_BLOCK) else {
        return Ok(false);
    };
    if updated == text {
        return Ok(false);
    }
    fs::write(&path, updated).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(true)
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

    use crate::backend::{FakeRunner, Reply};

    #[test]
    fn tilde_shortens_the_home_folder_only_on_the_real_root() {
        let mut t = Target {
            root: PathBuf::from("/"),
            home: PathBuf::from("/home/me"),
            sudo: "sudo".into(),
        };
        assert_eq!(tilde(&t, Path::new("/home/me")), "~");
        assert_eq!(tilde(&t, Path::new("/home/me/domus")), "~/domus");
        assert_eq!(tilde(&t, Path::new("/home/meme")), "/home/meme");
        assert_eq!(tilde(&t, Path::new("/srv/domus")), "/srv/domus");
        t.root = PathBuf::from("/mnt");
        assert_eq!(
            tilde(&t, Path::new("/mnt/home/me/domus")),
            "/mnt/home/me/domus"
        );
    }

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

        fn prompted(&self) -> bool {
            !self.asked.is_empty()
        }
    }

    fn target(tmp: &Path) -> Target {
        Target {
            root: tmp.join("root"),
            home: PathBuf::from("/home/me"),
            sudo: "sudo".into(),
        }
    }

    /// `init` canonicalizes the config path, and on macOS the temp dir sits behind a
    /// symlink (`/var` -> `/private/var`), so start from the canonical path.
    fn tempdir() -> tempfile::TempDir {
        tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
    }

    /// `domus init <dir>`, run from `tmp`.
    fn run(tmp: &Path, dir: &Path, answers: Vec<bool>) -> (Result<()>, Vec<String>, String) {
        run_with(tmp, dir, answers, &no_git())
    }

    /// No `git` on `PATH`, so the git question stays out of the tests about the rest.
    fn no_git() -> FakeRunner {
        FakeRunner::new().without_program("git")
    }

    /// `domus init <dir>`, run from `tmp`, with `runner` for git.
    fn run_with(
        tmp: &Path,
        dir: &Path,
        answers: Vec<bool>,
        runner: &FakeRunner,
    ) -> (Result<()>, Vec<String>, String) {
        run_in(
            tmp,
            tmp,
            Some(dir),
            Answers {
                yes_no: answers,
                ..Answers::default()
            },
            runner,
        )
    }

    fn run_in(
        tmp: &Path,
        cwd: &Path,
        dir: Option<&Path>,
        ask: Answers,
        runner: &FakeRunner,
    ) -> (Result<()>, Vec<String>, String) {
        run_full(tmp, cwd, dir, ask, runner, Agents::Ask)
    }

    fn run_full(
        tmp: &Path,
        cwd: &Path,
        dir: Option<&Path>,
        mut ask: Answers,
        runner: &FakeRunner,
        agents: Agents,
    ) -> (Result<()>, Vec<String>, String) {
        let mut out = Vec::new();
        let res = init(
            &InitInput {
                target: &target(tmp),
                cwd,
                dir,
                agents,
                git: true,
                color: false,
                runner,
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

        Creating [TMP]/domus
          + modules/
          + domus.toml
          + AGENTS.md

        ✓ This machine's config is now [TMP]/domus

        Next
          cd [TMP]/domus
          follow "Start a new config" in `domus guide`
          (also at https://zerbiniandrea.github.io/domus/setup.html#start-a-new-config)
        "#);
        assert!(dir.join("modules").is_dir());
        assert_eq!(
            fs::read_to_string(dir.join("AGENTS.md")).unwrap(),
            AGENTS_BLOCK
        );
        assert_eq!(registered(&target(tmp.path())).unwrap(), Some(dir.clone()));
        // The template is a valid profile, pinned to this version.
        let profile = fs::read_to_string(dir.join("domus.toml")).unwrap();
        let major_minor = env!("CARGO_PKG_VERSION").rsplitn(2, '.').last().unwrap();
        assert!(
            profile.contains(&format!("\nmin_version = \"{major_minor}\" ")),
            "{profile}"
        );
        crate::config::load(&dir, crate::model::Platform::Arch).unwrap();
    }

    const GIT_QUESTION: &str = "Set up a git repository in it (`git init`)?";

    #[test]
    fn a_new_config_outside_git_is_offered_git_init_and_a_remote() {
        let tmp = tempdir();
        let dir = tmp.path().join("domus");
        let runner = FakeRunner::new();
        let (res, asked, out) = run_in(
            tmp.path(),
            tmp.path(),
            Some(&dir),
            Answers {
                yes_no: vec![true, false, true],
                lines: vec![" git@github.com:me/dotfiles "],
                ..Answers::default()
            },
            &runner,
        );
        res.unwrap();
        assert_eq!(asked[2], GIT_QUESTION);
        assert_eq!(asked[3], REMOTE_PROMPT);
        assert_eq!(
            runner.command_lines(),
            [
                format!("git init --quiet {}", dir.display()),
                format!(
                    "git -C {} remote add origin git@github.com:me/dotfiles",
                    dir.display()
                )
            ]
        );
        insta::assert_snapshot!(out, @r#"

        Creating [TMP]/domus
          + modules/
          + domus.toml
          + git repository
          + remote origin: git@github.com:me/dotfiles

        ✓ This machine's config is now [TMP]/domus

        Next
          cd [TMP]/domus
          follow "Start a new config" in `domus guide`
          (also at https://zerbiniandrea.github.io/domus/setup.html#start-a-new-config)
        "#);
    }

    const REMOTE_PROMPT: &str =
        "Remote to push to, such as git@github.com:you/dotfiles (Enter to skip):";

    #[test]
    fn an_empty_remote_adds_none() {
        let tmp = tempdir();
        let dir = tmp.path().join("domus");
        let runner = FakeRunner::new();
        let (res, _, _) = run_in(
            tmp.path(),
            tmp.path(),
            Some(&dir),
            Answers {
                yes_no: vec![true, false, true],
                lines: vec![""],
                ..Answers::default()
            },
            &runner,
        );
        res.unwrap();
        assert_eq!(
            runner.command_lines(),
            [format!("git init --quiet {}", dir.display())]
        );
    }

    #[test]
    fn git_urls_and_folders() {
        for url in [
            "https://github.com/me/dotfiles.git",
            "ssh://git@host/me/d",
            "file:///srv/d",
            "git@github.com:me/dotfiles",
            "host:d",
        ] {
            assert!(is_git_url(url), "{url}");
        }
        for folder in ["", "~/domus", "./a:b", "/srv/a:b", "dotfiles", ":x", "x:"] {
            assert!(!is_git_url(folder), "{folder}");
        }
        assert_eq!(repo_name("git@github.com:me/dotfiles.git"), "dotfiles");
        assert_eq!(repo_name("https://host/me/conf/"), "conf");
        assert_eq!(repo_name("host:d"), "d");
    }

    /// `git clone` faked: the runner succeeds, and the "clone" is made beforehand.
    fn fake_clone(dir: &Path, with_config: bool) {
        fs::create_dir_all(dir.join("modules")).unwrap();
        if with_config {
            fs::write(dir.join("domus.toml"), "").unwrap();
        }
    }

    #[test]
    fn a_url_argument_is_cloned_then_registered() {
        let tmp = tempdir();
        let dir = tmp.path().join("dotfiles");
        fake_clone(&dir, true);
        let runner = FakeRunner::new();
        let (res, asked, out) = run_in(
            tmp.path(),
            tmp.path(),
            Some(Path::new("git@github.com:me/dotfiles.git")),
            Answers {
                lines: vec![""],
                ..Answers::default()
            },
            &runner,
        );
        res.unwrap();
        assert_eq!(
            asked,
            ["Clone into [TMP]/dotfiles? Press Enter, or type another folder:"]
        );
        let calls = runner.invocations();
        assert_eq!(
            runner.command_lines(),
            [format!(
                "git clone -- git@github.com:me/dotfiles.git {}",
                dir.display()
            )]
        );
        assert!(calls[0].interactive);
        insta::assert_snapshot!(out, @r"

        ✓ This machine's config is now [TMP]/dotfiles

        Next
          domus plan
        ");
        assert_eq!(registered(&target(tmp.path())).unwrap(), Some(dir));
    }

    #[test]
    fn a_url_typed_at_the_prompt_is_cloned_where_asked() {
        let tmp = tempdir();
        let home = tmp.path().join("root/home/me");
        let dir = home.join("cfg");
        fake_clone(&dir, true);
        let (res, _, _) = run_in(
            tmp.path(),
            &home,
            None,
            Answers {
                lines: vec!["https://host/me/dotfiles", "~/cfg"],
                ..Answers::default()
            },
            &FakeRunner::new(),
        );
        res.unwrap();
        assert_eq!(registered(&target(tmp.path())).unwrap(), Some(dir));
    }

    #[test]
    fn a_clone_without_domus_toml_is_not_registered() {
        let tmp = tempdir();
        fake_clone(&tmp.path().join("notes"), false);
        let (res, _, _) = run_in(
            tmp.path(),
            tmp.path(),
            Some(Path::new("host:notes")),
            Answers {
                lines: vec![""],
                ..Answers::default()
            },
            &FakeRunner::new(),
        );
        insta::assert_snapshot!(res.unwrap_err().to_string().replace(&*tmp.path().to_string_lossy(), "[TMP]"), @"[TMP]/notes has no domus.toml at its root, so it is not a domus config: if the config is in a subfolder, run `domus init <that folder>`");
        assert_eq!(registered(&target(tmp.path())).unwrap(), None);
    }

    #[test]
    fn a_failed_clone_stops() {
        let tmp = tempdir();
        let dir = tmp.path().join("d");
        let runner = FakeRunner::new().with(
            format!("git clone -- host:d {}", dir.display()),
            Reply::exit(128, "", ""),
        );
        let (res, _, out) = run_in(
            tmp.path(),
            tmp.path(),
            Some(Path::new("host:d")),
            Answers {
                lines: vec![""],
                ..Answers::default()
            },
            &runner,
        );
        assert!(
            res.unwrap_err()
                .to_string()
                .contains("failed (exit code 128)")
        );
        assert_eq!(out, "");
        assert_eq!(registered(&target(tmp.path())).unwrap(), None);
    }

    #[test]
    fn cloning_without_git_says_so() {
        let tmp = tempdir();
        let (res, _, _) = run_in(
            tmp.path(),
            tmp.path(),
            Some(Path::new("host:d")),
            Answers::default(),
            &no_git(),
        );
        assert!(res.unwrap_err().to_string().contains("needs git"));
    }

    #[test]
    fn declining_git_runs_nothing() {
        let tmp = tempdir();
        let dir = tmp.path().join("domus");
        let runner = FakeRunner::new();
        let (res, _, _) = run_with(tmp.path(), &dir, vec![true, false, false], &runner);
        res.unwrap();
        assert_eq!(runner.command_lines(), Vec::<String>::new());
        assert!(dir.join("domus.toml").is_file());
    }

    #[test]
    fn a_folder_inside_a_git_repository_is_not_asked_about_git() {
        let tmp = tempdir();
        fs::create_dir_all(tmp.path().join("dotfiles/.git")).unwrap();
        let dir = tmp.path().join("dotfiles/domus");
        let runner = FakeRunner::new();
        let (res, asked, _) = run_with(tmp.path(), &dir, vec![true, false], &runner);
        res.unwrap();
        assert!(!asked.iter().any(|q| q == GIT_QUESTION), "{asked:?}");
        assert_eq!(runner.command_lines(), Vec::<String>::new());
        assert_eq!(runner.lookups(), Vec::<String>::new());
    }

    #[test]
    fn without_git_on_path_git_is_not_asked_about() {
        let tmp = tempdir();
        let dir = tmp.path().join("domus");
        let runner = no_git();
        let (res, asked, _) = run_with(tmp.path(), &dir, vec![true, false], &runner);
        res.unwrap();
        assert!(!asked.iter().any(|q| q == GIT_QUESTION), "{asked:?}");
        assert_eq!(runner.lookups(), ["git"]);
    }

    #[test]
    fn a_failed_git_init_warns_and_still_registers() {
        let tmp = tempdir();
        let dir = tmp.path().join("domus");
        let runner = FakeRunner::new().with(
            format!("git init --quiet {}", dir.display()),
            Reply::exit(128, "", "fatal: boom\n"),
        );
        // The remote is asked before `git init`, and not added after it failed.
        let (res, _, out) = run_in(
            tmp.path(),
            tmp.path(),
            Some(&dir),
            Answers {
                yes_no: vec![true, false, true],
                lines: vec!["git@github.com:me/dotfiles"],
                ..Answers::default()
            },
            &runner,
        );
        res.unwrap();
        insta::assert_snapshot!(out, @r#"

        Creating [TMP]/domus
          + modules/
          + domus.toml
          warning: `git init --quiet [TMP]/domus` failed (exit code 128):
            fatal: boom
            run `git init` in [TMP]/domus yourself

        ✓ This machine's config is now [TMP]/domus

        Next
          cd [TMP]/domus
          follow "Start a new config" in `domus guide`
          (also at https://zerbiniandrea.github.io/domus/setup.html#start-a-new-config)
        "#);
    }

    #[test]
    fn an_existing_config_is_not_asked_about_git() {
        let tmp = tempdir();
        let dir = tmp.path().join("cloned");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("domus.toml"), "").unwrap();
        let runner = FakeRunner::new();
        let (res, asked, _) = run_with(tmp.path(), &dir, vec![], &runner);
        res.unwrap();
        assert_eq!(asked, Vec::<String>::new());
        assert_eq!(runner.lookups(), Vec::<String>::new());
    }

    /// `domus init <dir> --agents`, run from `tmp`.
    fn run_agents(tmp: &Path, dir: &Path, answers: Vec<bool>) -> (Result<()>, Vec<String>, String) {
        let ask = Answers {
            yes_no: answers,
            ..Answers::default()
        };
        run_full(tmp, tmp, Some(dir), ask, &no_git(), Agents::Add)
    }

    #[test]
    fn agents_flag_adds_an_agents_md_to_an_existing_config() {
        let tmp = tempdir();
        let dir = tmp.path().join("cloned");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("domus.toml"), "").unwrap();
        let (res, asked, out) = run_agents(tmp.path(), &dir, vec![]);
        res.unwrap();
        assert_eq!(asked, Vec::<String>::new());
        insta::assert_snapshot!(out, @r"
        Updating [TMP]/cloned
          + AGENTS.md

        ✓ This machine's config is now [TMP]/cloned

        Next
          domus plan
        ");
        assert_eq!(
            fs::read_to_string(dir.join("AGENTS.md")).unwrap(),
            AGENTS_BLOCK
        );
    }

    #[test]
    fn agents_flag_keeps_an_agents_md_without_the_block() {
        let tmp = tempdir();
        let dir = tmp.path().join("cloned");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("domus.toml"), "").unwrap();
        fs::write(dir.join("AGENTS.md"), "# mine\n").unwrap();
        run_agents(tmp.path(), &dir, vec![]).0.unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("AGENTS.md")).unwrap(),
            "# mine\n"
        );
    }

    #[test]
    fn agents_flag_on_a_new_config_does_not_ask() {
        let tmp = tempdir();
        let dir = tmp.path().join("domus");
        let (res, asked, _) = run_agents(tmp.path(), &dir, vec![true]);
        res.unwrap();
        assert_eq!(
            asked,
            ["Create a domus config (domus.toml, modules/) in [TMP]/domus?"]
        );
        assert!(dir.join("AGENTS.md").is_file());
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
            &no_git(),
        );
        res.unwrap();
        // Choosing the folder was the confirmation: only AGENTS.md is asked about.
        assert_eq!(
            asked,
            [
                "Press Enter to use it, type another folder, or paste a git URL to clone your config:",
                "Add an AGENTS.md for coding agents working in it?",
            ]
        );
        insta::assert_snapshot!(out, @r#"
        domus will set up a config in the current directory, [TMP]/work

        Creating [TMP]/work
          + modules/
          + domus.toml

        ✓ This machine's config is now [TMP]/work

        Next
          follow "Start a new config" in `domus guide`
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
            &no_git(),
        );
        res.unwrap();
        insta::assert_snapshot!(out, @r#"
        domus will set up a config in the current directory, [TMP]/root/home/me
        note: this is your home folder: a subfolder such as ~/domus keeps the config apart

        Creating [TMP]/root/home/me/domus
          + modules/
          + domus.toml

        ✓ This machine's config is now [TMP]/root/home/me/domus

        Next
          cd [TMP]/root/home/me/domus
          follow "Start a new config" in `domus guide`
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
            &no_git(),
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
        let (res, asked, out) = run_in(tmp.path(), &cwd, None, Answers::default(), &no_git());
        res.unwrap();
        assert_eq!(asked, Vec::<String>::new());
        insta::assert_snapshot!(out, @r"
        ✓ This machine's config is now [TMP]/cloned

        Next
          domus plan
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
        ✓ This machine's config is now [TMP]/cloned

        Next
          domus plan
        ");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        let (res, _, out) = run(tmp.path(), &dir, vec![]);
        res.unwrap();
        insta::assert_snapshot!(out, @r"
        ✓ [TMP]/cloned is already this machine's config

        Next
          domus plan
        ");
    }

    #[test]
    fn declining_the_switch_creates_nothing() {
        let tmp = tempdir();
        let a = tmp.path().join("a");
        fs::create_dir_all(&a).unwrap();
        fs::write(a.join("domus.toml"), "").unwrap();
        run(tmp.path(), &a, vec![]).0.unwrap();

        let b = tmp.path().join("b");
        let (res, asked, out) = run(tmp.path(), &b, vec![true, true, false]);
        assert!(res.unwrap_err().to_string().starts_with("aborted"));
        assert!(
            asked[2].starts_with("This machine's config is [TMP]/a."),
            "{asked:?}"
        );
        assert_eq!(out, "");
        assert!(!b.exists());
        assert_eq!(registered(&target(tmp.path())).unwrap(), Some(a));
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
            out.starts_with("Updating [TMP]/domus\n  ~ AGENTS.md (domus section updated)\n"),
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
