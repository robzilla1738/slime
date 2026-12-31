//! Canonical trusted-primitive inventory, trusted-C line budgets, and
//! per-program reachability auditing (`slime audit --trusted`).

pub mod audit;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

pub use audit::{
    audit_from_symbols, audit_mir_module, format_trusted_human, format_trusted_json,
    TrustedAuditEntry, TrustedAuditReport,
};

/// Target ceiling for core trusted C (`runtime/slime-rt-c`, tests apart).
pub const TRUSTED_C_CORE_BUDGET_LINES: usize = 8_000;

/// Ratcheted ceiling for hand-written unique non-test C in `runtime/slime-rt-c/`.
/// Updated downward whenever pure logic leaves C; never raised without review.
pub const TRUSTED_C_CORE_RATCHET_LINES: usize = 4_151;

/// Ratcheted ceiling for hand-written unique non-test C/C++/header/ObjC lines
/// across all runtime services under `runtime/` (excluding generated
/// contracts/wrappers, `win32-compat`, and vendored `include/clap/`).
pub const TRUSTED_C_FULL_RUNTIME_RATCHET_LINES: usize = 46_399;

/// Canonical inventory filename inside `crates/slime-mir/src/trusted/`.
pub const TRUSTED_INVENTORY_PATH: &str = "crates/slime-mir/src/trusted/inventory.tsv";

const INVENTORY_HEADER: &str =
    "id\tservice\ttier\tsymbol\townership\terrors\tthreads\twrapper_checks\tproof_or_test\twitness";

/// Classification of an entry in the canonical trusted-primitive inventory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TrustedTier {
    /// Core freestanding C runtime (`runtime/slime-rt-c/slime_rt.{h,c}`).
    CoreTcb,
    /// Checked low-level systems primitives (`runtime/slime-rt-c/slime_primitives.{h,c}`).
    SysPrimitive,
    /// Named proof/runtime obligation invariant (`@slime-obligation`).
    Obligation,
    /// Optional host capability C runtime (`io`, `tasks`, `store`, `tls`, `record`, `desktop`, ...).
    HostCapability,
    /// First-party Rust `unsafe` surface in compiler/runtime crates.
    RustUnsafe,
}

impl TrustedTier {
    pub fn as_str(self) -> &'static str {
        match self {
            TrustedTier::CoreTcb => "core_tcb",
            TrustedTier::SysPrimitive => "sys_primitive",
            TrustedTier::Obligation => "obligation",
            TrustedTier::HostCapability => "host_capability",
            TrustedTier::RustUnsafe => "rust_unsafe",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "core_tcb" => Ok(TrustedTier::CoreTcb),
            "sys_primitive" => Ok(TrustedTier::SysPrimitive),
            "obligation" => Ok(TrustedTier::Obligation),
            "host_capability" => Ok(TrustedTier::HostCapability),
            "rust_unsafe" => Ok(TrustedTier::RustUnsafe),
            other => Err(format!("unknown trusted tier `{other}`")),
        }
    }
}

/// One row from `crates/slime-mir/src/trusted/inventory.tsv`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedPrimitive {
    pub id: String,
    pub service: String,
    pub tier: TrustedTier,
    pub symbol: String,
    pub ownership: String,
    pub errors: String,
    pub threads: String,
    pub wrapper_checks: String,
    pub proof_or_test: String,
    pub witness: String,
}

/// Measured non-test C line counts reported alongside trusted audits and checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeLineCounts {
    pub core_hand_lines: usize,
    pub core_with_wrappers_lines: usize,
    pub full_runtime_hand_lines: usize,
    pub core_budget_lines: usize,
    pub core_ratchet_lines: usize,
    pub full_runtime_ratchet_lines: usize,
}

/// Parses canonical TSV inventory text and validates column integrity.
pub fn parse_inventory_str(text: &str) -> Result<Vec<TrustedPrimitive>, String> {
    let mut lines = text.lines();
    let Some(header) = lines.next() else {
        return Err("trusted inventory is empty".to_owned());
    };
    if header != INVENTORY_HEADER {
        return Err(format!("unexpected inventory header: `{header}`"));
    }
    let mut seen_ids = BTreeSet::new();
    let mut out = Vec::new();
    for (idx, line) in lines.enumerate() {
        if line.is_empty() {
            continue;
        }
        let line_no = idx + 2;
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() != 10 {
            return Err(format!(
                "inventory line {line_no}: expected 10 tab-separated columns, got {}",
                cols.len()
            ));
        }
        for (ci, val) in cols.iter().enumerate() {
            if val.trim().is_empty() {
                return Err(format!(
                    "inventory line {line_no}: column {ci} is empty"
                ));
            }
        }
        if !seen_ids.insert(cols[0]) {
            return Err(format!(
                "inventory line {line_no}: duplicate primitive id `{}`",
                cols[0]
            ));
        }
        out.push(TrustedPrimitive {
            id: cols[0].to_owned(),
            service: cols[1].to_owned(),
            tier: TrustedTier::parse(cols[2])
                .map_err(|e| format!("inventory line {line_no}: {e}"))?,
            symbol: cols[3].to_owned(),
            ownership: cols[4].to_owned(),
            errors: cols[5].to_owned(),
            threads: cols[6].to_owned(),
            wrapper_checks: cols[7].to_owned(),
            proof_or_test: cols[8].to_owned(),
            witness: cols[9].to_owned(),
        });
    }
    if out.is_empty() {
        return Err("trusted inventory contains zero primitives".to_owned());
    }
    Ok(out)
}

/// Counts unique non-test C/header/ObjC lines under `runtime/`, excluding
/// `parts/`, `tests/`, `contracts/`, `tools/`, `win32-compat/`, and vendored
/// `include/clap/` headers.
pub fn count_runtime_c_lines(repo_root: &Path) -> RuntimeLineCounts {
    let runtime = repo_root.join("runtime");
    let core_dir = runtime.join("slime-rt-c");
    let core_hand_lines = count_service_c_lines(&core_dir, true);
    let core_with_wrappers_lines = count_service_c_lines(&core_dir, false);
    let mut full_runtime_hand_lines = 0usize;
    if let Ok(entries) = fs::read_dir(&runtime) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if !path.is_dir()
                || matches!(
                    name.as_str(),
                    "contracts" | "tools" | "tests" | "slime-rt-web" | "slime-rt-bindings" | "win32-compat"
                )
            {
                continue;
            }
            full_runtime_hand_lines += count_service_c_lines(&path, true);
        }
    }
    RuntimeLineCounts {
        core_hand_lines,
        core_with_wrappers_lines,
        full_runtime_hand_lines,
        core_budget_lines: TRUSTED_C_CORE_BUDGET_LINES,
        core_ratchet_lines: TRUSTED_C_CORE_RATCHET_LINES,
        full_runtime_ratchet_lines: TRUSTED_C_FULL_RUNTIME_RATCHET_LINES,
    }
}

fn count_service_c_lines(dir: &Path, skip_generated_wrappers: bool) -> usize {
    fn walk(dir: &Path, skip_generated_wrappers: bool, total: &mut usize) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                if matches!(name.as_str(), "parts" | "tests" | "contracts" | "tools" | "clap") {
                    continue;
                }
                walk(&path, skip_generated_wrappers, total);
                continue;
            }
            if !matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("c" | "h" | "m" | "mm" | "cpp" | "cc" | "cxx" | "hpp")
            ) {
                continue;
            }
            if name.starts_with("test_")
                || name.starts_with("bench_")
                || name.contains("interop_server")
                || (skip_generated_wrappers && name == "slime_trusted_wrappers.h")
            {
                continue;
            }
            if let Ok(bytes) = fs::read(&path) {
                *total += bytes.iter().filter(|&&b| b == b'\n').count();
            }
        }
    }
    let mut total = 0usize;
    walk(dir, skip_generated_wrappers, &mut total);
    total
}
