//! Detect the platform domus runs on. See DESIGN.md, "Platforms".

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::model::Platform;

/// Where the Linux platform is read from, relative to the target root.
const OS_RELEASE: &str = "etc/os-release";

/// Os-release IDs rejected even though their `ID_LIKE` names a supported family.
const REJECTED_IDS: [&str; 1] = [
    // Arch-based, but without systemd.
    "artix",
];

/// Why the platform could not be detected.
#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    /// `<root>/etc/os-release` is missing or unreadable.
    #[error("cannot read {} to detect the platform", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// os-release names no supported family.
    #[error(
        "unsupported platform (os-release ID={id}{}): domus supports {}",
        fmt_id_like(id_like),
        supported()
    )]
    Unsupported { id: String, id_like: String },
    /// On macOS there is no target root other than the running system.
    #[error("--root is not supported on macos (got {}): leave it at /", root.display())]
    MacosRoot { root: PathBuf },
}

fn fmt_id_like(id_like: &str) -> String {
    if id_like.is_empty() {
        String::new()
    } else {
        format!(", ID_LIKE={id_like}")
    }
}

fn supported() -> String {
    Platform::ALL.map(Platform::name).join(", ")
}

/// The platform of the target `root`: on macOS the OS itself, elsewhere the family named
/// by `<root>/etc/os-release` (`ID`, then each word of `ID_LIKE`).
pub fn detect(root: &Path) -> Result<Platform, PlatformError> {
    detect_on(std::env::consts::OS, root)
}

/// [`detect`] for the OS named `os` (as in [`std::env::consts::OS`]).
fn detect_on(os: &str, root: &Path) -> Result<Platform, PlatformError> {
    if os == "macos" {
        if root != Path::new("/") {
            return Err(PlatformError::MacosRoot {
                root: root.to_path_buf(),
            });
        }
        return Ok(Platform::Macos);
    }
    let path = root.join(OS_RELEASE);
    let text = fs::read_to_string(&path).map_err(|source| PlatformError::Read { path, source })?;
    from_os_release(&text)
}

/// The platform named by an os-release file. A missing `ID` is `linux`, as the
/// os-release spec says.
fn from_os_release(text: &str) -> Result<Platform, PlatformError> {
    let id = os_release_value(text, "ID").unwrap_or_else(|| "linux".to_owned());
    let id_like = os_release_value(text, "ID_LIKE").unwrap_or_default();
    let found = if REJECTED_IDS.contains(&id.as_str()) {
        None
    } else {
        std::iter::once(id.as_str())
            .chain(id_like.split_whitespace())
            .find_map(family)
    };
    found.ok_or(PlatformError::Unsupported { id, id_like })
}

/// The family an os-release ID belongs to.
fn family(id: &str) -> Option<Platform> {
    match id {
        "arch" | "archlinux" => Some(Platform::Arch),
        "debian" | "ubuntu" => Some(Platform::Debian),
        "fedora" => Some(Platform::Fedora),
        "suse" => Some(Platform::Opensuse),
        _ if id.starts_with("opensuse") => Some(Platform::Opensuse),
        _ => None,
    }
}

/// The value of `key=value` in an os-release file, unquoted.
fn os_release_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (k, v) = line.trim().split_once('=')?;
        if k != key {
            return None;
        }
        let v = v.trim();
        let unquoted = ['"', '\'']
            .iter()
            .find_map(|q| v.strip_prefix(*q).and_then(|v| v.strip_suffix(*q)))
            .unwrap_or(v);
        Some(unquoted.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn platform(text: &str) -> Result<Platform, String> {
        from_os_release(text).map_err(|e| e.to_string())
    }

    #[test]
    fn families_and_derivatives() {
        for (text, expected) in [
            ("ID=arch\n", Platform::Arch),
            ("ID=archlinux\n", Platform::Arch),
            (
                "NAME=\"EndeavourOS\"\nID=\"endeavouros\"\nID_LIKE=\"arch\"\n",
                Platform::Arch,
            ),
            ("ID=cachyos\nID_LIKE=arch\n", Platform::Arch),
            ("ID=debian\n", Platform::Debian),
            ("ID=ubuntu\nID_LIKE=debian\n", Platform::Debian),
            (
                "ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n",
                Platform::Debian,
            ),
            ("ID=pop\nID_LIKE='ubuntu debian'\n", Platform::Debian),
            ("ID=fedora\n", Platform::Fedora),
            (
                "ID=nobara\nID_LIKE=\"rhel centos fedora\"\n",
                Platform::Fedora,
            ),
            (
                "ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n",
                Platform::Opensuse,
            ),
            ("ID=sles\nID_LIKE=suse\n", Platform::Opensuse),
        ] {
            assert_eq!(platform(text), Ok(expected), "{text}");
        }
    }

    #[test]
    fn unsupported() {
        insta::assert_snapshot!(
            platform("ID=artix\nID_LIKE=arch\n").unwrap_err(),
            @"unsupported platform (os-release ID=artix, ID_LIKE=arch): domus supports arch, debian, fedora, opensuse, macos"
        );
        insta::assert_snapshot!(
            platform("ID=gentoo\n").unwrap_err(),
            @"unsupported platform (os-release ID=gentoo): domus supports arch, debian, fedora, opensuse, macos"
        );
        insta::assert_snapshot!(
            platform("NAME=Linux\n").unwrap_err(),
            @"unsupported platform (os-release ID=linux): domus supports arch, debian, fedora, opensuse, macos"
        );
    }

    #[test]
    fn reads_os_release_under_the_root() {
        let tmp = tempfile::tempdir().unwrap();
        let err = detect_on("linux", tmp.path()).unwrap_err().to_string();
        assert!(err.starts_with("cannot read "), "{err}");
        assert!(
            err.ends_with("/etc/os-release to detect the platform"),
            "{err}"
        );

        fs::create_dir_all(tmp.path().join("etc")).unwrap();
        fs::write(
            tmp.path().join("etc/os-release"),
            "ID=ubuntu\nID_LIKE=debian\n",
        )
        .unwrap();
        assert_eq!(detect_on("linux", tmp.path()).unwrap(), Platform::Debian);
    }

    #[test]
    fn macos_is_the_os_itself() {
        assert_eq!(detect_on("macos", Path::new("/")).unwrap(), Platform::Macos);
        insta::assert_snapshot!(
            detect_on("macos", Path::new("/mnt")).unwrap_err(),
            @"--root is not supported on macos (got /mnt): leave it at /"
        );
    }
}
