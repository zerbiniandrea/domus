//! `domus self update`: update domus to the latest release by running the release's shell
//! installer again, as the docs tell users to do by hand.
//!
//! Only a domus that the installer put in place is updated: the installer leaves a receipt
//! that names the install folder, and the running binary must be in that folder. A domus
//! from `cargo install` or a package manager has no receipt, and its own tool updates it.
//!
//! This is what dist's `axoupdater` does too (download the installer, run it with the install
//! folder forced), without its HTTP stack: curl downloads, and the installer checks the
//! archive's sha256.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;

use crate::backend::{Cmd, CommandRunner};
use crate::config::parse_version;

/// The receipt's file name, in `${XDG_CONFIG_HOME:-~/.config}/domus/`.
const RECEIPT_FILE: &str = "domus-receipt.json";
/// The installer's asset name in a GitHub release.
const INSTALLER: &str = "domus-installer.sh";

/// The fields domus reads from the receipt that dist's shell installer writes.
#[derive(Debug, Deserialize)]
struct Receipt {
    install_prefix: PathBuf,
    source: Source,
}

#[derive(Debug, Deserialize)]
struct Source {
    release_type: String,
    owner: String,
    name: String,
}

/// Where the installer writes its receipt: `${XDG_CONFIG_HOME:-$HOME/.config}/domus/`,
/// like the installer itself, which uses `XDG_CONFIG_HOME` even when it is relative.
pub fn receipt_path(home: &Path, xdg_config_home: Option<&Path>) -> PathBuf {
    xdg_config_home
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| home.join(".config"), Path::to_path_buf)
        .join("domus")
        .join(RECEIPT_FILE)
}

/// What `self update` needs to know about this domus.
pub struct Install<'a> {
    /// The installer's receipt (it may not exist).
    pub receipt: &'a Path,
    /// The running binary.
    pub exe: &'a Path,
    /// The running version.
    pub version: &'a str,
    /// An empty folder to download the installer into.
    pub download_dir: &'a Path,
}

/// Updates domus if a newer release exists, and returns the line to print.
pub fn update(runner: &dyn CommandRunner, install: &Install<'_>) -> Result<String> {
    let receipt = read_receipt(install.receipt)?;
    check_same_binary(install, &receipt.install_prefix)?;
    let Source {
        release_type,
        owner,
        name,
    } = &receipt.source;
    if release_type != "github" {
        bail!(
            "{}: domus can update only from GitHub releases, and this install is from {release_type:?}: run its installer again",
            install.receipt.display()
        );
    }
    let repo = format!("https://github.com/{owner}/{name}");
    let url = format!("{repo}/releases/latest/download/{INSTALLER}");
    let script = install.download_dir.join(INSTALLER);
    download(runner, &url, &script)?;
    let latest = installer_version(&script, &url)?;
    if !is_newer(&latest, install.version) {
        return Ok(if latest == install.version {
            format!("domus {latest} is the latest release")
        } else {
            format!(
                "domus {} is newer than the latest release {latest}: nothing to do",
                install.version
            )
        });
    }
    run_installer(runner, &script, &receipt.install_prefix)?;
    check_installed(runner, &receipt.install_prefix, &latest)?;
    Ok(format!(
        "updated domus {} to {latest}; what changed: {repo}/releases/tag/v{latest}",
        install.version
    ))
}

fn read_receipt(path: &Path) -> Result<Receipt> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!(
            "domus was not installed with its installer (there is no {}): update it the way you installed it, for example `cargo install --git {} --locked` or your package manager",
            path.display(),
            env!("CARGO_PKG_REPOSITORY")
        ),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    serde_json::from_str(&text).with_context(|| {
        format!(
            "{} is not a valid install receipt: reinstall domus with its installer",
            path.display()
        )
    })
}

/// The installer replaces the binary in the receipt's folder; when this domus is another
/// copy (for example one from a package manager earlier in `PATH`), updating that folder
/// would leave this one old.
fn check_same_binary(install: &Install<'_>, prefix: &Path) -> Result<()> {
    let exe = install
        .exe
        .canonicalize()
        .with_context(|| format!("cannot resolve {}", install.exe.display()))?;
    let installed = prefix.join("domus").canonicalize().ok();
    if installed.as_deref() != Some(exe.as_path()) {
        bail!(
            "this domus is {}, but the installer installed domus in {} (see {}): update {} the way you installed it",
            exe.display(),
            prefix.display(),
            install.receipt.display(),
            exe.display()
        );
    }
    Ok(())
}

fn download(runner: &dyn CommandRunner, url: &str, to: &Path) -> Result<()> {
    if !runner.has_program("curl") {
        bail!("domus needs curl to download {url}: install curl");
    }
    let cmd = Cmd::new("curl")
        .args(["--proto", "=https", "--tlsv1.2", "-LsSf", "-o"])
        .arg(to)
        .arg(url);
    let out = runner.output(&cmd).context("cannot run curl")?;
    if !out.status.success() {
        bail!(
            "cannot download {url} ({}): {}",
            out.status,
            out.stderr.trim()
        );
    }
    Ok(())
}

/// The version the installer installs, from its `APP_VERSION="X.Y.Z"` line.
fn installer_version(script: &Path, url: &str) -> Result<String> {
    let text = fs::read_to_string(script)
        .with_context(|| format!("cannot read the installer downloaded from {url}"))?;
    text.lines()
        .find_map(|line| line.strip_prefix("APP_VERSION=\""))
        .and_then(|rest| rest.strip_suffix('"'))
        .filter(|v| parse_version(release(v)).is_some())
        .map(str::to_owned)
        .with_context(|| {
            format!("the installer at {url} does not say its version: run it yourself with `curl -LsSf {url} | sh`")
        })
}

/// `0.2.0` of `0.2.0-rc.1`.
fn release(version: &str) -> &str {
    version.split(['-', '+']).next().unwrap_or(version)
}

/// Whether `latest` should replace `running`. A pre-release counts as older than its release.
fn is_newer(latest: &str, running: &str) -> bool {
    let (Some(new), Some(old)) = (
        parse_version(release(latest)),
        parse_version(release(running)),
    ) else {
        return latest != running;
    };
    new > old || (new == old && running.contains('-') && !latest.contains('-'))
}

/// Runs the installer on the terminal, so its progress shows. `DOMUS_INSTALL_DIR` keeps the
/// install folder; `DOMUS_NO_MODIFY_PATH` stops it from editing shell startup files again.
fn run_installer(runner: &dyn CommandRunner, script: &Path, prefix: &Path) -> Result<()> {
    let cmd = Cmd::new("sh")
        .arg(script)
        .env("DOMUS_INSTALL_DIR", prefix)
        .env("DOMUS_NO_MODIFY_PATH", "1");
    let status = runner.interactive(&cmd).context("cannot run sh")?;
    if !status.success() {
        bail!("the domus installer failed ({status}); this domus is unchanged");
    }
    Ok(())
}

/// The installer should have replaced the binary; check that it did before saying so.
fn check_installed(runner: &dyn CommandRunner, prefix: &Path, latest: &str) -> Result<()> {
    let binary = prefix.join("domus");
    let out = runner
        .output(&Cmd::new(&binary).arg("--version"))
        .with_context(|| format!("cannot run {} after the update", binary.display()))?;
    let printed = out.stdout.trim();
    if printed != format!("domus {latest}") {
        bail!(
            "the installer finished, but `{} --version` prints {printed:?}, not \"domus {latest}\": run the installer yourself",
            binary.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{FakeRunner, Reply};

    const URL: &str =
        "https://github.com/zerbiniandrea/domus/releases/latest/download/domus-installer.sh";

    /// A temp folder with an installed `bin/domus`, its receipt and a download folder.
    struct Fixture {
        tmp: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            for dir in ["bin", "dl", "cfg"] {
                fs::create_dir(tmp.path().join(dir)).unwrap();
            }
            fs::write(tmp.path().join("bin/domus"), "").unwrap();
            let f = Self { tmp };
            f.receipt(&format!(
                r#"{{"install_prefix":"{}","install_layout":"flat","binaries":["domus"],"source":{{"release_type":"github","owner":"zerbiniandrea","name":"domus","app_name":"domus"}},"version":"0.1.0"}}"#,
                f.path("bin").display()
            ));
            f
        }

        /// Canonical, so that paths match what `canonicalize` gives on macOS, where the
        /// temp folder is under the `/var` -> `/private/var` symlink.
        fn path(&self, rel: &str) -> PathBuf {
            self.tmp.path().canonicalize().unwrap().join(rel)
        }

        fn receipt(&self, json: &str) {
            fs::write(self.path("cfg/domus-receipt.json"), json).unwrap();
        }

        /// What the fake curl "downloads".
        fn latest(&self, version: &str) {
            fs::write(
                self.path("dl/domus-installer.sh"),
                format!("#!/bin/sh\nset -u\n\nAPP_NAME=\"domus\"\nAPP_VERSION=\"{version}\"\n"),
            )
            .unwrap();
        }

        fn update(&self, runner: &FakeRunner, version: &str) -> Result<String> {
            self.update_as(runner, version, &self.path("bin/domus"))
        }

        fn update_as(&self, runner: &FakeRunner, version: &str, exe: &Path) -> Result<String> {
            update(
                runner,
                &Install {
                    receipt: &self.path("cfg/domus-receipt.json"),
                    exe,
                    version,
                    download_dir: &self.path("dl"),
                },
            )
        }

        fn curl(&self) -> String {
            format!(
                "curl --proto =https --tlsv1.2 -LsSf -o {} {URL}",
                self.path("dl/domus-installer.sh").display()
            )
        }

        fn version_check(&self) -> String {
            format!("{} --version", self.path("bin/domus").display())
        }
    }

    #[test]
    fn receipt_path_follows_xdg_config_home() {
        let home = Path::new("/home/u");
        assert_eq!(
            receipt_path(home, None),
            Path::new("/home/u/.config/domus/domus-receipt.json")
        );
        assert_eq!(
            receipt_path(home, Some(Path::new(""))),
            Path::new("/home/u/.config/domus/domus-receipt.json")
        );
        assert_eq!(
            receipt_path(home, Some(Path::new("/x"))),
            Path::new("/x/domus/domus-receipt.json")
        );
    }

    #[test]
    fn a_newer_release_runs_the_installer_into_the_install_folder() {
        let f = Fixture::new();
        f.latest("0.2.0");
        let fake = FakeRunner::new().with(f.version_check(), Reply::ok("domus 0.2.0\n"));
        let line = f.update(&fake, "0.1.0").unwrap();
        assert_eq!(
            line,
            "updated domus 0.1.0 to 0.2.0; what changed: https://github.com/zerbiniandrea/domus/releases/tag/v0.2.0"
        );
        let script = f.path("dl/domus-installer.sh");
        assert_eq!(
            fake.command_lines(),
            [
                f.curl(),
                format!("sh {}", script.display()),
                f.version_check()
            ]
        );
        let install = &fake.invocations()[1];
        assert!(install.interactive);
        assert_eq!(
            install.cmd.env_var("DOMUS_INSTALL_DIR"),
            Some(f.path("bin").as_os_str())
        );
        assert_eq!(
            install.cmd.env_var("DOMUS_NO_MODIFY_PATH"),
            Some("1".as_ref())
        );
    }

    #[test]
    fn the_latest_release_does_nothing() {
        let f = Fixture::new();
        f.latest("0.1.0");
        let fake = FakeRunner::new();
        let line = f.update(&fake, "0.1.0").unwrap();
        assert_eq!(line, "domus 0.1.0 is the latest release");
        assert_eq!(fake.command_lines(), [f.curl()]);
    }

    #[test]
    fn a_build_newer_than_the_latest_release_does_nothing() {
        let f = Fixture::new();
        f.latest("0.1.0");
        let fake = FakeRunner::new();
        let line = f.update(&fake, "0.2.0").unwrap();
        assert_eq!(
            line,
            "domus 0.2.0 is newer than the latest release 0.1.0: nothing to do"
        );
        assert_eq!(fake.command_lines(), [f.curl()]);
    }

    #[test]
    fn versions_compare_as_numbers_and_pre_releases_come_first() {
        assert!(is_newer("0.10.0", "0.9.0"));
        assert!(!is_newer("0.9.0", "0.10.0"));
        assert!(is_newer("0.2.0", "0.2.0-rc.1"));
        assert!(!is_newer("0.2.0-rc.1", "0.2.0"));
        assert!(!is_newer("0.2.0", "0.2.0"));
    }

    #[test]
    fn without_a_receipt_it_says_how_to_update() {
        let f = Fixture::new();
        fs::remove_file(f.path("cfg/domus-receipt.json")).unwrap();
        let fake = FakeRunner::new();
        let err = f.update(&fake, "0.1.0").unwrap_err().to_string();
        assert_eq!(
            err,
            format!(
                "domus was not installed with its installer (there is no {}): update it the way you installed it, for example `cargo install --git https://github.com/zerbiniandrea/domus --locked` or your package manager",
                f.path("cfg/domus-receipt.json").display()
            )
        );
        assert_eq!(fake.invocations(), []);
    }

    #[test]
    fn another_copy_of_domus_is_not_updated() {
        let f = Fixture::new();
        let other = f.path("other-domus");
        fs::write(&other, "").unwrap();
        let fake = FakeRunner::new();
        let err = f.update_as(&fake, "0.1.0", &other).unwrap_err().to_string();
        assert_eq!(
            err,
            format!(
                "this domus is {}, but the installer installed domus in {} (see {}): update {} the way you installed it",
                other.display(),
                f.path("bin").display(),
                f.path("cfg/domus-receipt.json").display(),
                other.display()
            )
        );
        assert_eq!(fake.invocations(), []);
    }

    #[test]
    fn a_symlink_to_the_installed_binary_is_the_same_domus() {
        let f = Fixture::new();
        f.latest("0.1.0");
        let link = f.path("link");
        std::os::unix::fs::symlink(f.path("bin/domus"), &link).unwrap();
        let line = f.update_as(&FakeRunner::new(), "0.1.0", &link).unwrap();
        assert_eq!(line, "domus 0.1.0 is the latest release");
    }

    #[test]
    fn a_broken_receipt_says_to_reinstall() {
        let f = Fixture::new();
        f.receipt("{}");
        let err = f.update(&FakeRunner::new(), "0.1.0").unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "{} is not a valid install receipt: reinstall domus with its installer",
                f.path("cfg/domus-receipt.json").display()
            )
        );
    }

    #[test]
    fn a_failed_download_is_an_error() {
        let f = Fixture::new();
        let fake = FakeRunner::new().with(
            f.curl(),
            Reply::exit(22, "", "curl: (22) The requested URL returned error: 404\n"),
        );
        let err = f.update(&fake, "0.1.0").unwrap_err().to_string();
        assert_eq!(
            err,
            format!(
                "cannot download {URL} (exit code 22): curl: (22) The requested URL returned error: 404"
            )
        );
    }

    #[test]
    fn without_curl_it_says_so() {
        let f = Fixture::new();
        let fake = FakeRunner::new().without_program("curl");
        let err = f.update(&fake, "0.1.0").unwrap_err().to_string();
        assert_eq!(
            err,
            format!("domus needs curl to download {URL}: install curl")
        );
        assert_eq!(fake.invocations(), []);
    }

    #[test]
    fn an_installer_without_a_version_is_not_run() {
        let f = Fixture::new();
        fs::write(f.path("dl/domus-installer.sh"), "<html>not found</html>").unwrap();
        let fake = FakeRunner::new();
        let err = f.update(&fake, "0.1.0").unwrap_err().to_string();
        assert_eq!(
            err,
            format!(
                "the installer at {URL} does not say its version: run it yourself with `curl -LsSf {URL} | sh`"
            )
        );
        assert_eq!(fake.command_lines(), [f.curl()]);
    }

    #[test]
    fn a_failed_install_is_an_error() {
        let f = Fixture::new();
        f.latest("0.2.0");
        let install = format!("sh {}", f.path("dl/domus-installer.sh").display());
        let fake = FakeRunner::new().with(install, Reply::exit(1, "", ""));
        let err = f.update(&fake, "0.1.0").unwrap_err().to_string();
        assert_eq!(
            err,
            "the domus installer failed (exit code 1); this domus is unchanged"
        );
    }

    #[test]
    fn an_install_that_left_the_old_version_is_an_error() {
        let f = Fixture::new();
        f.latest("0.2.0");
        let fake = FakeRunner::new().with(f.version_check(), Reply::ok("domus 0.1.0\n"));
        let err = f.update(&fake, "0.1.0").unwrap_err().to_string();
        assert_eq!(
            err,
            format!(
                "the installer finished, but `{} --version` prints \"domus 0.1.0\", not \"domus 0.2.0\": run the installer yourself",
                f.path("bin/domus").display()
            )
        );
    }
}
