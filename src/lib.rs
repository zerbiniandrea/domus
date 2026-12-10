//! domus: declarative system and dotfiles manager for one machine. The binary calls `main`;
//! nothing else is public, so the compiler reports unused code.
//!
//! See `docs/src/` for the behaviour; `model` holds the shared types. The flow of a run:
//! `platform::detect` → `config::load` → `graph::resolve` → `plan::build` →
//! render (`cli`) → `apply::execute`.

mod apply;
mod backend;
mod cli;
mod config;
mod files;
mod graph;
mod machine;
mod model;
mod plan;
mod platform;
mod tokens;

pub use cli::main;
