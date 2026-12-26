//! Power-loss harness: a child process writes through `ShamirDb` on LazyFS,
//! the file system dies, the data is reopened and checked.
//!
//! Needs `SHAMIR_POWER_LOSS_LAZYFS` (the LazyFS binary) and
//! `SHAMIR_POWER_LOSS_DIR` (a scratch directory on an ordinary file system);
//! without them it prints `POWER-LOSS: SKIPPED` and exits.
//! `SHAMIR_POWER_LOSS_SEED` overrides the seed; `SHAMIR_POWER_LOSS_PRELOAD`
//! (a library that ignores fsync) runs the control, which must fail.
//! Run by `.github/workflows/power-loss.yml`.

mod lazyfs;
mod ledger;
mod orchestrator;
mod store;
mod verify;
mod writer;

use std::process::ExitCode;

/// Selects the child role of this binary.
pub const ROLE: &str = "SHAMIR_POWER_LOSS_ROLE";

fn main() -> ExitCode {
    match std::env::var(ROLE).as_deref() {
        Ok("writer") => writer::main(),
        Ok("verify") => verify::main(),
        _ => orchestrator::main(),
    }
}
