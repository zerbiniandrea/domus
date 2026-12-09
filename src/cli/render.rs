//! Human-readable rendering of plans and statuses. Pure functions from data to `String`,
//! optionally colored with plain ANSI escapes.

use std::fmt::Write as _;
use std::io::Write;

use crate::apply::Applied;
use crate::backend::naming;
use crate::files::{ExpandWarning, FileContent, Inspection, Status, unified_diff};
use crate::model::{StepCommand, TrackedPath};
use crate::plan::{
    FileAction, FilePlan, PackagePlan, PackageStep, Plan, ReloadPlan, StepPlan, Summary, UnitAction,
};

/// How to render.
#[derive(Debug, Clone, Copy, Default)]
pub struct RenderOptions {
    /// Use ANSI colors.
    pub color: bool,
    /// Show unified diffs for files (otherwise only paths and a short description).
    pub diff: bool,
    /// List each step under its phase (otherwise one line names the modules whose steps
    /// run: they run on every apply, so listing them every time is noise).
    pub steps: bool,
}

#[derive(Clone, Copy)]
pub enum Paint {
    Bold,
    Green,
    Red,
    Yellow,
    Cyan,
    Dim,
}

impl Paint {
    fn code(self) -> &'static str {
        match self {
            Self::Bold => "1",
            Self::Green => "32",
            Self::Red => "31",
            Self::Yellow => "33",
            Self::Cyan => "36",
            Self::Dim => "2",
        }
    }
}

/// `text` in `paint` when `color` is on.
pub fn paint(color: bool, paint: Paint, text: &str) -> String {
    if color {
        format!("\x1b[{}m{text}\x1b[0m", paint.code())
    } else {
        text.to_owned()
    }
}

/// The output of the commands that change things (`init`, `fetch`, `merge`, `adopt`,
/// `forget`): `==>` before each action, dimmed notes, `+`/`~` items under a header, and
/// a `✓` for each outcome, colored like `plan`'s.
pub struct Report<'a> {
    out: &'a mut dyn Write,
    color: bool,
    /// Something is on the screen already, so [`Report::gap`] writes a blank line.
    started: bool,
}

impl<'a> Report<'a> {
    pub fn new(out: &'a mut dyn Write, color: bool) -> Self {
        Self {
            out,
            color,
            started: false,
        }
    }

    /// Text written elsewhere (a question) is on the screen.
    pub fn started(&mut self) {
        self.started = true;
    }

    pub fn paint(&self, p: Paint, text: &str) -> String {
        paint(self.color, p, text)
    }

    pub fn line(&mut self, text: &str) -> anyhow::Result<()> {
        use anyhow::Context as _;
        writeln!(self.out, "{text}").context("cannot write output")?;
        self.out.flush().context("cannot write output")?;
        self.started = true;
        Ok(())
    }

    /// A blank line, unless nothing is on the screen yet.
    pub fn gap(&mut self) -> anyhow::Result<()> {
        if self.started {
            self.line("")?;
        }
        Ok(())
    }

    pub fn section(&mut self, title: &str) -> anyhow::Result<()> {
        self.gap()?;
        let title = self.paint(Paint::Bold, title);
        self.line(&title)
    }

    /// `==> <text>`: an action starts; a tool may print its own output after it.
    pub fn step(&mut self, text: &str) -> anyhow::Result<()> {
        let arrow = self.paint(Paint::Cyan, "==>");
        self.line(&format!("{arrow} {text}"))
    }

    /// A dimmed note: something left alone, and why.
    pub fn info(&mut self, text: &str) -> anyhow::Result<()> {
        let text = self.paint(Paint::Dim, text);
        self.line(&text)
    }

    /// `  + <text>`: something made.
    pub fn item(&mut self, text: &str) -> anyhow::Result<()> {
        let marker = self.paint(Paint::Green, "+");
        self.line(&format!("  {marker} {text}"))
    }

    /// `  ~ <text>`: something changed.
    pub fn changed(&mut self, text: &str) -> anyhow::Result<()> {
        let marker = self.paint(Paint::Yellow, "~");
        self.line(&format!("  {marker} {text}"))
    }

    pub fn warning(&mut self, text: &str) -> anyhow::Result<()> {
        let label = self.paint(Paint::Yellow, "warning:");
        self.line(&format!("{label} {text}"))
    }

    /// A warning among items; continuation lines (a command's stderr) are indented under
    /// the label.
    pub fn item_warning(&mut self, text: &str) -> anyhow::Result<()> {
        let label = self.paint(Paint::Yellow, "warning:");
        let text = text.trim_end().replace('\n', "\n    ");
        self.line(&format!("  {label} {text}"))
    }

    /// `✓ <text>`: an outcome.
    pub fn done(&mut self, text: &str) -> anyhow::Result<()> {
        let mark = self.paint(Paint::Green, "✓");
        self.line(&format!("{mark} {text}"))
    }
}

pub(super) struct Out {
    pub(super) opts: RenderOptions,
    pub(super) buf: String,
}

impl Out {
    pub(super) fn new(opts: RenderOptions) -> Self {
        Self {
            opts,
            buf: String::new(),
        }
    }

    pub(super) fn paint(&self, p: Paint, text: &str) -> String {
        paint(self.opts.color, p, text)
    }

    pub(super) fn line(&mut self, text: &str) {
        self.buf.push_str(text);
        self.buf.push('\n');
    }

    pub(super) fn header(&mut self, title: &str) {
        let title = self.paint(Paint::Bold, title);
        self.line(&title);
    }

    /// `  <marker> <text>`, the marker colored.
    fn item(&mut self, marker: &str, paint: Paint, text: &str) {
        let marker = self.paint(paint, marker);
        self.line(&format!("  {marker} {text}"));
    }

    fn warning(&mut self, text: &str) {
        let label = self.paint(Paint::Yellow, "warning:");
        self.line(&format!("  {label} {text}"));
    }

    /// A unified diff, indented, with +/- lines colored.
    fn diff(&mut self, diff: &str) {
        for l in diff.lines() {
            let painted = match l.as_bytes().first() {
                _ if l.starts_with("+++") || l.starts_with("---") => self.paint(Paint::Bold, l),
                Some(b'+') => self.paint(Paint::Green, l),
                Some(b'-') => self.paint(Paint::Red, l),
                Some(b'@') => self.paint(Paint::Cyan, l),
                _ => l.to_owned(),
            };
            self.line(&format!("      {painted}"));
        }
    }
}

/// Renders `plan`: one section per phase that has something to show, then a summary
/// line. In-sync files and already-enabled units are not listed.
pub fn plan(plan: &Plan, opts: RenderOptions) -> String {
    let mut o = Out::new(opts);

    if opts.steps {
        steps(&mut o, "prepare", &plan.prepare);
    }

    if !plan.packages.is_empty() || plan.aur_bootstrap.is_some() {
        o.header("packages");
        for step in plan.package_steps() {
            match step {
                PackageStep::Install(p) => package_item(&mut o, p),
                PackageStep::AurBootstrap(b) => {
                    let what = format!("aur: build {} from the AUR", b.helper);
                    match &b.skip {
                        None => o.item("+", Paint::Green, &format!("{what} (not installed)")),
                        Some(reason) => {
                            o.item("-", Paint::Dim, &format!("{what} (skipped: {reason})"));
                        }
                    }
                }
            }
        }
    }

    let shown_files: Vec<&FilePlan> = plan
        .files
        .iter()
        .filter(|f| !matches!(f.action, FileAction::InSync { .. }))
        .collect();
    let leftovers = &plan.leftovers.present;
    if !shown_files.is_empty() || !leftovers.is_empty() || !plan.file_warnings.is_empty() {
        o.header("files");
        for f in shown_files {
            file_item(&mut o, f);
        }
        for path in leftovers {
            o.item("?", Paint::Yellow, &format!("{path}: {LEFTOVER}"));
        }
        for w in &plan.file_warnings {
            o.warning(&w.to_string());
        }
    }

    if opts.steps {
        steps(&mut o, "system", &plan.system);
    }

    let units: Vec<_> = plan
        .units
        .iter()
        .filter(|u| u.action != UnitAction::Enabled)
        .collect();
    if !units.is_empty() || !plan.reloads.is_empty() {
        o.header("units");
        for r in &plan.reloads {
            reload_items(&mut o, r);
        }
        for u in units {
            let scope = u.unit.scope;
            let text = format!("{} ({scope}, {})", u.unit.name, u.module);
            match &u.action {
                UnitAction::Enable => o.item("+", Paint::Green, &format!("enable {text}")),
                UnitAction::Skip { reason } => {
                    o.item("-", Paint::Dim, &format!("{text} (skipped: {reason})"));
                }
                UnitAction::Enabled => {}
            }
        }
    }

    if opts.steps {
        steps(&mut o, "session", &plan.session);
    }

    let summary = plan.summary();
    if !o.buf.is_empty() {
        o.line("");
    }
    for (what, names) in [
        ("disabled", &plan.disabled),
        ("other platforms", &plan.other_platforms),
    ] {
        if !names.is_empty() {
            let text = format!("{what}: {}", join_display(names.iter()));
            let text = o.paint(Paint::Dim, &text);
            o.line(&text);
        }
    }
    if !plan.other_machines.is_empty() {
        let this = plan.machine.as_ref().map_or_else(
            || "this machine has no name: set its hostname or pass --machine".to_owned(),
            |m| format!("this is {m}"),
        );
        let text = format!(
            "other machines: {} ({this})",
            join_display(plan.other_machines.iter())
        );
        let text = o.paint(Paint::Dim, &text);
        o.line(&text);
    }
    if !opts.steps {
        steps_lines(&mut o, plan);
    }
    let text = summary_line(&summary);
    o.line(&text);
    o.buf
}

fn package_item(o: &mut Out, p: &PackagePlan) {
    let names = p.names.join(" ");
    match (&p.skip, p.missing_program) {
        (None, None) => o.item("+", Paint::Green, &format!("{}: {names}", p.source)),
        (None, Some(program)) => o.item(
            "+",
            Paint::Green,
            &format!("{}: {names} ({program} not installed yet)", p.source),
        ),
        (Some(reason), _) => o.item(
            "-",
            Paint::Dim,
            &format!("{}: {names} (skipped: {reason})", p.source),
        ),
    }
}

/// `daemon-reload (user): a.timer, b.service changed` (nothing for a manager without a
/// reload step), then one line per restart.
fn reload_items(o: &mut Out, r: &ReloadPlan) {
    let scope = r.scope;
    let naming = naming(scope);
    let restart = naming.restart_name();
    let files = join_display(r.files.iter().map(|f| f.display()));
    let what = format!(
        "{} ({scope}): {files} changed",
        naming.reload_name().unwrap_or("reload")
    );
    if let Some(reason) = &r.skip {
        o.item("-", Paint::Dim, &format!("{what} (skipped: {reason})"));
        return;
    }
    if naming.reload_name().is_some() {
        o.item("~", Paint::Cyan, &what);
    }
    for unit in &r.restarts {
        let text = if naming.is_template(unit) {
            format!("{restart} active instances of {unit} ({scope})")
        } else {
            format!("{restart} {unit} ({scope}) if {}", naming.active_name())
        };
        o.item("~", Paint::Cyan, &text);
    }
    if !r.not_restarted.is_empty() {
        let types = join_display(naming.restarted_types().iter().map(|t| format!(".{t}")));
        let units = join_display(r.not_restarted.iter());
        o.item(
            "!",
            Paint::Yellow,
            &format!(
                "{units} ({scope}) not restarted (only {types} units are); restart by hand if needed"
            ),
        );
    }
}

fn join_display<T: std::fmt::Display>(items: impl Iterator<Item = T>) -> String {
    items.map(|i| i.to_string()).collect::<Vec<_>>().join(", ")
}

/// What a leftover is and what to do about it, after its path.
const LEFTOVER: &str = "leftover, no enabled module tracks it: delete it or `domus forget` it";

fn file_item(o: &mut Out, f: &FilePlan) {
    let path = &f.entry.tracked;
    let module = &f.entry.module;
    let i = &f.inspection;
    match &f.action {
        FileAction::InSync { .. } => {}
        FileAction::Write { content, forced } => {
            let (marker, mut what) = match &i.live {
                None => ("+", format!("new, mode {:o}", content.mode)),
                Some(live) => ("~", change_description(live, content)),
            };
            if *forced {
                what.push_str(", overwrites live changes (--force)");
            }
            o.item(marker, Paint::Green, &format!("{path} ({module}): {what}"));
            if o.opts.diff {
                let d = unified_diff(
                    i.live.as_ref().map(|c| c.data.as_slice()),
                    Some(&content.data),
                    &path.to_string(),
                );
                o.diff(&d);
            }
        }
        FileAction::LiveChanged => {
            let what = if i.repo.is_none() {
                "new live file, run `domus fetch` to add it to the repo"
            } else {
                "changed live, run `domus fetch` to keep it"
            };
            o.item("!", Paint::Yellow, &format!("{path} ({module}): {what}"));
            if o.opts.diff {
                diff_inspection(o, i, false, &path.to_string());
            }
        }
        FileAction::Conflict { reason } => {
            o.item(
                "x",
                Paint::Red,
                &format!("{path} ({module}): conflict: {reason}"),
            );
            if o.opts.diff {
                diff_inspection(o, i, true, &path.to_string());
            }
        }
    }
}

/// "content changed", "mode 644 → 755", or both.
fn change_description(old: &FileContent, new: &FileContent) -> String {
    let mode = (old.mode != new.mode).then(|| format!("mode {:o} -> {:o}", old.mode, new.mode));
    match (old.data != new.data, mode) {
        (true, Some(mode)) => format!("content changed, {mode}"),
        (true, None) => "content changed".to_owned(),
        (false, Some(mode)) => mode,
        (false, None) => "unchanged".to_owned(),
    }
}

/// Diff of a file from its inspection: the change `apply` would make to the live file
/// (live → repo) when `as_apply`, otherwise the change `fetch` would make to the repo
/// copy (repo → live).
fn diff_inspection(o: &mut Out, i: &Inspection, as_apply: bool, label: &str) {
    let repo = i.repo.as_ref().map(|c| c.data.as_slice());
    let live = i.live.as_ref().map(|c| c.data.as_slice());
    let d = if as_apply {
        unified_diff(live, repo, label)
    } else {
        unified_diff(repo, live, label)
    };
    o.diff(&d);
}

fn steps(o: &mut Out, phase: &str, steps: &[StepPlan]) {
    if steps.is_empty() {
        return;
    }
    o.header(phase);
    for s in steps {
        let what = match &s.step.command {
            StepCommand::Inline(cmd) => {
                let mut lines = cmd.trim().lines();
                let first = lines.next().unwrap_or_default();
                if lines.next().is_some() {
                    format!("{first} …")
                } else {
                    first.to_owned()
                }
            }
            StepCommand::Script(path) => format!("script {}", path.display()),
        };
        match &s.skip {
            None => o.item(">", Paint::Cyan, &format!("{}: {what}", s.module)),
            Some(reason) => o.item(
                "-",
                Paint::Dim,
                &format!("{}: {what} (skipped: {reason})", s.module),
            ),
        }
    }
}

/// The steps folded into lines before the summary: `steps: a, b (run on every apply)`,
/// then one `skipped steps: c, d (reason)` line for each reason. A module with steps in
/// several phases is named once per line.
fn steps_lines(o: &mut Out, plan: &Plan) {
    let all = || plan.prepare.iter().chain(&plan.system).chain(&plan.session);
    let mut groups: Vec<(Option<&str>, Vec<&str>)> = Vec::new();
    for s in all() {
        let reason = s.skip.as_deref();
        let i = groups
            .iter()
            .position(|(r, _)| *r == reason)
            .unwrap_or_else(|| {
                groups.push((reason, Vec::new()));
                groups.len() - 1
            });
        let names = &mut groups[i].1;
        if !names.contains(&s.module.0.as_str()) {
            names.push(&s.module.0);
        }
    }
    // The steps that run come first, whatever phase the skipped ones are in.
    groups.sort_by_key(|(r, _)| r.is_some());
    for (reason, names) in groups {
        let names = names.join(", ");
        let text = match reason {
            None => format!("steps: {names} (run on every apply)"),
            Some(r) => format!("skipped steps: {names} ({r})"),
        };
        let text = o.paint(Paint::Dim, &text);
        o.line(&text);
    }
}

pub(super) fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// One line: what `apply` would do, plus what needs attention.
pub fn summary_line(s: &Summary) -> String {
    let mut work = Vec::new();
    if s.packages > 0 {
        work.push(format!(
            "install {}",
            plural(s.packages, "package", "packages")
        ));
    }
    if s.aur_helper {
        work.push("build the AUR helper".to_owned());
    }
    if s.writes > 0 {
        work.push(format!("write {}", plural(s.writes, "file", "files")));
    }
    if s.units > 0 {
        work.push(format!("enable {}", plural(s.units, "unit", "units")));
    }
    let mut notes = Vec::new();
    if s.conflicts > 0 {
        notes.push(format!(
            "{} (apply refuses; --force keeps the repo side)",
            plural(s.conflicts, "conflict", "conflicts")
        ));
    }
    if s.live_changed > 0 {
        notes.push(format!(
            "{} changed live",
            plural(s.live_changed, "file", "files")
        ));
    }
    if s.leftovers > 0 {
        notes.push(plural(s.leftovers, "leftover file", "leftover files"));
    }
    if s.skipped > 0 {
        notes.push(format!("{} skipped", s.skipped));
    }
    // Steps are not part of the work: they run on every apply and their own line names
    // them. "Nothing to change" says that apply still runs them.
    let mut out = if work.is_empty() && s.steps > 0 {
        "Nothing to change".to_owned()
    } else if work.is_empty() {
        "Nothing to do".to_owned()
    } else {
        format!("Plan: {}", work.join(", "))
    };
    if !notes.is_empty() {
        let _ = write!(out, "; {}", notes.join(", "));
    }
    out.push('.');
    out
}

/// One line: what `apply` did.
pub fn applied_line(a: &Applied, color: bool) -> String {
    let helper = a.aur_helper.then(|| "AUR helper built".to_owned());
    let parts: Vec<String> = helper
        .into_iter()
        .chain(
            [
                (a.packages, "package installed", "packages installed"),
                (a.files, "file written", "files written"),
                (a.units, "unit enabled", "units enabled"),
                (a.restarts, "unit restarted", "units restarted"),
                (a.steps, "step run", "steps run"),
            ]
            .into_iter()
            .filter(|(n, ..)| *n > 0)
            .map(|(n, one, many)| plural(n, one, many)),
        )
        .collect();
    let mark = paint(color, Paint::Green, "✓");
    if parts.is_empty() {
        format!("{mark} Done")
    } else {
        format!("{mark} Done: {}", parts.join(", "))
    }
}

/// Renders the out-of-sync files and the leftovers for `domus status` (empty when all
/// are in sync and there are no leftovers or warnings).
pub fn status(
    files: &[(crate::files::FileEntry, Inspection)],
    leftovers: &[TrackedPath],
    warnings: &[ExpandWarning],
    opts: RenderOptions,
) -> String {
    let mut o = Out::new(opts);
    for (entry, i) in files {
        let (label, paint) = match i.status {
            Status::InSync => continue,
            Status::RepoChanged => ("repo-changed", Paint::Green),
            Status::LiveChanged => ("live-changed", Paint::Yellow),
            Status::Conflict { .. } => ("conflict", Paint::Red),
        };
        let label = o.paint(paint, &format!("{label:<12}"));
        let mut text = format!("{label}  {} ({})", entry.tracked, entry.module);
        if let Status::Conflict { reason } = i.status {
            let _ = write!(text, ": {reason}");
        }
        o.line(&text);
        if opts.diff {
            let as_apply = i.status == Status::RepoChanged;
            diff_inspection(&mut o, i, as_apply, &entry.tracked.to_string());
        }
    }
    for path in leftovers {
        let label = o.paint(Paint::Yellow, &format!("{:<12}", "leftover"));
        o.line(&format!("{label}  {path}: no enabled module tracks it"));
    }
    for w in warnings {
        let label = o.paint(Paint::Yellow, "warning:");
        o.line(&format!("{label} {w}"));
    }
    o.buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_wording() {
        assert_eq!(summary_line(&Summary::default()), "Nothing to do.");
        let s = Summary {
            packages: 2,
            aur_helper: true,
            writes: 1,
            units: 1,
            steps: 3,
            conflicts: 1,
            live_changed: 2,
            leftovers: 1,
            in_sync: 5,
            skipped: 1,
        };
        assert_eq!(
            summary_line(&s),
            "Plan: install 2 packages, build the AUR helper, write 1 file, enable 1 unit; \
             1 conflict (apply refuses; --force keeps the repo side), 2 files changed live, \
             1 leftover file, 1 skipped."
        );
    }

    #[test]
    fn packages_in_execution_order_with_aur_helper_build() {
        use crate::model::Source;
        use crate::plan::{AurBootstrap, PackagePlan};
        let package = |source, names: &[&str]| PackagePlan {
            source,
            names: names.iter().map(|n| (*n).to_owned()).collect(),
            skip: None,
            missing_program: None,
        };
        let mut p = Plan {
            packages: vec![
                package(Source::Pacman, &["git"]),
                package(Source::Aur, &["visual-studio-code-bin", "zen-browser-bin"]),
                package(Source::Flatpak, &["org.gimp.GIMP"]),
            ],
            aur_bootstrap: Some(AurBootstrap {
                helper: "paru".into(),
                skip: None,
            }),
            ..Plan::default()
        };
        insta::assert_snapshot!(plan(&p, RenderOptions::default()), @r"
        packages
          + pacman: git
          + aur: build paru from the AUR (not installed)
          + aur: visual-studio-code-bin zen-browser-bin
          + flatpak: org.gimp.GIMP

        Plan: install 4 packages, build the AUR helper.
        ");

        p.packages[2].missing_program = Some("flatpak");
        insta::assert_snapshot!(plan(&p, RenderOptions::default()), @r"
        packages
          + pacman: git
          + aur: build paru from the AUR (not installed)
          + aur: visual-studio-code-bin zen-browser-bin
          + flatpak: org.gimp.GIMP (flatpak not installed yet)

        Plan: install 4 packages, build the AUR helper.
        ");

        p.packages.remove(0);
        p.packages.truncate(1);
        p.packages[0].skip = Some("AUR installs need the live system (--root /mnt)".into());
        p.aur_bootstrap.as_mut().unwrap().skip = p.packages[0].skip.clone();
        insta::assert_snapshot!(plan(&p, RenderOptions::default()), @r"
        packages
          - aur: build paru from the AUR (skipped: AUR installs need the live system (--root /mnt))
          - aur: visual-studio-code-bin zen-browser-bin (skipped: AUR installs need the live system (--root /mnt))

        Nothing to do; 3 skipped.
        ");
    }

    #[test]
    fn steps_fold_into_lines_unless_listed() {
        use crate::model::{ModuleName, StepPhase};
        use crate::plan::StepPlan;
        let step = |module: &str, phase, cmd: &str, skip: Option<&str>| StepPlan {
            module: ModuleName(module.into()),
            phase,
            step: crate::model::Step {
                command: StepCommand::Inline(cmd.into()),
                on_change: false,
            },
            skip: skip.map(Into::into),
        };
        let p = Plan {
            prepare: vec![step("pacman", StepPhase::Prepare, "sed -i x", None)],
            system: vec![
                step("docker", StepPhase::System, "true", None),
                step("pacman", StepPhase::System, "true", None),
            ],
            session: vec![
                step(
                    "noctalia",
                    StepPhase::Session,
                    "a\nb",
                    Some("no Wayland session"),
                ),
                step(
                    "hyprland",
                    StepPhase::Session,
                    "gsettings set x",
                    Some("no Wayland session"),
                ),
            ],
            ..Plan::default()
        };
        // A module with steps in two phases is named once; skipped steps come after.
        insta::assert_snapshot!(plan(&p, RenderOptions::default()), @r"
        steps: pacman, docker (run on every apply)
        skipped steps: noctalia, hyprland (no Wayland session)
        Nothing to change; 2 skipped.
        ");
        let listed = RenderOptions {
            steps: true,
            ..RenderOptions::default()
        };
        insta::assert_snapshot!(plan(&p, listed), @r"
        prepare
          > pacman: sed -i x
        system
          > docker: true
          > pacman: true
        session
          - noctalia: a … (skipped: no Wayland session)
          - hyprland: gsettings set x (skipped: no Wayland session)

        Nothing to change; 2 skipped.
        ");
    }

    #[test]
    fn disabled_modules_line() {
        let mut p = Plan::default();
        insta::assert_snapshot!(plan(&p, RenderOptions::default()), @"Nothing to do.");

        p.disabled = vec![
            crate::model::ModuleName("alacritty".into()),
            crate::model::ModuleName("niri".into()),
        ];
        insta::assert_snapshot!(plan(&p, RenderOptions::default()), @r"
        disabled: alacritty, niri
        Nothing to do.
        ");
        let colored = RenderOptions {
            color: true,
            diff: false,
            steps: false,
        };
        assert!(
            plan(&p, colored).starts_with("\x1b[2mdisabled: alacritty, niri\x1b[0m\n"),
            "{:?}",
            plan(&p, colored)
        );
    }

    #[test]
    fn other_platforms_line() {
        let mut p = Plan {
            other_platforms: vec![
                crate::model::ModuleName("hyprland".into()),
                crate::model::ModuleName("sddm".into()),
            ],
            ..Plan::default()
        };
        insta::assert_snapshot!(plan(&p, RenderOptions::default()), @r"
        other platforms: hyprland, sddm
        Nothing to do.
        ");
        p.disabled = vec![crate::model::ModuleName("niri".into())];
        insta::assert_snapshot!(plan(&p, RenderOptions::default()), @r"
        disabled: niri
        other platforms: hyprland, sddm
        Nothing to do.
        ");
        let colored = RenderOptions {
            color: true,
            diff: false,
            steps: false,
        };
        assert!(
            plan(&p, colored).contains("\x1b[2mother platforms: hyprland, sddm\x1b[0m\n"),
            "{:?}",
            plan(&p, colored)
        );
    }

    #[test]
    fn other_machines_line() {
        let mut p = Plan {
            other_machines: vec![crate::model::ModuleName("nvidia".into())],
            machine: Some("laptop".into()),
            ..Plan::default()
        };
        insta::assert_snapshot!(plan(&p, RenderOptions::default()), @r"
        other machines: nvidia (this is laptop)
        Nothing to do.
        ");
        p.machine = None;
        insta::assert_snapshot!(plan(&p, RenderOptions::default()), @r"
        other machines: nvidia (this machine has no name: set its hostname or pass --machine)
        Nothing to do.
        ");
    }

    #[test]
    fn applied_wording() {
        let a = Applied {
            packages: 2,
            aur_helper: true,
            ..Applied::default()
        };
        assert_eq!(
            applied_line(&a, false),
            "✓ Done: AUR helper built, 2 packages installed"
        );
        assert_eq!(applied_line(&Applied::default(), false), "✓ Done");
    }

    #[test]
    fn mode_only_description() {
        let a = FileContent::new(b"x".to_vec(), 0o644);
        let b = FileContent::new(b"x".to_vec(), 0o755);
        assert_eq!(change_description(&a, &b), "mode 644 -> 755");
        let c = FileContent::new(b"y".to_vec(), 0o755);
        assert_eq!(
            change_description(&a, &c),
            "content changed, mode 644 -> 755"
        );
    }

    #[test]
    fn colors_only_when_asked() {
        let plain = Out::new(RenderOptions::default());
        assert_eq!(plain.paint(Paint::Red, "x"), "x");
        let colored = Out::new(RenderOptions {
            color: true,
            diff: false,
            steps: false,
        });
        assert_eq!(colored.paint(Paint::Red, "x"), "\x1b[31mx\x1b[0m");
    }
}
