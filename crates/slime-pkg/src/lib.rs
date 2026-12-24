//! Local workspace & package manifest loader, deterministic SHA-256 `slime.lock` verifier,
//! module/dependency graph resolver, machine-readable `.slime.iface.json` emitter,
//! §8 versioned Type Projections, and multi-package Slime compiler driver (Ticket 06).

mod compile;
mod graph;
mod hash;
mod iface;
mod lockfile;
mod manifest;
mod toml;

pub use compile::{
    compile_package, compile_workspace, locate_in_linked, mangle_sym, CompilePkgOptions, CompiledPackage,
};
pub use graph::{
    find_shortest_cycle, parse_use_lines, resolve_package_graph, scan_top_level_visibility,
    ImportDecl, PackageGraph, ResolvedPackage,
};
pub use hash::{hash_package_dir, sha256, sha256_hex};
pub use iface::{
    IfaceFn, PackageInterface, ProjectionField, ProjectionVariant, TypeProjection,
    PACKAGE_IFACE_VERSION, TYPE_PROJECTION_VERSION,
};
pub use lockfile::{verify_lockfile, LockedPackage, Lockfile, LOCKFILE_VERSION, TOOLCHAIN_VERSION};
pub use manifest::{BinTarget, DepSpec, LibTarget, Manifest, PackageMeta, TargetKind, TestTarget};
pub use toml::{parse_toml, TomlValue};
