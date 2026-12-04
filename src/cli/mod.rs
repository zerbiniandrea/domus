//! The command-line interface: argument parsing, wiring and exit codes.
//!
//! Exit codes: `0` success / nothing to do / all in sync; `2` (`plan`, `status`) there are
//! changes or out-of-sync files; `1` errors (printed as `error: <cause chain>`).

pub mod adopt;
pub mod fetch;
pub mod forget;
pub mod render;
pub mod why;

use std::ffi::OsString;
use std::io::{self, BufRead as _, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail};
use clap::{ArgAction, Parser, Subcommand};

use crate::apply::{self, ApplyContext};
use crate::backend::ProcessRunner;
use crate::files::{State, Sudo, find_leftovers};
use crate::model::{Config, ModuleName, Target};
use crate::plan::{self, PlanInput, enabled_modules, inspect_all};
use render::RenderOptions;

/// Declarative system and dotfiles manager for a single Arch Linux machine.
#[derive(Debug, Parser)]
#[command(name = "domus", version, propagate_version = true)]
pub struct Cli {
    /// Config directory [default: ~/dotfiles]
    #[arg(long, global = true, env = "DOMUS_CONFIG", value_name = "DIR")]
    pub config: Option<PathBuf>,

    /// Root of the target system; the home directory is $HOME inside it
    #[arg(long, global = true, value_name = "DIR", default_value = "/")]
    pub root: PathBuf,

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
    /// Explain a module, a package or a tracked path from the config
    Why {
        /// A module name, a package name, or a path (~/…, absolute, or relative)
        name: String,
    },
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
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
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
    let ws = Workspace::load(cli, &home)?;
    let color = io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let opts = |diff: bool| RenderOptions {
        color,
        diff: diff || cli.verbose > 0,
    };
    match &cli.command {
        Command::Plan { diff, force } => cmd_plan(&ws, opts(*diff), *force),
        Command::Apply { yes, force, diff } => cmd_apply(&ws, opts(*diff), *yes, *force),
        Command::Status { diff } => cmd_status(&ws, opts(*diff)),
        Command::Fetch { paths, force } => cmd_fetch(&ws, paths, *force),
        Command::Adopt { paths, dry_run } => cmd_adopt(&ws, paths, *dry_run),
        Command::Forget { paths, delete } => cmd_forget(&ws, paths, *delete),
        Command::Why { name } => cmd_why(&ws, name, opts(false)),
    }
}

/// Everything loaded before a command runs.
struct Workspace {
    config: Config,
    order: Vec<ModuleName>,
    target: Target,
}

impl Workspace {
    fn load(cli: &Cli, home: &Path) -> Result<Self> {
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
        let platform = crate::platform::detect(&root)?;
        let config_dir = cli.config.clone().unwrap_or_else(|| home.join("dotfiles"));
        let config = crate::config::load(&config_dir, platform)?;
        let order = crate::graph::resolve(&config)?;
        let target = Target {
            root,
            home: home.to_path_buf(),
        };
        Ok(Self {
            config,
            order,
            target,
        })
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
            privileged: &Sudo,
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
    if summary.has_work() && !yes && !confirm()? {
        bail!("aborted");
    }
    let applied = apply::execute(
        &plan,
        &ApplyContext {
            config: &ws.config,
            target: &ws.target,
            runner: &ProcessRunner,
            privileged: &Sudo,
            wayland_display: wayland_display(),
        },
        &mut state,
        &mut io::stdout().lock(),
    )?;
    if summary.has_work() {
        println!("{}", render::applied_line(&applied));
    }
    Ok(Outcome::Clean)
}

/// Asks `Proceed? [y/N]` on the terminal.
fn confirm() -> Result<bool> {
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        bail!("stdin is not a terminal; pass --yes to apply without confirmation");
    }
    print!("Proceed? [y/N] ");
    io::stdout().flush().context("cannot write output")?;
    let mut answer = String::new();
    stdin
        .lock()
        .read_line(&mut answer)
        .context("cannot read the answer")?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

fn cmd_status(ws: &Workspace, opts: RenderOptions) -> Result<Outcome> {
    let state = ws.state()?;
    let modules = enabled_modules(&ws.config, &ws.order)?;
    let plan::Inspected { files, warnings } = inspect_all(&modules, &ws.target, &state, &Sudo)?;
    let leftovers = find_leftovers(&modules, &ws.target, &state, &Sudo)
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

fn cmd_fetch(ws: &Workspace, paths: &[PathBuf], force: bool) -> Result<Outcome> {
    let cwd = std::env::current_dir().context("cannot get the current directory")?;
    let tracked = paths
        .iter()
        .map(|p| fetch::tracked_from_arg(&ws.target, p, &cwd))
        .collect::<Result<Vec<_>>>()?;
    let modules = enabled_modules(&ws.config, &ws.order)?;
    let mut state = ws.state()?;
    let fetched = fetch::fetch(
        &fetch::FetchInput {
            modules: &modules,
            target: &ws.target,
            privileged: &Sudo,
            paths: &tracked,
            force,
        },
        &mut state,
        &mut io::stdout().lock(),
    )?;
    if fetched == 0 {
        println!("Nothing to fetch.");
    }
    Ok(Outcome::Clean)
}

fn cmd_forget(ws: &Workspace, paths: &[PathBuf], delete: bool) -> Result<Outcome> {
    let cwd = std::env::current_dir().context("cannot get the current directory")?;
    let tracked = paths
        .iter()
        .map(|p| fetch::tracked_from_arg(&ws.target, p, &cwd))
        .collect::<Result<Vec<_>>>()?;
    let modules = enabled_modules(&ws.config, &ws.order)?;
    let mut state = ws.state()?;
    let forgotten = forget::forget(
        &forget::ForgetInput {
            modules: &modules,
            target: &ws.target,
            privileged: &Sudo,
            paths: &tracked,
            delete,
        },
        &mut state,
        &mut io::stdout().lock(),
    );
    // Saved on failure too: a failed delete keeps the records dropped before it.
    state.save(&ws.target).context("cannot save the state")?;
    forgotten?;
    Ok(Outcome::Clean)
}

fn cmd_adopt(ws: &Workspace, paths: &[PathBuf], dry_run: bool) -> Result<Outcome> {
    let cwd = std::env::current_dir().context("cannot get the current directory")?;
    let tracked = paths
        .iter()
        .map(|p| fetch::tracked_from_arg(&ws.target, p, &cwd))
        .collect::<Result<Vec<_>>>()?;
    let modules = enabled_modules(&ws.config, &ws.order)?;
    let mut state = ws.state()?;
    let adopted = adopt::adopt(
        &adopt::AdoptInput {
            modules: &modules,
            target: &ws.target,
            privileged: &Sudo,
            paths: &tracked,
            dry_run,
        },
        &mut state,
        &mut io::stdout().lock(),
    )?;
    if adopted == 0 {
        println!("Nothing to adopt.");
    }
    Ok(Outcome::Clean)
}

fn cmd_why(ws: &Workspace, name: &str, opts: RenderOptions) -> Result<Outcome> {
    let cwd = std::env::current_dir().context("cannot get the current directory")?;
    print!("{}", why::why(&ws.config, &ws.target, &cwd, name, opts)?);
    Ok(Outcome::Clean)
}
