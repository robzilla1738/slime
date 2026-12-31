//! Local workspace & package manifest loader, deterministic SHA-256 `slime.lock` verifier,
//! module/dependency graph resolver, machine-readable `.slime.iface.json` emitter,
//! §8 versioned Type Projections, and multi-package Slime compiler driver (Ticket 06).

mod add;
mod advisory;
mod compile;
mod buffer_leaf;
mod catalog;
mod ed25519;
pub mod features;
mod graph;
mod hash;
mod iface;
mod linked_source;
mod lockfile;
mod manifest;
mod registry;
mod rehearse;
mod toml;
mod trust;
mod trusted_policy;
mod upgrade;
mod vendor;

pub use add::{
    add_package, add_package_with_grants, restore_registry_package, yank_registry_version,
    AddGrants, AddRequest, AddResult,
};
pub use advisory::{
    advisory_signature_message, check_advisories, format_advisory_human, format_advisory_json,
    load_advisory_feed, parse_advisory_feed, verify_advisory_signature, AdvisoryFeed,
    AdvisoryMatch, AdvisoryReport, AdvisorySeverity, AdvisorySignature, SecurityAdvisory,
    ADVISORY_SCHEMA_VERSION, ADVISORY_SIG_DOMAIN,
};
pub use catalog::{
    build_local_catalog, check_install_eligibility, search_catalog, CatalogEntry, CatalogExample,
    CatalogFailure, CatalogMaintenance, CatalogOptions, CatalogQuery, CatalogRegistryInfo,
    CatalogRegistryStatus, CatalogSearchHit, CatalogSize, CatalogSymbol, CatalogVersion,
    ExampleKind, InstallPreflight, PackageCatalog, SymbolKind, CATALOG_SCHEMA_VERSION,
};
pub use rehearse::{rehearse_publish, DocCheck, RehearseOptions, RehearseReport};
pub use ed25519::{
    decode_hex_exact, ed25519_verify, encode_hex, package_signature_message, sha512,
    verify_package_signature, Ed25519Keypair,
};
pub use linked_source::OverlayBindings;
pub use trust::{
    compute_trust_card, compute_trust_card_from_dir, verify_package_permissions, TrustCard,
};
pub use trusted_policy::{
    format_trust_verify_human, format_trust_verify_json, verify_trust_path, ObligationStatus,
    PackageTrustSummary, TrustObligation, TrustVerifyOptions, WorkspaceTrustReport,
    TRUST_VERIFY_SCHEMA_VERSION,
};
pub use vendor::{create_offline_mirror, vendor_package};

pub use compile::linked::{check_linked_entry, check_linked_entry_with_mir, LinkedEntry};
pub use compile::buffer::{check_buffer, BufferSession, BufferReport, BufferOutline};
pub use compile::{check_package_with_target_and_features, compile_package_tracking_calls, compile_package_with_features, compile_package_with_sources, compile_package_with_target_and_features, compile_package, compile_workspace, mangle_sym, AbiExports, CompiledPackage, CompilePkgOptions, EntryContract, EntryFacts};
pub use features::{
    build_target_context, check_feature_monotonicity, declared_feature_names,
    evaluate_all_feature_pairs, is_valid_feature_name, lookup_target_profile,
    manifest_feature_conflicts, manifest_feature_enables, resolve_enabled_features,
    validate_additive_manifest,
    validate_feature_token,
    FeaturePairOutcome, FeaturePairResult, TargetContext, TargetProfile,
};
pub use graph::{
    find_shortest_cycle, parse_use_lines, resolve_package_graph,
    resolve_package_graph_with_features, scan_top_level_visibility, ImportDecl, PackageGraph,
    ResolvedPackage,
};
pub use hash::{
    collect_native_inputs, find_install_actions, find_symlinks, hash_package_dir,
    hash_package_sources, native_inputs_digest, scan_package_safety, sha256, sha256_hex,
    sha256_reader, PackageSafetyScan, SourceKind,
};
pub use iface::{
    IfaceFn, PackageInterface, ProjectionField, ProjectionVariant, TypeProjection,
    PACKAGE_IFACE_VERSION, TYPE_PROJECTION_VERSION,
};
pub use lockfile::{verify_lockfile, verify_lockfile_for_target, LockedPackage, Lockfile, LOCKFILE_VERSION, TOOLCHAIN_VERSION};
pub use registry::{
    mirror_registry, publish_registry_package, revoke_registry_key, transfer_registry_owner,
    verify_registry_log, yank_registry_package, PublishedRelease, RegistryLogStatus,
};
pub use manifest::{BinTarget, DepSource, DepSpec, Edition, EntryKind, FeatureSpec, LibTarget, Manifest, PackageMeta, TargetKind, TestTarget};
pub use toml::{parse_toml, TomlValue};
pub use upgrade::{
    compare_upgrade, compare_upgrade_with_checks, compare_upgrade_with_repin, ConsumerImpact,
    ContractChange, UpgradeReport,
};
