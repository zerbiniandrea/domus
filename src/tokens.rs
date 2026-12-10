//! The values of `[tokens]`: the parts of tracked paths that differ between machines, such
//! as the random name of a browser profile folder.
//!
//! See docs/src/files.md.

use std::fs;
use std::io;
use std::path::{Component, Path};
use std::time::Duration;

use anyhow::{Result, bail};

use crate::backend::{CommandRunner, module_shell};
use crate::config::MODULE_FILE;
use crate::model::{Config, Module, Target, TokenSource, TokenValue, Tokens, TrackedPath};

/// How long a token command may run. Every command needs the values, so a command that
/// hangs would hang domus.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

/// The value of every token that the modules running on this platform and machine define,
/// or why it has none. Disabled modules count: their records in the state need the values
/// to tell whether their files are still there.
///
/// A `command` runs with [`module_shell`], like a step; what it prints is the value. A
/// `glob` takes the name of the one entry that matches. A command that fails, prints
/// nothing or runs too long, or a glob that matches nothing, leaves the token without a
/// value: the paths that use it are skipped. A glob that matches several entries is an
/// error, as domus cannot choose.
pub fn resolve(config: &Config, target: &Target, runner: &dyn CommandRunner) -> Result<Tokens> {
    let mut tokens = Tokens::default();
    let here = config
        .modules
        .values()
        .filter(|m| m.runs_on(config.platform) && m.runs_on_machine(config.machine.as_deref()));
    for module in here {
        for (name, source) in &module.tokens {
            let value = match source {
                TokenSource::Command(command) => {
                    match from_command(config, module, target, runner, command) {
                        Ok(value) => TokenValue::Found(value),
                        Err(reason) => TokenValue::Missing { reason },
                    }
                }
                TokenSource::Glob(glob) => match from_glob(target, glob) {
                    Glob::One(name) => TokenValue::Found(name),
                    Glob::None(reason) => TokenValue::Missing { reason },
                    Glob::Several(names) => bail!(
                        "{}: `tokens.{name}.glob`: {glob} matches {}: make it match only one",
                        module.dir.join(MODULE_FILE).display(),
                        names.join(", ")
                    ),
                },
            };
            tokens.insert(name.clone(), value);
        }
    }
    Ok(tokens)
}

/// The value printed by `command`, or why there is none.
fn from_command(
    config: &Config,
    module: &Module,
    target: &Target,
    runner: &dyn CommandRunner,
    command: &str,
) -> Result<String, String> {
    let cmd = module_shell(module, target, &config.dir, config.platform)
        .arg("-c")
        .arg(command)
        .timeout(COMMAND_TIMEOUT);
    let output = runner
        .output(&cmd)
        .map_err(|e| format!("cannot run `{command}`: {e}"))?;
    if !output.status.success() {
        let stderr = output.stderr.trim();
        return Err(if stderr.is_empty() {
            format!("`{command}` failed with {}", output.status)
        } else {
            format!("`{command}` failed with {}: {stderr}", output.status)
        });
    }
    // One trailing newline is how a command ends its line, not part of the value.
    let value = output.stdout.strip_suffix('\n').unwrap_or(&output.stdout);
    let value = value.strip_suffix('\r').unwrap_or(value);
    check_value(value).map_err(|why| format!("`{command}` {why}"))
}

/// A value replaces one part of a path: it must be a plain name.
fn check_value(value: &str) -> Result<String, String> {
    if value.is_empty() {
        return Err("printed nothing".to_owned());
    }
    // The output was decoded lossily: a name that is not UTF-8 would point elsewhere.
    if value.contains(char::REPLACEMENT_CHARACTER) {
        return Err(format!("printed {value:?}, which is not valid UTF-8"));
    }
    let mut parts = Path::new(value).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(part)), None) if part == value && !value.contains('\n') => {
            Ok(value.to_owned())
        }
        _ => Err(format!(
            "printed {value:?}, which is not a single file or folder name"
        )),
    }
}

/// What a glob matched.
enum Glob {
    One(String),
    /// Nothing, and why.
    None(String),
    Several(Vec<String>),
}

fn from_glob(target: &Target, glob: &TrackedPath) -> Glob {
    let base = match glob.base(target) {
        Ok(base) => base,
        Err(e) => return Glob::None(e.to_string()),
    };
    let pattern = glob
        .rel()
        .file_name()
        .map_or_default(|n| n.to_string_lossy().into_owned());
    let dir = base.join(glob.rel().parent().unwrap_or(Path::new("")));
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Glob::None(format!("{glob} matches nothing"));
        }
        Err(e) => return Glob::None(format!("cannot read {}: {e}", dir.display())),
    };
    // A name that is not UTF-8 cannot be written in a path of module.toml anyway.
    let mut found: Vec<String> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|name| glob_matches(&pattern, name))
        .collect();
    found.sort();
    match found.len() {
        0 => Glob::None(format!("{glob} matches nothing")),
        1 => Glob::One(found.remove(0)),
        _ => Glob::Several(found),
    }
}

/// Whether `name` matches `pattern`, where `*` stands for any text and `?` for any one
/// character. A leading `.` must be matched by a `.`, as in the shell.
fn glob_matches(pattern: &str, name: &str) -> bool {
    if name.starts_with('.') && !pattern.starts_with('.') {
        return false;
    }
    let pat: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = name.chars().collect();
    // The usual backtracking match: remember the last `*` and retry it one character on.
    let (mut at_pat, mut at_text) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while let Some(&ch) = text.get(at_text) {
        match pat.get(at_pat) {
            Some('*') => {
                star = Some((at_pat, at_text));
                at_pat += 1;
            }
            Some(&want) if want == '?' || want == ch => {
                at_pat += 1;
                at_text += 1;
            }
            _ => match star {
                Some((star_pat, star_text)) => {
                    at_pat = star_pat + 1;
                    at_text = star_text + 1;
                    star = Some((star_pat, star_text + 1));
                }
                None => return false,
            },
        }
    }
    pat.get(at_pat..)
        .is_some_and(|rest| rest.iter().all(|c| *c == '*'))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::*;
    use crate::backend::{FakeRunner, Reply};
    use crate::model::{ModuleName, Platform, Profile};

    fn module(tokens: &[(&str, TokenSource)]) -> Module {
        Module {
            name: ModuleName("firefox".into()),
            dir: PathBuf::from("/cfg/modules/firefox"),
            description: "test".into(),
            tokens: tokens
                .iter()
                .map(|(n, s)| ((*n).to_owned(), s.clone()))
                .collect(),
            ..Module::default()
        }
    }

    fn config(module: &Module) -> Config {
        Config {
            dir: PathBuf::from("/cfg"),
            profile: Profile::default(),
            platform: Platform::Arch,
            machine: None,
            modules: BTreeMap::from([(module.name.clone(), module.clone())]),
        }
    }

    fn target(root: &Path) -> Target {
        Target {
            root: root.to_path_buf(),
            home: PathBuf::from("/home/u"),
            sudo: "sudo".into(),
            ..Target::default()
        }
    }

    const LINE: &str = "bash -euo pipefail -c ./profile.sh";

    fn command() -> TokenSource {
        TokenSource::Command("./profile.sh".into())
    }

    #[test]
    fn command_value_is_its_line() {
        let runner = FakeRunner::new().with(LINE, Reply::ok("abc.default\n"));
        let m = module(&[("profile", command())]);
        let tokens = resolve(&config(&m), &target(Path::new("/")), &runner).unwrap();
        assert_eq!(tokens.value("profile"), Ok("abc.default"));
        let call = &runner.invocations()[0].cmd;
        assert_eq!(call.cwd.as_deref(), Some(Path::new("/cfg/modules/firefox")));
        assert_eq!(call.env_var("DOMUS_MODULE"), Some("firefox".as_ref()));
    }

    #[test]
    fn command_without_a_value() {
        for (reply, why) in [
            (Reply::ok(""), "printed nothing"),
            (Reply::ok("a/b\n"), "not a single file or folder name"),
            (Reply::ok("a\nb\n"), "not a single file or folder name"),
            (Reply::ok("..\n"), "not a single file or folder name"),
            (
                Reply::exit(1, "", "no profile\n"),
                "failed with exit code 1: no profile",
            ),
        ] {
            let runner = FakeRunner::new().with(LINE, reply);
            let m = module(&[("profile", command())]);
            let tokens = resolve(&config(&m), &target(Path::new("/")), &runner).unwrap();
            let err = tokens.value("profile").unwrap_err();
            assert!(err.contains(why), "{err}");
        }
    }

    #[test]
    fn glob_takes_the_one_match() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("home/u/.mozilla/firefox");
        fs::create_dir_all(dir.join("x1.default-release")).unwrap();
        fs::create_dir_all(dir.join("x2.default")).unwrap();
        let glob = |g: &str| TokenSource::Glob(TrackedPath::Home(g.into()));
        let m = module(&[("profile", glob(".mozilla/firefox/*.default-release"))]);
        let runner = FakeRunner::new();
        let tokens = resolve(&config(&m), &target(tmp.path()), &runner).unwrap();
        assert_eq!(tokens.value("profile"), Ok("x1.default-release"));

        let m = module(&[("profile", glob(".mozilla/firefox/*.nope"))]);
        let tokens = resolve(&config(&m), &target(tmp.path()), &runner).unwrap();
        assert!(
            tokens
                .value("profile")
                .unwrap_err()
                .contains("matches nothing")
        );

        let m = module(&[("profile", glob(".mozilla/firefox/x?.*"))]);
        let err = resolve(&config(&m), &target(tmp.path()), &runner).unwrap_err();
        assert!(
            err.to_string().contains("x1.default-release, x2.default"),
            "{err}"
        );
    }

    #[test]
    fn modules_that_do_not_run_here_are_not_asked() {
        let runner = FakeRunner::new().with(LINE, Reply::ok("v\n"));
        let mut disabled = module(&[("profile", command())]);
        disabled.disabled = true;
        let tokens = resolve(&config(&disabled), &target(Path::new("/")), &runner).unwrap();
        assert_eq!(tokens.value("profile"), Ok("v"));

        let mut elsewhere = module(&[("profile", command())]);
        elsewhere.platforms = Some(vec![Platform::Macos]);
        let runner = FakeRunner::new();
        let tokens = resolve(&config(&elsewhere), &target(Path::new("/")), &runner).unwrap();
        assert!(tokens.value("profile").is_err());
        assert_eq!(runner.command_lines(), Vec::<String>::new());
    }

    #[test]
    fn glob_matching() {
        assert!(glob_matches("*.default-release", "ab.default-release"));
        assert!(glob_matches("a?c", "abc"));
        assert!(glob_matches("*", "x"));
        assert!(glob_matches("a*b*c", "aXbYbZc"));
        assert!(!glob_matches("*", ".hidden"));
        assert!(glob_matches(".*", ".hidden"));
        assert!(!glob_matches("a?c", "ac"));
        assert!(!glob_matches("*.default", "x.default-release"));
    }
}
