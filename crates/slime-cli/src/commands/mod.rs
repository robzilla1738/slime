//! CLI command implementations and the build-generated command registry.
//!
//! Each command lives in its own `src/commands/<name>/mod.rs` folder and
//! exports a single `COMMAND: CommandSpec` declaration. `build.rs` scans the
//! folders and generates the module list and `COMMANDS` table.

mod shared;

include!(concat!(env!("OUT_DIR"), "/command_registry.rs"));

pub(crate) use shared::*;
pub(crate) use check::{PackageCheck, file_diagnostics};
pub(crate) use fmt::fmt_path;
pub(crate) use build::build_for_package;
pub(crate) use test::{TestProgram, TestCaps, format_located_trap, test_plan_render};
#[cfg(test)]
pub(crate) use test::compile_tests_for_watch;

