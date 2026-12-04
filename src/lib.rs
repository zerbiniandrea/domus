//! domus: declarative system and dotfiles manager for a single Arch Linux machine.
//!
//! See `docs/src/` for the behaviour; `model` holds the shared types. The flow of a run:
//! [`platform::detect`] → [`config::load`] → [`graph::resolve`] → [`plan::build`] →
//! render ([`cli`]) → [`apply::execute`].

pub mod apply;
pub mod backend;
pub mod cli;
pub mod config;
pub mod files;
pub mod graph;
pub mod machine;
pub mod model;
pub mod plan;
pub mod platform;
