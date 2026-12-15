//! Raw serde mirrors of `domus.toml` and `module.toml`, before validation.

use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;

use serde::Deserialize;
use serde::de::value::MapAccessDeserializer;
use serde::de::{self, Deserializer, MapAccess, Visitor};

use crate::model::{FlatpakInstallation, Platform};

/// `domus.toml`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawProfile {
    pub(super) min_version: Option<String>,
    pub(super) aur_helper: Option<String>,
    pub(super) sudo: Option<String>,
    pub(super) merge: Option<String>,
    #[serde(default)]
    pub(super) commit: bool,
    #[serde(default)]
    pub(super) flatpak: FlatpakInstallation,
}

/// `module.toml`. The keys after `platform` are those a `[platform.<name>]` block also
/// has ([`RawBlock`]); they are repeated rather than flattened, since `serde(flatten)`
/// loses error spans.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawModule {
    pub(super) description: String,
    #[serde(default)]
    pub(super) disabled: bool,
    pub(super) platforms: Option<Vec<Platform>>,
    pub(super) machines: Option<Vec<String>>,
    #[serde(default)]
    pub(super) platform: RawPlatforms,
    #[serde(default)]
    pub(super) requires: Vec<String>,
    #[serde(default)]
    pub(super) after: Vec<String>,
    #[serde(default)]
    pub(super) packages: RawPackages,
    #[serde(default)]
    pub(super) files: RawFiles,
    #[serde(default)]
    pub(super) units: RawUnits,
    #[serde(default)]
    pub(super) steps: RawSteps,
    #[serde(default)]
    pub(super) tokens: BTreeMap<String, RawToken>,
}

/// `[tokens]`: `name = { command = "…" }` or `name = { glob = "…" }`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawToken {
    pub(super) command: Option<String>,
    pub(super) glob: Option<String>,
}

/// `[platform]`: one optional block per platform. A struct rather than a map, so that an
/// unknown platform name is an error with a span.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawPlatforms {
    pub(super) arch: Option<RawBlock>,
    pub(super) debian: Option<RawBlock>,
    pub(super) fedora: Option<RawBlock>,
    pub(super) opensuse: Option<RawBlock>,
    pub(super) macos: Option<RawBlock>,
}

impl RawPlatforms {
    /// The blocks present, by platform.
    pub(super) fn into_blocks(self) -> Vec<(Platform, RawBlock)> {
        [
            (Platform::Arch, self.arch),
            (Platform::Debian, self.debian),
            (Platform::Fedora, self.fedora),
            (Platform::Opensuse, self.opensuse),
            (Platform::Macos, self.macos),
        ]
        .into_iter()
        .filter_map(|(p, block)| block.map(|b| (p, b)))
        .collect()
    }
}

/// `[platform.<name>]`, and the same keys at the top level.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawBlock {
    #[serde(default)]
    pub(super) requires: Vec<String>,
    #[serde(default)]
    pub(super) after: Vec<String>,
    #[serde(default)]
    pub(super) packages: RawPackages,
    #[serde(default)]
    pub(super) files: RawFiles,
    #[serde(default)]
    pub(super) units: RawUnits,
    #[serde(default)]
    pub(super) steps: RawSteps,
}

/// `[packages]`: one list per source.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawPackages {
    #[serde(default)]
    pub(super) pacman: Vec<String>,
    #[serde(default)]
    pub(super) apt: Vec<String>,
    #[serde(default)]
    pub(super) dnf: Vec<String>,
    #[serde(default)]
    pub(super) zypper: Vec<String>,
    #[serde(default)]
    pub(super) brew: Vec<String>,
    #[serde(default)]
    pub(super) cask: Vec<String>,
    #[serde(default)]
    pub(super) aur: Vec<String>,
    #[serde(default)]
    pub(super) flatpak: Vec<String>,
}

/// `[files]`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawFiles {
    #[serde(default)]
    pub(super) track: Vec<String>,
    #[serde(default)]
    pub(super) generated: Vec<String>,
}

/// `[units]`: one list per scope.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawUnits {
    #[serde(default)]
    pub(super) system: Vec<String>,
    #[serde(default)]
    pub(super) user: Vec<String>,
    #[serde(default)]
    pub(super) daemon: Vec<String>,
    #[serde(default)]
    pub(super) agent: Vec<String>,
}

/// `[steps]`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawSteps {
    pub(super) prepare: Option<StringOr<RawStep>>,
    pub(super) system: Option<StringOr<RawStep>>,
    pub(super) session: Option<StringOr<RawStep>>,
}

/// `{ script = "rel/path" }` or `{ command = "..." }`, with an optional `on_change`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawStep {
    pub(super) script: Option<String>,
    pub(super) command: Option<String>,
    #[serde(default)]
    pub(super) on_change: bool,
}

/// Either a bare string or a table deserialized as `T`.
///
/// Hand-written instead of `#[serde(untagged)]` so that errors inside the table form
/// (unknown keys) keep their precise message and span.
#[derive(Debug)]
pub(super) enum StringOr<T> {
    String(String),
    Table(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for StringOr<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StringOrVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for StringOrVisitor<T> {
            type Value = StringOr<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string or a table")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(StringOr::String(v.to_owned()))
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(StringOr::Table)
            }
        }

        deserializer.deserialize_any(StringOrVisitor(PhantomData))
    }
}
