//! launchd: job naming ([`Launchd`]) and `launchctl` ([`Launchctl`]).

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use super::{UnitBackend, UnitNaming};
use crate::backend::error::BackendError;
use crate::backend::runner::{Cmd, CommandRunner, checked_interactive, checked_output};
use crate::model::{Target, TrackedPath, UnitScope, UnitSpec};

/// launchd's [`UnitNaming`]: `/Library/LaunchDaemons` and `~/Library/LaunchAgents`, one
/// `<label>.plist` per job (the file name is taken as the job's `Label`), no templates or
/// drop-ins.
#[derive(Debug, Clone, Copy)]
pub(super) struct Launchd;

impl UnitNaming for Launchd {
    fn unit_dir(&self, scope: UnitScope) -> TrackedPath {
        match scope {
            UnitScope::Daemon => TrackedPath::Root("Library/LaunchDaemons".into()),
            UnitScope::Agent => TrackedPath::Home("Library/LaunchAgents".into()),
            UnitScope::System | UnitScope::User => {
                unreachable!("{scope} units belong to systemd")
            }
        }
    }

    fn unit_of(&self, rel: &Path) -> Option<String> {
        let mut parts = rel.components();
        let name = parts.next()?.as_os_str().to_str()?;
        if parts.next().is_some() {
            return None;
        }
        let label = name.strip_suffix(".plist")?;
        (!label.is_empty()).then(|| label.to_owned())
    }

    fn is_template(&self, _unit: &str) -> bool {
        false
    }

    fn template_of(&self, _unit: &str) -> Option<String> {
        None
    }

    /// Every job: a changed plist only takes effect once the job is loaded again.
    fn is_restarted(&self, _unit: &str) -> bool {
        true
    }

    /// Unused: every job is restarted, so no message lists the restarted types.
    fn restarted_types(&self) -> &'static [&'static str] {
        &[]
    }

    /// None: launchd reads a plist when the job is bootstrapped, there is nothing like
    /// `daemon-reload`.
    fn reload_name(&self) -> Option<&'static str> {
        None
    }

    fn restart_name(&self) -> &'static str {
        "bootout and bootstrap"
    }

    fn active_name(&self) -> &'static str {
        "loaded"
    }
}

/// [`UnitBackend`] via `launchctl`, on the live macOS system (macOS has no `--root`).
///
/// The domain is `system` for daemons (actions with `sudo`) and `gui/<uid>` for agents,
/// the uid from `id -u` (asked once, when an agent is first handled). A job is named
/// `<domain>/<label>`; its plist is `<label>.plist` in the scope's directory.
///
/// | | command |
/// |---|---|
/// | enabled | not `=> disabled` (or `=> true`) in `launchctl print-disabled <domain>`, and loaded |
/// | loaded ("active") | `launchctl print <domain>/<label>` exits 0 |
/// | enable | `[sudo] launchctl enable <domain>/<label>`, then, unless loaded, `[sudo] launchctl bootstrap <domain> <plist>` |
/// | reload | nothing (launchd has no daemon-reload) |
/// | restart | `[sudo] launchctl bootout <domain>/<label>`, then `[sudo] launchctl bootstrap <domain> <plist>` |
pub(super) struct Launchctl<'a> {
    runner: &'a dyn CommandRunner,
    target: &'a Target,
    uid: RefCell<Option<String>>,
}

impl<'a> Launchctl<'a> {
    pub(super) fn new(runner: &'a dyn CommandRunner, target: &'a Target) -> Self {
        Self {
            runner,
            target,
            uid: RefCell::new(None),
        }
    }

    /// The user's uid, from `id -u`.
    fn uid(&self) -> Result<String, BackendError> {
        if let Some(uid) = self.uid.borrow().as_ref() {
            return Ok(uid.clone());
        }
        let cmd = Cmd::new("id").arg("-u");
        let output = checked_output(self.runner, &cmd)?;
        let uid = output.stdout.trim();
        if uid.is_empty() || !uid.bytes().all(|b| b.is_ascii_digit()) {
            return Err(BackendError::UnexpectedOutput {
                command: cmd.to_string(),
                output: output.stdout,
            });
        }
        *self.uid.borrow_mut() = Some(uid.to_owned());
        Ok(uid.to_owned())
    }

    /// `system` or `gui/<uid>`.
    fn domain(&self, scope: UnitScope) -> Result<String, BackendError> {
        match scope {
            UnitScope::Agent => Ok(format!("gui/{}", self.uid()?)),
            // `unit_backend` never hands systemd scopes to launchctl.
            UnitScope::Daemon | UnitScope::System | UnitScope::User => Ok("system".to_owned()),
        }
    }

    /// `launchctl`, under `sudo` (or domus.toml's `sudo`) for daemon actions.
    fn launchctl(&self, scope: UnitScope, sudo: bool) -> Cmd {
        if sudo && scope == UnitScope::Daemon {
            Cmd::new(&self.target.sudo).arg("launchctl")
        } else {
            Cmd::new("launchctl")
        }
    }

    /// The live plist of `label`.
    fn plist(&self, scope: UnitScope, label: &str) -> PathBuf {
        let file = format!("{label}.plist");
        match Launchd.unit_dir(scope) {
            TrackedPath::Root(rel) => self.target.root.join(rel).join(file),
            TrackedPath::Home(rel) => {
                let home = self
                    .target
                    .home
                    .strip_prefix("/")
                    .unwrap_or(&self.target.home);
                self.target.root.join(home).join(rel).join(file)
            }
        }
    }

    /// Whether `launchctl print <domain>/<label>` finds the job.
    fn is_loaded(&self, scope: UnitScope, label: &str) -> Result<bool, BackendError> {
        let service = format!("{}/{label}", self.domain(scope)?);
        let cmd = self
            .launchctl(scope, false)
            .args(["print", service.as_str()]);
        Ok(self.runner.output(&cmd)?.status.success())
    }

    /// Whether `launchctl print-disabled <domain>` lists `label` as disabled.
    fn is_disabled(&self, scope: UnitScope, label: &str) -> Result<bool, BackendError> {
        let domain = self.domain(scope)?;
        let cmd = self
            .launchctl(scope, false)
            .args(["print-disabled", domain.as_str()]);
        let stdout = checked_output(self.runner, &cmd)?.stdout;
        Ok(parse_disabled(&stdout, label))
    }

    fn bootstrap(&self, scope: UnitScope, label: &str) -> Result<(), BackendError> {
        let cmd = self
            .launchctl(scope, true)
            .args(["bootstrap", self.domain(scope)?.as_str()])
            .arg(self.plist(scope, label));
        checked_interactive(self.runner, &cmd)
    }
}

/// Whether `label` is disabled in `launchctl print-disabled` output, whose lines read
/// `"<label>" => disabled` (or `=> true` on older macOS); a label not listed is not.
fn parse_disabled(stdout: &str, label: &str) -> bool {
    let quoted = format!("\"{label}\"");
    stdout.lines().any(|line| {
        line.trim()
            .strip_prefix(&quoted)
            .and_then(|rest| rest.trim().strip_prefix("=>"))
            .is_some_and(|state| matches!(state.trim(), "disabled" | "true"))
    })
}

impl UnitBackend for Launchctl<'_> {
    fn skip_reason(&self, _unit: &UnitSpec) -> Option<String> {
        None
    }

    fn reload_skip_reason(&self, _scope: UnitScope) -> Option<String> {
        None
    }

    fn is_enabled(&self, unit: &UnitSpec) -> Result<bool, BackendError> {
        Ok(!self.is_disabled(unit.scope, &unit.name)? && self.is_loaded(unit.scope, &unit.name)?)
    }

    fn enable(&self, unit: &UnitSpec) -> Result<(), BackendError> {
        let (scope, label) = (unit.scope, unit.name.as_str());
        if !self.plist(scope, label).is_file() {
            return Err(BackendError::UnitNotFound {
                unit: unit.name.clone(),
                scope,
            });
        }
        let service = format!("{}/{label}", self.domain(scope)?);
        let cmd = self
            .launchctl(scope, true)
            .args(["enable", service.as_str()]);
        checked_interactive(self.runner, &cmd)?;
        if self.is_loaded(scope, label)? {
            return Ok(());
        }
        self.bootstrap(scope, label)
    }

    /// Nothing: launchd reads a plist when the job is bootstrapped.
    fn reload(&self, _scope: UnitScope) -> Result<(), BackendError> {
        Ok(())
    }

    /// Whether the job is loaded, running or not: a loaded job keeps its old plist until
    /// it is booted out and bootstrapped again (like a waiting systemd timer).
    fn is_active(&self, scope: UnitScope, unit: &str) -> Result<bool, BackendError> {
        self.is_loaded(scope, unit)
    }

    /// launchd has no templates.
    fn active_instances(
        &self,
        _scope: UnitScope,
        _template: &str,
    ) -> Result<Vec<String>, BackendError> {
        Ok(Vec::new())
    }

    /// `launchctl bootout` then `launchctl bootstrap`, so the job runs from its new plist.
    fn restart(&self, scope: UnitScope, unit: &str) -> Result<(), BackendError> {
        let service = format!("{}/{unit}", self.domain(scope)?);
        let cmd = self
            .launchctl(scope, true)
            .args(["bootout", service.as_str()]);
        checked_interactive(self.runner, &cmd)?;
        self.bootstrap(scope, unit)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::backend::testutil::{FakeRunner, Reply};

    #[test]
    fn plist_labels() {
        assert_eq!(
            Launchd.unit_of(Path::new("com.me.backup.plist")).as_deref(),
            Some("com.me.backup")
        );
        assert_eq!(Launchd.unit_of(Path::new(".plist")), None);
        assert_eq!(Launchd.unit_of(Path::new("notes.txt")), None);
        assert_eq!(Launchd.unit_of(Path::new("a/b.plist")), None);
        assert_eq!(
            Launchd.unit_dir(UnitScope::Agent),
            TrackedPath::Home("Library/LaunchAgents".into())
        );
    }

    #[test]
    fn parses_print_disabled() {
        let out = "disabled services = {\n\
                   \t\"com.apple.ftpd\" => disabled\n\
                   \t\"com.me.on\" => enabled\n\
                   \t\"com.me.old\" => true\n\
                   \t\"com.me.old-on\" => false\n\
                   }\n";
        assert!(parse_disabled(out, "com.apple.ftpd"));
        assert!(parse_disabled(out, "com.me.old"));
        assert!(!parse_disabled(out, "com.me.on"));
        assert!(!parse_disabled(out, "com.me.old-on"));
        assert!(!parse_disabled(out, "com.me"));
        assert!(!parse_disabled(out, "com.me.missing"));
    }

    struct Mac {
        _tmp: tempfile::TempDir,
        target: Target,
    }

    /// A target in a temp dir with `com.me.agent.plist` and `com.me.daemon.plist`.
    fn mac() -> Mac {
        let tmp = tempfile::tempdir().unwrap();
        let target = Target {
            root: tmp.path().to_path_buf(),
            home: PathBuf::from("/Users/me"),
            sudo: "sudo".into(),
            ..Target::default()
        };
        for path in [
            "Users/me/Library/LaunchAgents/com.me.agent.plist",
            "Library/LaunchDaemons/com.me.daemon.plist",
        ] {
            let path = tmp.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "<plist/>").unwrap();
        }
        Mac { _tmp: tmp, target }
    }

    fn agent(name: &str) -> UnitSpec {
        UnitSpec {
            name: name.into(),
            scope: UnitScope::Agent,
        }
    }

    fn daemon(name: &str) -> UnitSpec {
        UnitSpec {
            name: name.into(),
            scope: UnitScope::Daemon,
        }
    }

    #[test]
    fn enabled_means_not_disabled_and_loaded() {
        let m = mac();
        let fake = FakeRunner::new()
            .with("id -u", Reply::ok("501\n"))
            .with(
                "launchctl print-disabled gui/501",
                Reply::ok("disabled services = {\n\t\"com.me.off\" => disabled\n}\n"),
            )
            .with(
                "launchctl print gui/501/com.me.unloaded",
                Reply::exit(113, "", "Could not find service\n"),
            );
        let l = Launchctl::new(&fake, &m.target);
        assert!(l.is_enabled(&agent("com.me.agent")).unwrap());
        assert!(!l.is_enabled(&agent("com.me.off")).unwrap());
        assert!(!l.is_enabled(&agent("com.me.unloaded")).unwrap());
        assert!(l.is_enabled(&daemon("com.me.daemon")).unwrap());
        assert_eq!(
            fake.command_lines(),
            [
                "id -u",
                "launchctl print-disabled gui/501",
                "launchctl print gui/501/com.me.agent",
                "launchctl print-disabled gui/501",
                "launchctl print-disabled gui/501",
                "launchctl print gui/501/com.me.unloaded",
                "launchctl print-disabled system",
                "launchctl print system/com.me.daemon",
            ]
        );
    }

    #[test]
    fn enable_enables_then_bootstraps_unless_loaded() {
        let m = mac();
        let fake = FakeRunner::new().with("id -u", Reply::ok("501\n")).with(
            "launchctl print gui/501/com.me.agent",
            Reply::exit(113, "", ""),
        );
        let l = Launchctl::new(&fake, &m.target);
        l.enable(&agent("com.me.agent")).unwrap();
        l.enable(&daemon("com.me.daemon")).unwrap();
        let root = m.target.root.display();
        assert_eq!(
            fake.command_lines(),
            [
                "id -u".to_owned(),
                "launchctl enable gui/501/com.me.agent".to_owned(),
                "launchctl print gui/501/com.me.agent".to_owned(),
                format!(
                    "launchctl bootstrap gui/501 {root}/Users/me/Library/LaunchAgents/com.me.agent.plist"
                ),
                "sudo launchctl enable system/com.me.daemon".to_owned(),
                "launchctl print system/com.me.daemon".to_owned(),
            ]
        );
        let interactive: Vec<bool> = fake.invocations().iter().map(|c| c.interactive).collect();
        assert_eq!(interactive, [false, true, false, true, true, false]);
    }

    #[test]
    fn enable_without_plist_is_not_found() {
        let m = mac();
        let fake = FakeRunner::new();
        let err = Launchctl::new(&fake, &m.target)
            .enable(&daemon("com.me.nope"))
            .unwrap_err();
        assert_eq!(err.to_string(), "daemon unit `com.me.nope` not found");
        assert_eq!(fake.command_lines(), Vec::<String>::new());
    }

    #[test]
    fn restart_boots_out_and_bootstraps() {
        let m = mac();
        let fake = FakeRunner::new().with("id -u", Reply::ok("501\n")).with(
            "launchctl print gui/501/com.me.gone",
            Reply::exit(113, "", ""),
        );
        let l = Launchctl::new(&fake, &m.target);
        assert_eq!(l.reload_skip_reason(UnitScope::Agent), None);
        l.reload(UnitScope::Agent).unwrap();
        assert!(l.is_active(UnitScope::Agent, "com.me.agent").unwrap());
        assert!(!l.is_active(UnitScope::Agent, "com.me.gone").unwrap());
        assert_eq!(
            l.active_instances(UnitScope::Agent, "x").unwrap(),
            Vec::<String>::new()
        );
        l.restart(UnitScope::Agent, "com.me.agent").unwrap();
        l.restart(UnitScope::Daemon, "com.me.daemon").unwrap();
        let root = m.target.root.display();
        assert_eq!(
            fake.command_lines(),
            [
                "id -u".to_owned(),
                "launchctl print gui/501/com.me.agent".to_owned(),
                "launchctl print gui/501/com.me.gone".to_owned(),
                "launchctl bootout gui/501/com.me.agent".to_owned(),
                format!(
                    "launchctl bootstrap gui/501 {root}/Users/me/Library/LaunchAgents/com.me.agent.plist"
                ),
                "sudo launchctl bootout system/com.me.daemon".to_owned(),
                format!(
                    "sudo launchctl bootstrap system {root}/Library/LaunchDaemons/com.me.daemon.plist"
                ),
            ]
        );
    }

    #[test]
    fn bad_uid_is_reported() {
        let m = mac();
        let fake = FakeRunner::new().with("id -u", Reply::ok("me\n"));
        let err = Launchctl::new(&fake, &m.target)
            .is_enabled(&agent("com.me.agent"))
            .unwrap_err();
        assert_eq!(err.to_string(), "unexpected output from `id -u`: \"me\\n\"");
    }
}
