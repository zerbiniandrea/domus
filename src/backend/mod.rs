//! Package backends, the unit backends and the step runner (see
//! docs/src/packages.md, units.md and steps.md).
//!
//! Every external program goes through a [`CommandRunner`], so tests can swap the real
//! [`ProcessRunner`] for a scripted [`FakeRunner`] and assert exact command lines.

mod error;
mod packages;
mod runner;
mod steps;
mod units;

pub use error::BackendError;
pub use packages::{
    AUR_BUILD_DEPS, Apt, Aur, Dnf, Flatpak, Homebrew, PackageBackend, Pacman, Zypper,
    bootstrap_aur_helper, desired_packages, package_backend,
};
pub use runner::{
    Cmd, CmdOutput, CmdStatus, CommandRunner, FakeRunner, Invocation, ProcessRunner, Reply,
};
pub use steps::{StepContext, StepOutcome, run_step};
pub use units::{Systemctl, Systemd, UnitBackend, UnitNaming, naming, unit_backend};
