//! Raw serde mirrors of `domus.toml` and `module.toml`, before validation.

use std::fmt;
use std::marker::PhantomData;

use serde::Deserialize;
use serde::de::value::MapAccessDeserializer;
use serde::de::{self, Deserializer, MapAccess, Visitor};

/// `domus.toml`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawProfile {
    #[serde(default)]
    pub(super) disabled: Vec<String>,
    pub(super) aur_helper: Option<String>,
}

/// `module.toml`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawModule {
    pub(super) description: String,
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

/// `[units]`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawUnits {
    #[serde(default)]
    pub(super) system: Vec<String>,
    #[serde(default)]
    pub(super) user: Vec<String>,
}

/// `[steps]`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawSteps {
    pub(super) prepare: Option<StringOr<RawScript>>,
    pub(super) system: Option<StringOr<RawScript>>,
    pub(super) session: Option<StringOr<RawScript>>,
}

/// `{ script = "rel/path" }`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawScript {
    pub(super) script: String,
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
