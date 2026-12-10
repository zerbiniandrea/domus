//! The command-line interface: argument parsing, wiring and exit codes.
//!
//! Exit codes: `0` success / nothing to do / all in sync; `2` (`plan`, `status`) there are
//! changes or out-of-sync files; `1` errors (printed as `error: <cause chain>`).

pub mod adopt;
pub mod commit;
pub mod fetch;
pub mod forget;
pub mod git;
pub mod init;
pub mod merge;
pub mod render;
pub mod self_update;
pub mod why;

use std::ffi::OsString;
use std::io::{self, BufRead as _, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, anyhow, bail};
use clap::{ArgAction, Parser, Subcommand};

use crate::apply::{self, ApplyContext};
use crate::backend::ProcessRunner;
use crate::config::{ConfigError, PROFILE_FILE};
use crate::files::{State, Sudo, find_leftovers};
use crate::model::{Config, ModuleName, Target};
use crate::plan::{self, PlanInput, enabled_modules, inspect_all};
use render::{Paint, RenderOptions, Report};

/// Declarative system and dotfiles manager for a single Arch Linux machine.
#[derive(Debug, Parser)]
#[command(name = "domus", version, propagate_version = true)]
pub struct Cli {
    /// Root of the target system; the home directory is $HOME inside it
    #[arg(long, global = true, value_name = "DIR", default_value = "/")]
    pub root: PathBuf,

    /// This machine's name, for modules with `machines` (default: the short hostname)
    #[arg(long, global = true, value_name = "NAME")]
    pub machine: Option<String>,

    /// More output: diffs and info logs (-v), debug logs (-vv), trace logs (-vvv)
    #[arg(short, long, global = true, action = ArgAction::Count)]
    pub verbose: u8,

    #[command(subcommand)]
    pub command: Command,
}

/// The subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Show what `apply` would do (exit 0: nothing to do, 2: changes)
    Plan {
        /// Show unified diffs of files
        #[arg(short, long)]
        diff: bool,
        /// Plan conflicting files as repo-over-live writes
        #[arg(long)]
        force: bool,
    },
    /// Show the plan, confirm, and execute it
    Apply {
        /// Do not ask for confirmation
        #[arg(short, long)]
        yes: bool,
        /// Overwrite conflicting live files with the repo copy
        #[arg(long)]
        force: bool,
        /// Show unified diffs of files
        #[arg(short, long)]
        diff: bool,
    },
    /// Pull the config with git (fast-forward only), then show the plan, confirm, and
    /// execute it
    Pull {
        /// Do not ask for confirmation
        #[arg(short, long)]
        yes: bool,
        /// Overwrite conflicting live files with the repo copy
        #[arg(long)]
        force: bool,
        /// Show unified diffs of files
        #[arg(short, long)]
        diff: bool,
    },
    /// Push the config with git; other arguments go to `git push`
    Push {
        /// Arguments for `git push`, e.g. --force-with-lease
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// List tracked files that are not in sync, and leftover files (exit 0: none, 2:
    /// otherwise)
    Status {
        /// Show unified diffs of files
        #[arg(short, long)]
        diff: bool,
    },
    /// Copy live-changed files back into the repo
    Fetch {
        /// Only these files or directories (~/…, absolute, or relative to the current
        /// directory; absolute paths are inside --root)
        paths: Vec<PathBuf>,
        /// For conflicting files, copy live over repo instead of refusing
        #[arg(long)]
        force: bool,
    },
    /// Resolve files that differ on both sides in a merge tool, into the repo copy
    Merge {
        /// Only these files or directories (~/…, absolute, or relative to the current
        /// directory; absolute paths are inside --root); without paths, every conflict
        paths: Vec<PathBuf>,
    },
    /// Replace live symlinks (e.g. from GNU stow) under tracked paths with real files
    Adopt {
        /// Only these files or directories (~/…, absolute, or relative to the current
        /// directory; absolute paths are inside --root)
        paths: Vec<PathBuf>,
        /// Show what would be done without writing anything
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Stop reporting leftover files (no longer tracked by any module); the files stay
    /// unless --delete
    Forget {
        /// Leftover files or directories (~/…, absolute, or relative to the current
        /// directory; absolute paths are inside --root)
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Also delete the files, if unchanged since domus last synced them
        #[arg(long)]
        delete: bool,
    },
    /// Make a folder this machine's config: create it if it has no domus.toml, then
    /// register it
    Init {
        /// The config folder, or a git URL to clone the config from [default: the current
        /// directory]
        dir: Option<PathBuf>,
        /// Do not ask: create the config, its AGENTS.md and git repository, switch from
        /// another registered one
        #[arg(short, long)]
        yes: bool,
        /// Add an AGENTS.md (instructions for coding agents) without asking, also to an
        /// existing config
        #[arg(long, conflicts_with = "no_agents")]
        agents: bool,
        /// Do not offer an AGENTS.md
        #[arg(long)]
        no_agents: bool,
        /// Do not offer `git init` for a new config
        #[arg(long)]
        no_git: bool,
    },
    /// Print the reference for this version of domus
    Guide,
    /// Explain a module, a package or a tracked path from the config
    Why {
        /// A module name, a package name, or a path (~/…, absolute, or relative)
        name: String,
    },
    /// Manage domus itself
    #[command(name = "self")]
    SelfCmd {
        #[command(subcommand)]
        command: SelfCommand,
    },
}

/// The `self` subcommands.
#[derive(Debug, Subcommand)]
pub enum SelfCommand {
    /// Update domus to the latest release, if its installer installed it
    Update,
}

/// What a successful command reports through its exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Exit 0.
    Clean,
    /// Exit 2: `plan` has changes / `status` found out-of-sync files.
    Changes,
}

impl From<Outcome> for ExitCode {
    fn from(o: Outcome) -> Self {
        match o {
            Outcome::Clean => Self::SUCCESS,
            Outcome::Changes => Self::from(2),
        }
    }
}

/// Parses the arguments, runs the command and maps the result to an exit code.
pub fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            // Help and version go to stdout with exit 0; usage errors exit 1 (2 means
            // "changes" for domus).
            e.print().ok();
            return if e.use_stderr() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            };
        }
    };
    init_logging(cli.verbose);
    match run(&cli) {
        Ok(outcome) => outcome.into(),
        Err(e) => {
            eprintln!(
                "{}",
                labeled(stderr_color(), Paint::Red, "error", &format!("{e:#}"))
            );
            ExitCode::FAILURE
        }
    }
}

/// Colors on stderr follow the same rule as on stdout: a terminal, and no `NO_COLOR`.
fn stderr_color() -> bool {
    io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

/// `<label>: <text>`, the label colored.
fn labeled(color: bool, paint: Paint, label: &str, text: &str) -> String {
    format!(
        "{} {text}",
        render::paint(color, paint, &format!("{label}:"))
    )
}

/// Logs go to stderr. `DOMUS_LOG` (an `EnvFilter` directive) overrides `-v`.
fn init_logging(verbose: u8) {
    let level = match verbose {
        0 => "warn",
        1 => "info",
        2 => "debug",
        _ => "trace",
    };
    let filter = tracing_subscriber::EnvFilter::try_from_env("DOMUS_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(level));
    // Fails only if a subscriber is already set; keep that one.
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .with_target(false)
        .without_time()
        .try_init()
        .ok();
}

/// Runs the parsed command.
pub fn run(cli: &Cli) -> Result<Outcome> {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .context("HOME is not set")?;
    let target = target(cli, &home)?;
    let cwd = std::env::current_dir().context("cannot get the current directory")?;
    let color = io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    match &cli.command {
        Command::Init {
            dir,
            yes,
            agents,
            no_agents,
            no_git,
        } => {
            return cmd_init(
                &init::InitInput {
                    target: &target,
                    cwd: &cwd,
                    dir: dir.as_deref(),
                    agents: match (agents, no_agents) {
                        (true, _) => init::Agents::Add,
                        (_, true) => init::Agents::Skip,
                        _ => init::Agents::Ask,
                    },
                    git: !no_git,
                    color,
                    os: std::env::consts::OS,
                    runner: &ProcessRunner,
                },
                *yes,
            );
        }
        Command::Guide => {
            print!("{}", init::GUIDE);
            return Ok(Outcome::Clean);
        }
        Command::SelfCmd {
            command: SelfCommand::Update,
        } => return cmd_self_update(&home),
        // git runs before the config is loaded: a pull may fix a config that does not load.
        Command::Pull { .. } => git::pull(&ProcessRunner, &locate(&target, &cwd)?.0)?,
        Command::Push { args } => {
            git::push(&ProcessRunner, &locate(&target, &cwd)?.0, args)?;
            return Ok(Outcome::Clean);
        }
        _ => {}
    }
    let ws = Workspace::load(target, &cwd, cli.machine.as_deref())?;
    if let Some(note) = ws.note.as_ref().filter(|_| cli.command.writes()) {
        eprintln!("{}", labeled(stderr_color(), Paint::Yellow, "note", note));
    }
    let opts = |diff: bool| RenderOptions {
        color,
        diff: diff || cli.verbose > 0,
        steps: cli.verbose > 0,
    };
    match &cli.command {
        Command::Plan { diff, force } => cmd_plan(&ws, opts(*diff), *force),
        Command::Apply { yes, force, diff } | Command::Pull { yes, force, diff } => {
            cmd_apply(&ws, opts(*diff), *yes, *force)
        }
        Command::Status { diff } => cmd_status(&ws, opts(*diff)),
        Command::Fetch { paths, force } => cmd_fetch(&ws, paths, *force, color),
        Command::Merge { paths } => cmd_merge(&ws, paths, color),
        Command::Adopt { paths, dry_run } => cmd_adopt(&ws, paths, *dry_run, color),
        Command::Forget { paths, delete } => cmd_forget(&ws, paths, *delete, color),
        Command::Why { name } => cmd_why(&ws, name, opts(false)),
        Command::Init { .. } | Command::Guide | Command::Push { .. } | Command::SelfCmd { .. } => {
            unreachable!("handled above")
        }
    }
}

impl Command {
    /// Whether the command writes files or the state, so a config other than the
    /// registered one deserves a note.
    fn writes(&self) -> bool {
        matches!(
            self,
            Self::Apply { .. }
                | Self::Pull { .. }
                | Self::Fetch { .. }
                | Self::Merge { .. }
                | Self::Adopt { .. }
                | Self::Forget { .. }
        )
    }
}

/// Updates the running binary, which is outside `--root` and the config.
fn cmd_self_update(home: &Path) -> Result<Outcome> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let receipt = self_update::receipt_path(home, xdg.as_deref());
    let exe = std::env::current_exe().context("cannot find the running domus binary")?;
    let download = tempfile::tempdir().context("cannot create a temporary folder")?;
    let line = self_update::update(
        &ProcessRunner,
        &self_update::Install {
            receipt: &receipt,
            exe: &exe,
            version: env!("CARGO_PKG_VERSION"),
            download_dir: download.path(),
        },
    )?;
    println!("{line}");
    Ok(Outcome::Clean)
}

/// The target from `--root` and `$HOME`.
fn target(cli: &Cli, home: &Path) -> Result<Target> {
    if !home.is_absolute() {
        bail!("HOME must be an absolute path, got {}", home.display());
    }
    let root = cli
        .root
        .canonicalize()
        .with_context(|| format!("cannot access root {}", cli.root.display()))?;
    if !root.is_dir() {
        bail!("root {} is not a directory", root.display());
    }
    Ok(Target {
        root,
        home: home.to_path_buf(),
        sudo: Target::DEFAULT_SUDO.to_owned(),
        tokens: crate::model::Tokens::default(),
    })
}

/// Where the config is: the nearest folder from `cwd` up that has a `domus.toml`, else the
/// one registered by `domus init`. Also returns a note when the config found is another
/// than the registered one.
fn locate(target: &Target, cwd: &Path) -> Result<(PathBuf, Option<String>)> {
    let registered = init::registered(target)?;
    let Some(found) = cwd.ancestors().find(|d| d.join(PROFILE_FILE).is_file()) else {
        let Some(dir) = registered else {
            bail!(
                "no domus config here and none set up for this machine: run `domus init` in \
                 your config folder (or in an empty one to start a config)"
            );
        };
        return Ok((dir, None));
    };
    let found = found
        .canonicalize()
        .with_context(|| format!("cannot access config directory {}", found.display()))?;
    // The state is per machine: syncing it against another config than the usual one
    // is worth saying.
    let note = registered
        .filter(|reg| reg.canonicalize().ok().as_ref() != Some(&found))
        .map(|reg| {
            format!(
                "using the config in {}, not this machine's registered config {}",
                found.display(),
                reg.display()
            )
        });
    Ok((found, note))
}

fn cmd_init(input: &init::InitInput<'_>, yes: bool) -> Result<Outcome> {
    let mut ask = TerminalAsk {
        yes,
        color: input.color,
        prompted: false,
    };
    init::init(input, &mut ask, &mut io::stdout().lock())?;
    Ok(Outcome::Clean)
}

/// Asks on the terminal; with `--yes`, or without a terminal, takes the default unless
/// that declines (then stdin must be a terminal or `--yes` given).
struct TerminalAsk {
    yes: bool,
    color: bool,
    prompted: bool,
}

impl TerminalAsk {
    fn read(&mut self, text: &str, hint: &str) -> Result<String> {
        self.prompted = true;
        read_answer(&prompt(self.color, text, hint))
    }
}

impl init::Ask for TerminalAsk {
    fn ask(&mut self, question: &str, default: bool) -> Result<bool> {
        if self.yes {
            return Ok(true);
        }
        if !io::stdin().is_terminal() {
            if default {
                return Ok(true);
            }
            bail!("{question}\nstdin is not a terminal; pass --yes to answer yes");
        }
        let hint = if default { "[Y/n]" } else { "[y/N]" };
        let answer = self.read(question, hint)?;
        Ok(match answer.trim().to_ascii_lowercase().as_str() {
            "" => default,
            a => matches!(a, "y" | "yes"),
        })
    }

    fn line(&mut self, prompt: &str) -> Result<String> {
        // Like a question's default: `--yes` and no terminal take the empty answer.
        if self.yes || !io::stdin().is_terminal() {
            return Ok(String::new());
        }
        self.read(prompt, "")
    }

    fn prompted(&self) -> bool {
        self.prompted
    }
}

/// `? <text> <hint> `: a question, styled the same in every command.
fn prompt(color: bool, text: &str, hint: &str) -> String {
    let marker = render::paint(color, Paint::Cyan, "?");
    let text = render::paint(color, Paint::Bold, text);
    let hint = if hint.is_empty() {
        String::new()
    } else {
        format!(" {}", render::paint(color, Paint::Dim, hint))
    };
    format!("{marker} {text}{hint} ")
}

fn read_answer(prompt: &str) -> Result<String> {
    print!("{prompt}");
    io::stdout().flush().context("cannot write output")?;
    let mut answer = String::new();
    io::stdin()
        .lock()
        .read_line(&mut answer)
        .context("cannot read the answer")?;
    Ok(answer)
}

/// Everything loaded before a command runs.
struct Workspace {
    config: Config,
    order: Vec<ModuleName>,
    target: Target,
    /// Said before a writing command when the config is not the registered one.
    note: Option<String>,
}

impl Workspace {
    fn load(mut target: Target, cwd: &Path, machine: Option<&str>) -> Result<Self> {
        let platform = crate::platform::detect(&target.root)?;
        let (config_dir, note) = locate(&target, cwd)?;
        let registration = init::registration_path(&target)?;
        let mut config = crate::config::load(&config_dir, platform).map_err(|err| match err {
            ConfigError::NoConfig { .. } => anyhow!(
                "{err}: it is this machine's registered config ({}): clone your config back \
                 there, or run `domus init` in the folder it moved to",
                registration.display()
            ),
            err => err.into(),
        })?;
        config.machine = match machine {
            Some(name) if crate::machine::is_name(name) => Some(name.to_ascii_lowercase()),
            Some(name) => bail!(
                "--machine {name:?} is not a machine name: use the short hostname (letters, \
                 digits and `-`, without the domain)"
            ),
            None => crate::machine::detect(&target, &ProcessRunner),
        };
        let order = crate::graph::resolve(&config)?;
        if let Some(sudo) = &config.profile.sudo {
            target.sudo.clone_from(sudo);
        }
        target.tokens = crate::tokens::resolve(&config, &target, &ProcessRunner)
            .context("cannot find the values of the tokens")?;
        Ok(Self {
            config,
            order,
            target,
            note,
        })
    }

    /// With `commit = true`, commits the repo copies that `command` wrote.
    fn commit(&self, command: &str, written: &[commit::Written], r: &mut Report) -> Result<()> {
        if !self.config.profile.commit {
            return Ok(());
        }
        commit::commit(&ProcessRunner, &self.config.dir, command, written, r)
    }

    /// Root access through the command that domus.toml chose.
    fn sudo(&self) -> Sudo {
        Sudo::new(&self.target.sudo)
    }

    fn state(&self) -> Result<State> {
        State::load(&self.target).context("cannot load the state")
    }

    fn plan(&self, state: &State, force: bool) -> Result<plan::Plan> {
        plan::build(&PlanInput {
            config: &self.config,
            order: &self.order,
            target: &self.target,
            state,
            runner: &ProcessRunner,
            privileged: &self.sudo(),
            wayland_display: wayland_display(),
            force,
        })
    }
}

fn wayland_display() -> Option<OsString> {
    std::env::var_os("WAYLAND_DISPLAY")
}

fn cmd_plan(ws: &Workspace, opts: RenderOptions, force: bool) -> Result<Outcome> {
    let state = ws.state()?;
    let plan = ws.plan(&state, force)?;
    print!("{}", render::plan(&plan, opts));
    Ok(if plan.summary().has_changes() {
        Outcome::Changes
    } else {
        Outcome::Clean
    })
}

fn cmd_apply(ws: &Workspace, opts: RenderOptions, yes: bool, force: bool) -> Result<Outcome> {
    let mut state = ws.state()?;
    let plan = ws.plan(&state, force)?;
    print!("{}", render::plan(&plan, opts));
    let summary = plan.summary();
    if summary.conflicts > 0 {
        bail!(
            "{} conflicting file(s): resolve them, or use `domus apply --force` to keep the \
             repo side or `domus fetch --force` to keep the live side",
            summary.conflicts
        );
    }
    let work = summary.has_work();
    if work && !yes && !confirm(opts.color)? {
        bail!("aborted");
    }
    if work {
        // The progress lines start apart from the plan or the answer above them.
        println!();
    }
    let applied = apply::execute(
        &plan,
        &ApplyContext {
            config: &ws.config,
            target: &ws.target,
            runner: &ProcessRunner,
            privileged: &ws.sudo(),
            wayland_display: wayland_display(),
            color: opts.color,
        },
        &mut state,
        &mut io::stdout().lock(),
    )?;
    if work {
        println!("\n{}", render::applied_line(&applied, opts.color));
    }
    Ok(Outcome::Clean)
}

/// Asks `Proceed? [y/N]` on the terminal.
fn confirm(color: bool) -> Result<bool> {
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        bail!("stdin is not a terminal; pass --yes to apply without confirmation");
    }
    let answer = read_answer(&prompt(color, "Proceed?", "[y/N]"))?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

fn cmd_status(ws: &Workspace, opts: RenderOptions) -> Result<Outcome> {
    let state = ws.state()?;
    let modules = enabled_modules(&ws.config, &ws.order)?;
    let plan::Inspected { files, warnings } =
        inspect_all(&modules, &ws.target, &state, &ws.sudo())?;
    let leftovers = find_leftovers(&modules, &ws.target, &state, &ws.sudo())
        .context("cannot look for leftover files")?
        .present;
    print!("{}", render::status(&files, &leftovers, &warnings, opts));
    let all_in_sync = files
        .iter()
        .all(|(_, i)| i.status == crate::files::Status::InSync);
    Ok(if all_in_sync && leftovers.is_empty() {
        Outcome::Clean
    } else {
        Outcome::Changes
    })
}

fn cmd_fetch(ws: &Workspace, paths: &[PathBuf], force: bool, color: bool) -> Result<Outcome> {
    let mut stdout = io::stdout().lock();
    let r = &mut Report::new(&mut stdout, color);
    let cwd = std::env::current_dir().context("cannot get the current directory")?;
    let tracked = paths
        .iter()
        .map(|p| fetch::tracked_from_arg(&ws.config, &ws.target, p, &cwd))
        .collect::<Result<Vec<_>>>()?;
    let modules = enabled_modules(&ws.config, &ws.order)?;
    let mut state = ws.state()?;
    let fetched = fetch::fetch(
        &fetch::FetchInput {
            modules: &modules,
            target: &ws.target,
            privileged: &ws.sudo(),
            paths: &tracked,
            force,
        },
        &mut state,
        r,
    )?;
    if fetched.is_empty() {
        r.line("Nothing to fetch.")?;
    } else {
        r.gap()?;
        r.done(&format!(
            "Done: {}",
            render::plural(fetched.len(), "file fetched", "files fetched")
        ))?;
    }
    ws.commit("fetch", &fetched, r)?;
    Ok(Outcome::Clean)
}

fn cmd_merge(ws: &Workspace, paths: &[PathBuf], color: bool) -> Result<Outcome> {
    let mut stdout = io::stdout().lock();
    let r = &mut Report::new(&mut stdout, color);
    let cwd = std::env::current_dir().context("cannot get the current directory")?;
    let tracked = paths
        .iter()
        .map(|p| fetch::tracked_from_arg(&ws.config, &ws.target, p, &cwd))
        .collect::<Result<Vec<_>>>()?;
    let modules = enabled_modules(&ws.config, &ws.order)?;
    let mut state = ws.state()?;
    let diffprog = std::env::var("DIFFPROG").ok();
    let tool = merge::tool_line(ws.config.profile.merge.as_deref(), diffprog.as_deref());
    let merged = merge::merge(
        &merge::MergeInput {
            modules: &modules,
            target: &ws.target,
            privileged: &ws.sudo(),
            paths: &tracked,
            tool: &tool,
            runner: &ProcessRunner,
        },
        &mut state,
        r,
    )?;
    if merged.offered == 0 {
        r.line("Nothing to merge.")?;
    }
    ws.commit("merge", &merged.written, r)?;
    Ok(Outcome::Clean)
}

fn cmd_forget(ws: &Workspace, paths: &[PathBuf], delete: bool, color: bool) -> Result<Outcome> {
    let mut stdout = io::stdout().lock();
    let r = &mut Report::new(&mut stdout, color);
    let cwd = std::env::current_dir().context("cannot get the current directory")?;
    let tracked = paths
        .iter()
        .map(|p| fetch::tracked_from_arg(&ws.config, &ws.target, p, &cwd))
        .collect::<Result<Vec<_>>>()?;
    let modules = enabled_modules(&ws.config, &ws.order)?;
    let mut state = ws.state()?;
    let forgotten = forget::forget(
        &forget::ForgetInput {
            modules: &modules,
            target: &ws.target,
            privileged: &ws.sudo(),
            paths: &tracked,
            delete,
        },
        &mut state,
        r,
    );
    // Saved on failure too: a failed delete keeps the records dropped before it.
    state.save(&ws.target).context("cannot save the state")?;
    let (forgot, deleted) = forgotten?;
    let mut done = render::plural(forgot, "leftover forgotten", "leftovers forgotten");
    if deleted > 0 {
        done.push_str(", ");
        done.push_str(&render::plural(deleted, "file deleted", "files deleted"));
    }
    r.gap()?;
    r.done(&format!("Done: {done}"))?;
    Ok(Outcome::Clean)
}

fn cmd_adopt(ws: &Workspace, paths: &[PathBuf], dry_run: bool, color: bool) -> Result<Outcome> {
    let mut stdout = io::stdout().lock();
    let r = &mut Report::new(&mut stdout, color);
    let cwd = std::env::current_dir().context("cannot get the current directory")?;
    let tracked = paths
        .iter()
        .map(|p| fetch::tracked_from_arg(&ws.config, &ws.target, p, &cwd))
        .collect::<Result<Vec<_>>>()?;
    let modules = enabled_modules(&ws.config, &ws.order)?;
    let mut state = ws.state()?;
    let adopted = adopt::adopt(
        &adopt::AdoptInput {
            modules: &modules,
            target: &ws.target,
            privileged: &ws.sudo(),
            paths: &tracked,
            dry_run,
        },
        &mut state,
        r,
    )?;
    if adopted.symlinks == 0 {
        r.line("Nothing to adopt.")?;
    } else if !dry_run {
        r.gap()?;
        r.done(&format!(
            "Done: {}",
            render::plural(adopted.symlinks, "symlink adopted", "symlinks adopted")
        ))?;
    }
    ws.commit("adopt", &adopted.written, r)?;
    Ok(Outcome::Clean)
}

fn cmd_why(ws: &Workspace, name: &str, opts: RenderOptions) -> Result<Outcome> {
    let cwd = std::env::current_dir().context("cannot get the current directory")?;
    print!("{}", why::why(&ws.config, &ws.target, &cwd, name, opts)?);
    Ok(Outcome::Clean)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_colored_only_with_color() {
        assert_eq!(labeled(false, Paint::Red, "error", "boom"), "error: boom");
        assert_eq!(
            labeled(true, Paint::Red, "error", "boom"),
            "\x1b[31merror:\x1b[0m boom"
        );
    }
}
