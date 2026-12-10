//! Package backends, the unit backends and the step runner (see
//! docs/src/packages.md, units.md and steps.md).
//!
//! Every external program goes through a [`CommandRunner`], so tests can swap the real
//! [`ProcessRunner`] for a scripted [`FakeRunner`] and assert exact command lines.

mod error;
mod packages;
mod runner;
mod steps;
#[cfg(test)]
mod testutil;
mod units;

pub use error::BackendError;
pub use packages::{bootstrap_aur_helper, desired_packages, package_backend};
pub use runner::{Cmd, CmdOutput, CommandRunner, ProcessRunner};
pub use steps::{StepContext, StepOutcome, module_shell, run_step};
#[cfg(test)]
pub use testutil::{FakeRunner, Reply};
pub use units::{naming, unit_backend};
