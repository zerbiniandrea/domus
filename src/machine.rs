//! Name the machine domus runs on, for the `machines` key of modules. See
//! docs/src/modules.md.

use std::fs;
use std::path::Path;

use crate::backend::{Cmd, CommandRunner};
use crate::model::Target;

/// Where Linux keeps the hostname, relative to the target root.
const HOSTNAME_FILE: &str = "etc/hostname";

/// Whether `name` can be a machine name: a short hostname, made of ASCII letters, digits
/// and `-`, not starting with `-`.
pub fn is_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The name of the target machine, lowercase: the short hostname from
/// `<root>/etc/hostname`, then, on the live system only, from the kernel
/// (`/proc/sys/kernel/hostname`) or, on macOS, `scutil --get LocalHostName`. `None` when
/// none of them gives one.
pub fn detect(target: &Target, runner: &dyn CommandRunner) -> Option<String> {
    let from_file = |path: &Path| fs::read_to_string(path).ok().and_then(|t| short_name(&t));
    if let Some(name) = from_file(&target.root.join(HOSTNAME_FILE)) {
        return Some(name);
    }
    if !target.is_live_system() {
        return None;
    }
    if let Some(name) = from_file(Path::new("/proc/sys/kernel/hostname")) {
        return Some(name);
    }
    if std::env::consts::OS != "macos" {
        return None;
    }
    let cmd = Cmd::new("scutil").args(["--get", "LocalHostName"]);
    let out = runner.output(&cmd).ok().filter(|o| o.status.success())?;
    short_name(&out.stdout)
}

/// The machine name in a hostname file: the first line that is neither blank nor a
/// comment, up to the first `.`, lowercase.
fn short_name(text: &str) -> Option<String> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))?;
    let short = line.split('.').next().unwrap_or(line);
    is_name(short).then(|| short.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::FakeRunner;

    #[test]
    fn short_names() {
        assert_eq!(short_name("Laptop\n").as_deref(), Some("laptop"));
        assert_eq!(
            short_name("# set by the installer\n\ndesk.home.lan\n").as_deref(),
            Some("desk")
        );
        assert_eq!(short_name(""), None);
        assert_eq!(short_name("has space\n"), None);
    }

    #[test]
    fn reads_the_hostname_inside_root() {
        let tmp = tempfile::tempdir().unwrap();
        let target = Target {
            root: tmp.path().to_path_buf(),
            home: "/home/me".into(),
            sudo: "sudo".into(),
            ..Target::default()
        };
        let fake = FakeRunner::new();
        assert_eq!(detect(&target, &fake), None);
        fs::create_dir(tmp.path().join("etc")).unwrap();
        fs::write(tmp.path().join("etc/hostname"), "Desktop\n").unwrap();
        assert_eq!(detect(&target, &fake).as_deref(), Some("desktop"));
        assert_eq!(fake.invocations(), []);
    }
}
