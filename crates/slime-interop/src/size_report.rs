//! Unified binary size reporting (`slime size`), decimal byte budgets, machine-readable
//! byte ledgers, build-to-build size diffing, and RFC 8259 JSON formatters.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::abi::BudgetDecl;
use crate::elf_size::ElfSizeReport;
use crate::wasm_size::WasmSizeReport;

/// Strict decimal megabyte ceiling (`1,000,000` bytes — distinct from `1,024 KiB = 1,048,576 B`).
pub const DECIMAL_MB_BYTES: u64 = 1_000_000;

/// Strict decimal byte budget limits (preferred over ambiguous `KiB` caps for public targets).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ByteBudget {
    /// Maximum raw linked artifact size in decimal bytes (e.g., `1_000_000`).
    pub max_binary_bytes: Option<u64>,
    /// Maximum gzipped size in decimal bytes.
    pub max_gzip_bytes: Option<u64>,
    /// Maximum code-section size in decimal bytes (e.g., `15_000`).
    pub max_code_bytes: Option<u64>,
}

impl ByteBudget {
    /// Converts a legacy KiB-based [`BudgetDecl`] into exact decimal byte ceilings.
    pub fn from_kib(budget: &BudgetDecl) -> Self {
        Self {
            max_binary_bytes: budget
                .max_binary_kb
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| (v * 1024.0).floor() as u64),
            max_gzip_bytes: budget
                .max_gzip_kb
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| (v * 1024.0).floor() as u64),
            max_code_bytes: budget
                .max_code_kb
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| (v * 1024.0).floor() as u64),
        }
    }
}

/// Target artifact format represented by a [`SizeReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeKind {
    /// Freestanding WebAssembly module (`.wasm`).
    Wasm,
    /// Native Linux ELF executable or shared library.
    Elf,
    /// Thin 64-bit little-endian Mach-O object or image.
    MachO,
    /// Windows COFF object (`.obj`) or static archive (`.lib`).
    Coff,
}

impl SizeKind {
    /// Lowercase label used in table headers and JSON output.
    pub fn as_str(self) -> &'static str {
        match self {
            SizeKind::Wasm => "wasm",
            SizeKind::Elf => "elf",
            SizeKind::MachO => "macho",
            SizeKind::Coff => "coff",
        }
    }
}

/// Unified section entry inside a [`SizeReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionEntry {
    /// Section name (e.g., `code`, `data`, `.text`, `.rodata`).
    pub name: String,
    /// Logical byte size.
    pub bytes: u64,
}

/// Per-function or per-symbol code size inside a [`SizeReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolSize {
    /// File section containing these bytes.
    pub section: String,
    /// Resolved symbol name or fallback label (e.g., `func[2]`).
    pub name: String,
    /// Byte size.
    pub bytes: u64,
}

/// Unified artifact size report powering `slime size` and `@budget` checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeReport {
    /// Display path or artifact label.
    pub artifact: String,
    /// Artifact format (`wasm`, `elf` or `macho`).
    pub kind: SizeKind,
    /// Total raw file size on disk in bytes.
    pub raw_bytes: u64,
    /// Gzipped byte size (level 9), if applicable/computed.
    pub gzip_bytes: Option<u64>,
    /// Total code bytes (`code` section for WASM, `.text`/exec for ELF).
    pub code_bytes: u64,
    /// Ordered section breakdown.
    pub sections: Vec<SectionEntry>,
    /// Top functions/symbols sorted descending by size.
    pub functions: Vec<SymbolSize>,
}

impl SizeReport {
    /// Builds a unified [`SizeReport`] from a parsed [`WasmSizeReport`].
    pub fn from_wasm(artifact: impl Into<String>, report: &WasmSizeReport) -> Self {
        let sections = report
            .sections
            .iter()
            .map(|s| SectionEntry {
                name: s.name.clone(),
                bytes: s.total_bytes as u64,
            })
            .collect();
        let functions = report
            .functions
            .iter()
            .map(|f| SymbolSize {
                section: "code".to_string(),
                name: f
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("func[{}]", f.func_index)),
                bytes: f.total_bytes as u64,
            })
            .collect();
        Self {
            artifact: artifact.into(),
            kind: SizeKind::Wasm,
            raw_bytes: report.raw_bytes as u64,
            gzip_bytes: Some(report.gzip_bytes as u64),
            code_bytes: report.code_bytes as u64,
            sections,
            functions,
        }
    }

    /// Builds a unified [`SizeReport`] from a parsed [`ElfSizeReport`].
    pub fn from_elf(artifact: impl Into<String>, report: &ElfSizeReport) -> Self {
        let sections = report
            .sections
            .iter()
            .filter(|s| s.file_bytes > 0)
            .map(|s| SectionEntry {
                name: s.name.clone(),
                bytes: s.file_bytes,
            })
            .collect();
        Self {
            artifact: artifact.into(),
            kind: SizeKind::Elf,
            raw_bytes: report.file_bytes as u64,
            gzip_bytes: None,
            code_bytes: report.text_bytes,
            sections,
            functions: report.functions.clone(),
        }
    }
}

/// One attributed entry inside a machine-readable [`ByteLedger`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ByteLedgerEntry {
    /// Target identifier (e.g., `wasm32`, `elf64`).
    pub target: String,
    /// Section name (`code`, `data`, `.text`, etc.).
    pub section: String,
    /// Linked byte size attributed to this entry.
    pub linked_bytes: u64,
    /// Attributed package, module, or `"unattributed"`.
    pub attribution: String,
    /// Downstream consumer (`entry`, `section`, or symbol name).
    pub consumer: String,
    /// Reason for inclusion (e.g., `exported function`, `reachable code body`, `section overhead`).
    pub reason: String,
}

/// Complete machine-readable byte attribution ledger (never hides unassigned bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ByteLedger {
    /// Artifact name.
    pub artifact: String,
    /// Target label (`wasm`, `elf` or `macho`).
    pub target: String,
    /// Total raw delivered file size in decimal bytes.
    pub raw_bytes: u64,
    /// Optional gzipped transfer size in decimal bytes.
    pub gzip_bytes: Option<u64>,
    /// Bytes not explicitly attributed to a named symbol or section entry.
    pub unassigned_bytes: u64,
    /// Individual ledger entries.
    pub entries: Vec<ByteLedgerEntry>,
}

/// Builds a [`ByteLedger`] from a [`SizeReport`] with optional symbol-to-package attribution map.
pub fn build_byte_ledger(
    report: &SizeReport,
    attribution_map: &BTreeMap<String, String>,
) -> ByteLedger {
    let mut entries = Vec::new();
    let mut accounted = 0u64;

    if !report.functions.is_empty() {
        let mut attributed = BTreeMap::<&str, u64>::new();
        for f in &report.functions {
            *attributed.entry(&f.section).or_default() += f.bytes;
            let (attribution, reason) = match attribution_map.get(&f.name) {
                Some(pkg) => (pkg.clone(), "reachable symbol".to_string()),
                None if f.name.starts_with("func[") => {
                    ("unattributed".to_string(), "unnamed code body".to_string())
                }
                None => ("module".to_string(), "exported/named function".to_string()),
            };
            accounted = accounted.saturating_add(f.bytes);
            entries.push(ByteLedgerEntry {
                target: report.kind.as_str().to_string(),
                section: f.section.clone(),
                linked_bytes: f.bytes,
                attribution,
                consumer: f.name.clone(),
                reason,
            });
        }
        // Native symbols can live in arbitrary executable sections. Only
        // charge bytes not already attributed above, including linker padding.
        for s in &report.sections {
            if report.kind == SizeKind::Wasm && s.name == "code" {
                continue;
            }
            let remaining = attributed.entry(&s.name).or_default();
            let used = (*remaining).min(s.bytes);
            *remaining -= used;
            let bytes = s.bytes - used;
            if bytes == 0 {
                continue;
            }
            let (attribution, reason) = match attribution_map.get(&s.name) {
                Some(pkg) => (pkg.clone(), "section payload/header".to_string()),
                None if crate::cost_report::is_container_section(&s.name) => (
                    "container_overhead".to_string(),
                    "container/metadata section".to_string(),
                ),
                None => (
                    "unattributed".to_string(),
                    "section payload/header".to_string(),
                ),
            };
            accounted = accounted.saturating_add(bytes);
            entries.push(ByteLedgerEntry {
                target: report.kind.as_str().to_string(),
                section: s.name.clone(),
                linked_bytes: bytes,
                attribution,
                consumer: s.name.clone(),
                reason,
            });
        }
    } else {
        for s in &report.sections {
            let (attribution, reason) = match attribution_map.get(&s.name) {
                Some(pkg) => (pkg.clone(), "section bytes".to_string()),
                None if crate::cost_report::is_container_section(&s.name) => (
                    "container_overhead".to_string(),
                    "container/metadata section".to_string(),
                ),
                None => ("unattributed".to_string(), "section bytes".to_string()),
            };
            accounted = accounted.saturating_add(s.bytes);
            entries.push(ByteLedgerEntry {
                target: report.kind.as_str().to_string(),
                section: s.name.clone(),
                linked_bytes: s.bytes,
                attribution,
                consumer: s.name.clone(),
                reason,
            });
        }
    }

    let unassigned_bytes = report.raw_bytes.saturating_sub(accounted);
    ByteLedger {
        artifact: report.artifact.clone(),
        target: report.kind.as_str().to_string(),
        raw_bytes: report.raw_bytes,
        gzip_bytes: report.gzip_bytes,
        unassigned_bytes,
        entries,
    }
}

/// Byte delta for a single section or function between two builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeDelta {
    /// Section or function name.
    pub name: String,
    /// Previous build byte size (`0` if newly added).
    pub old_bytes: u64,
    /// New build byte size (`0` if removed).
    pub new_bytes: u64,
    /// Signed byte delta (`new_bytes - old_bytes`).
    pub delta_bytes: i64,
}

/// Complete before/after build comparison answering which section or symbol grew/shrank.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeDiff {
    /// Display artifact name.
    pub artifact: String,
    /// Previous raw file bytes.
    pub old_raw_bytes: u64,
    /// New raw file bytes.
    pub new_raw_bytes: u64,
    /// Signed raw byte delta.
    pub raw_delta_bytes: i64,
    /// Previous gzip bytes (if available).
    pub old_gzip_bytes: Option<u64>,
    /// New gzip bytes (if available).
    pub new_gzip_bytes: Option<u64>,
    /// Signed gzip delta (if both available).
    pub gzip_delta_bytes: Option<i64>,
    /// Non-zero section deltas sorted by largest absolute delta descending.
    pub section_deltas: Vec<SizeDelta>,
    /// Non-zero function/symbol deltas sorted by largest absolute delta descending.
    pub function_deltas: Vec<SizeDelta>,
}

/// Compares two [`SizeReport`]s and reports exact decimal byte deltas per section and symbol.
pub fn diff_size_reports(old: &SizeReport, new: &SizeReport) -> SizeDiff {
    let section_deltas = compute_deltas(
        old.sections.iter().map(|s| (s.name.as_str(), s.bytes)),
        new.sections.iter().map(|s| (s.name.as_str(), s.bytes)),
    );
    let function_deltas = compute_deltas(
        old.functions.iter().map(|f| (f.name.as_str(), f.bytes)),
        new.functions.iter().map(|f| (f.name.as_str(), f.bytes)),
    );
    let gzip_delta_bytes = match (old.gzip_bytes, new.gzip_bytes) {
        (Some(a), Some(b)) => Some(b as i64 - a as i64),
        _ => None,
    };
    SizeDiff {
        artifact: new.artifact.clone(),
        old_raw_bytes: old.raw_bytes,
        new_raw_bytes: new.raw_bytes,
        raw_delta_bytes: new.raw_bytes as i64 - old.raw_bytes as i64,
        old_gzip_bytes: old.gzip_bytes,
        new_gzip_bytes: new.gzip_bytes,
        gzip_delta_bytes,
        section_deltas,
        function_deltas,
    }
}

fn compute_deltas<'a>(
    old_iter: impl Iterator<Item = (&'a str, u64)>,
    new_iter: impl Iterator<Item = (&'a str, u64)>,
) -> Vec<SizeDelta> {
    let mut old_map: BTreeMap<&str, u64> = BTreeMap::new();
    for (name, bytes) in old_iter {
        *old_map.entry(name).or_insert(0) += bytes;
    }
    let mut new_map: BTreeMap<&str, u64> = BTreeMap::new();
    for (name, bytes) in new_iter {
        *new_map.entry(name).or_insert(0) += bytes;
    }

    let mut deltas = Vec::new();
    for (&name, &old_b) in &old_map {
        let new_b = new_map.get(name).copied().unwrap_or(0);
        if new_b != old_b {
            deltas.push(SizeDelta {
                name: name.to_string(),
                old_bytes: old_b,
                new_bytes: new_b,
                delta_bytes: new_b as i64 - old_b as i64,
            });
        }
    }
    for (&name, &new_b) in &new_map {
        if !old_map.contains_key(name) && new_b != 0 {
            deltas.push(SizeDelta {
                name: name.to_string(),
                old_bytes: 0,
                new_bytes: new_b,
                delta_bytes: new_b as i64,
            });
        }
    }
    deltas.sort_by(|a, b| {
        b.delta_bytes
            .unsigned_abs()
            .cmp(&a.delta_bytes.unsigned_abs())
            .then_with(|| a.name.cmp(&b.name))
    });
    deltas
}

/// Outcome of checking a single `@budget` constraint.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetCheck {
    /// Constraint name (`binary_bytes`, `gzip_bytes`, `code_bytes`, `binary_kb`, `gzip_kb`, `code_kb`).
    pub metric: &'static str,
    /// Actual measured value in KiB (`1024`-byte units) for display/backwards compatibility.
    pub actual_kb: f64,
    /// Configured maximum limit in KiB.
    pub limit_kb: f64,
    /// Whether actual <= limit.
    pub passed: bool,
}

/// Outcome of checking a strict decimal [`ByteBudget`] constraint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ByteBudgetCheck {
    /// Metric name (`binary_bytes`, `gzip_bytes`, or `code_bytes`).
    pub metric: &'static str,
    /// Actual measured bytes (`None` if unavailable, e.g., gzip on ELF).
    pub actual_bytes: Option<u64>,
    /// Maximum allowed decimal bytes.
    pub limit_bytes: u64,
    /// Whether the constraint passed.
    pub passed: bool,
}

/// Aggregate result of [`evaluate_budgets`].
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetOutcome {
    /// True iff every configured budget check passed.
    pub passed: bool,
    /// Individual evaluated checks.
    pub checks: Vec<BudgetCheck>,
}

/// Aggregate result of [`evaluate_byte_budgets`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ByteBudgetOutcome {
    /// True iff every configured byte budget check passed.
    pub passed: bool,
    /// Individual evaluated byte checks.
    pub checks: Vec<ByteBudgetCheck>,
}

/// Evaluates strict decimal byte limits against `report` (e.g., `1_000_000 B`, not `1,024 KiB`).
pub fn evaluate_byte_budgets(report: &SizeReport, budget: &ByteBudget) -> ByteBudgetOutcome {
    let mut checks = Vec::new();
    if let Some(limit_bytes) = budget.max_binary_bytes {
        checks.push(ByteBudgetCheck {
            metric: "binary_bytes",
            actual_bytes: Some(report.raw_bytes),
            limit_bytes,
            passed: report.raw_bytes <= limit_bytes,
        });
    }
    if let Some(limit_bytes) = budget.max_gzip_bytes {
        checks.push(ByteBudgetCheck {
            metric: "gzip_bytes",
            actual_bytes: report.gzip_bytes,
            limit_bytes,
            passed: report.gzip_bytes.is_some_and(|gz| gz <= limit_bytes),
        });
    }
    if let Some(limit_bytes) = budget.max_code_bytes {
        checks.push(ByteBudgetCheck {
            metric: "code_bytes",
            actual_bytes: Some(report.code_bytes),
            limit_bytes,
            passed: report.code_bytes <= limit_bytes,
        });
    }
    let passed = checks.iter().all(|c| c.passed);
    ByteBudgetOutcome { passed, checks }
}

/// Evaluates all configured KiB `@budget` limits against `report`.
pub fn evaluate_budgets(report: &SizeReport, budget: &BudgetDecl) -> BudgetOutcome {
    let mut checks = Vec::new();
    if let Some(limit_kb) = budget.max_binary_kb {
        let actual_kb = report.raw_bytes as f64 / 1024.0;
        checks.push(BudgetCheck {
            metric: "binary_kb",
            actual_kb,
            limit_kb,
            passed: actual_kb <= limit_kb,
        });
    }
    if let Some(limit_kb) = budget.max_gzip_kb {
        if let Some(gz) = report.gzip_bytes {
            let actual_kb = gz as f64 / 1024.0;
            checks.push(BudgetCheck {
                metric: "gzip_kb",
                actual_kb,
                limit_kb,
                passed: actual_kb <= limit_kb,
            });
        } else {
            checks.push(BudgetCheck {
                metric: "gzip_kb",
                actual_kb: f64::INFINITY,
                limit_kb,
                passed: false,
            });
        }
    }
    if let Some(limit_kb) = budget.max_code_kb {
        let actual_kb = report.code_bytes as f64 / 1024.0;
        checks.push(BudgetCheck {
            metric: "code_kb",
            actual_kb,
            limit_kb,
            passed: actual_kb <= limit_kb,
        });
    }
    let passed = checks.iter().all(|c| c.passed);
    BudgetOutcome { passed, checks }
}

/// Formats a human-readable section table (raw decimal bytes first, explicit KiB labels),
/// top functions, and budget status.
pub fn format_size_table(report: &SizeReport, budget: &BudgetDecl) -> String {
    let checks = SizeChecks::new(report, budget, &ByteBudget::default());
    format_size_table_with_checks(report, &checks)
}

/// Formats the section table with evaluated byte and KiB constraints.
pub fn format_size_table_with_checks(report: &SizeReport, checks: &SizeChecks) -> String {
    let mut out = String::with_capacity(1024);
    let _ = writeln!(
        out,
        "Artifact: {} ({})",
        report.artifact,
        report.kind.as_str()
    );
    let _ = writeln!(
        out,
        "  Raw size:  {:>9} B ({:.2} KiB)",
        report.raw_bytes,
        report.raw_bytes as f64 / 1024.0
    );
    if let Some(gz) = report.gzip_bytes {
        let _ = writeln!(
            out,
            "  Gzip size: {:>9} B ({:.2} KiB)",
            gz,
            gz as f64 / 1024.0
        );
    }
    let _ = writeln!(
        out,
        "  Code size: {:>9} B ({:.2} KiB)",
        report.code_bytes,
        report.code_bytes as f64 / 1024.0
    );

    if !report.sections.is_empty() {
        let total = report.raw_bytes.max(1) as f64;
        let _ = writeln!(out, "\nSections:");
        for sec in report.sections.iter().take(16) {
            let pct = (sec.bytes as f64 / total) * 100.0;
            let bar_len = ((pct / 100.0) * 20.0).round().clamp(0.0, 20.0) as usize;
            let bar = "#".repeat(bar_len);
            let _ = writeln!(
                out,
                "  {:<22} {:>8} B  {:>5.1}%  |{bar:<20}|",
                sec.name, sec.bytes, pct
            );
        }
    }

    if !report.functions.is_empty() {
        let _ = writeln!(out, "\nTop functions:");
        for f in report.functions.iter().take(12) {
            let _ = writeln!(out, "  {:<30} {:>8} B", f.name, f.bytes);
        }
    }

    out.push_str(&checks.human());
    out
}

/// Formats a human-readable before/after build diff answering which section or symbol grew.
pub fn format_size_diff_human(diff: &SizeDiff) -> String {
    let mut out = String::with_capacity(512);
    let _ = writeln!(out, "Size diff: {}", diff.artifact);
    let _ = writeln!(
        out,
        "  Raw bytes:  {} B -> {} B ({:+} B)",
        diff.old_raw_bytes, diff.new_raw_bytes, diff.raw_delta_bytes
    );
    if let (Some(o), Some(n), Some(d)) = (
        diff.old_gzip_bytes,
        diff.new_gzip_bytes,
        diff.gzip_delta_bytes,
    ) {
        let _ = writeln!(out, "  Gzip bytes: {o} B -> {n} B ({d:+} B)");
    }
    if !diff.section_deltas.is_empty() {
        let _ = writeln!(out, "\nSection deltas:");
        for d in &diff.section_deltas {
            let _ = writeln!(
                out,
                "  {:<22} {:>8} B -> {:>8} B ({:+} B)",
                d.name, d.old_bytes, d.new_bytes, d.delta_bytes
            );
        }
    }
    if !diff.function_deltas.is_empty() {
        let _ = writeln!(out, "\nFunction deltas:");
        for d in &diff.function_deltas {
            let _ = writeln!(
                out,
                "  {:<30} {:>8} B -> {:>8} B ({:+} B)",
                d.name, d.old_bytes, d.new_bytes, d.delta_bytes
            );
        }
    }
    out
}

/// Evaluated KiB and byte limits shared by the CLI exit code and every report view.
#[derive(Default)]
pub struct SizeChecks {
    kib: Vec<BudgetCheck>,
    bytes: Vec<ByteBudgetCheck>,
}

impl SizeChecks {
    /// Evaluates both sets of constraints against the same artifact.
    pub fn new(report: &SizeReport, kib: &BudgetDecl, bytes: &ByteBudget) -> Self {
        Self {
            kib: evaluate_budgets(report, kib).checks,
            bytes: evaluate_byte_budgets(report, bytes).checks,
        }
    }

    /// All specified limits must hold, including unavailable metrics.
    pub fn passed(&self) -> bool {
        self.kib.iter().all(|c| c.passed) && self.bytes.iter().all(|c| c.passed)
    }

    /// Formats the checks for human-readable reports.
    pub fn human(&self) -> String {
        let mut out = String::new();
        if !self.kib.is_empty() || !self.bytes.is_empty() {
            let _ = writeln!(out, "\nBudgets:");
            for c in &self.kib {
                let tag = if c.passed { "PASS" } else { "FAIL" };
                if c.actual_kb.is_finite() {
                    let _ = writeln!(
                        out,
                        "  [{tag}] {}: {:.2} KiB <= {:.2} KiB",
                        c.metric, c.actual_kb, c.limit_kb
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "  [{tag}] {}: unavailable (limit {:.2} KiB)",
                        c.metric, c.limit_kb
                    );
                }
            }
        }

        for c in &self.bytes {
            let tag = if c.passed { "PASS" } else { "FAIL" };
            let actual = c
                .actual_bytes
                .map(|b| format!("{b} B"))
                .unwrap_or_else(|| "unavailable".to_owned());
            let _ = writeln!(
                out,
                "  [{tag}] {}: {actual} <= {} B",
                c.metric, c.limit_bytes
            );
        }
        out
    }

    fn write_json(&self, out: &mut String) {
        let _ = write!(out, ",\"budget_passed\":{},\"budgets\":[", self.passed());
        for (i, c) in self.kib.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let actual = if c.actual_kb.is_finite() {
                format!("{:.4}", c.actual_kb)
            } else {
                "null".to_string()
            };
            let _ = write!(
                out,
                "{{\"metric\":\"{}\",\"actual_kb\":{actual},\"limit_kb\":{:.4},\"passed\":{}}}",
                c.metric, c.limit_kb, c.passed
            );
        }
        for (i, c) in self.bytes.iter().enumerate() {
            if i > 0 || !self.kib.is_empty() {
                out.push(',');
            }
            let actual = c
                .actual_bytes
                .map(|v| v.to_string())
                .unwrap_or_else(|| "null".to_owned());
            let _ = write!(
                out,
                r#"{{"metric":"{}","actual_bytes":{actual},"limit_bytes":{},"passed":{}}}"#,
                c.metric, c.limit_bytes, c.passed
            );
        }
        out.push(']');
    }
}

/// Formats a strictly escaped RFC 8259 JSON representation of `report` and `@budget` results.
pub fn format_size_json(report: &SizeReport, budget: &BudgetDecl) -> String {
    format_size_json_with_checks(
        report,
        &SizeChecks::new(report, budget, &ByteBudget::default()),
    )
}

/// Formats the report with evaluated byte and KiB constraints.
pub fn format_size_json_with_checks(report: &SizeReport, checks: &SizeChecks) -> String {
    let mut out = String::with_capacity(1024);
    out.push('{');
    let _ = write!(
        out,
        "\"artifact\":\"{}\",\"kind\":\"{}\",\"raw_bytes\":{},\"raw_kb\":{:.4},\"code_bytes\":{},\"gzip_bytes\":",
        json_escape(&report.artifact),
        report.kind.as_str(),
        report.raw_bytes,
        report.raw_bytes as f64 / 1024.0,
        report.code_bytes,
    );
    match report.gzip_bytes {
        Some(gz) => {
            let _ = write!(out, "{gz},\"gzip_kb\":{:.4}", gz as f64 / 1024.0);
        }
        None => {
            out.push_str("null,\"gzip_kb\":null");
        }
    }

    out.push_str(",\"sections\":[");
    for (i, sec) in report.sections.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"name\":\"{}\",\"bytes\":{}}}",
            json_escape(&sec.name),
            sec.bytes
        );
    }
    out.push_str("],\"functions\":[");
    for (i, f) in report.functions.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"name\":\"{}\",\"bytes\":{}}}",
            json_escape(&f.name),
            f.bytes
        );
    }
    out.push(']');
    checks.write_json(&mut out);
    out.push('}');
    out
}

/// Formats a [`ByteLedger`] as strictly escaped RFC 8259 JSON.
pub fn format_ledger_json(ledger: &ByteLedger) -> String {
    format_ledger_json_with_checks(ledger, &SizeChecks::default())
}

/// Formats the ledger with evaluated byte and KiB constraints.
pub fn format_ledger_json_with_checks(ledger: &ByteLedger, checks: &SizeChecks) -> String {
    let mut out = String::with_capacity(1024);
    let _ = write!(
        out,
        "{{\"artifact\":\"{}\",\"target\":\"{}\",\"raw_bytes\":{},\"gzip_bytes\":",
        json_escape(&ledger.artifact),
        json_escape(&ledger.target),
        ledger.raw_bytes
    );
    match ledger.gzip_bytes {
        Some(gz) => {
            let _ = write!(out, "{gz}");
        }
        None => out.push_str("null"),
    }
    let _ = write!(
        out,
        ",\"unassigned_bytes\":{},\"entries\":[",
        ledger.unassigned_bytes
    );
    for (i, e) in ledger.entries.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
        out,
        "{{\"target\":\"{}\",\"section\":\"{}\",\"linked_bytes\":{},\"attribution\":\"{}\",\"consumer\":\"{}\",\"reason\":\"{}\"}}",
        json_escape(&e.target),
        json_escape(&e.section),
        e.linked_bytes,
        json_escape(&e.attribution),
        json_escape(&e.consumer),
        json_escape(&e.reason)
    );
    }
    out.push(']');
    if !checks.kib.is_empty() || !checks.bytes.is_empty() {
        checks.write_json(&mut out);
    }
    out.push('}');
    out
}

/// Formats a [`SizeDiff`] as strictly escaped RFC 8259 JSON.
pub fn format_size_diff_json(diff: &SizeDiff) -> String {
    format_size_diff_json_with_checks(diff, &SizeChecks::default())
}

/// Formats the diff with evaluated byte and KiB constraints.
pub fn format_size_diff_json_with_checks(diff: &SizeDiff, checks: &SizeChecks) -> String {
    let mut out = String::with_capacity(1024);
    let _ = write!(
    out,
    "{{\"artifact\":\"{}\",\"old_raw_bytes\":{},\"new_raw_bytes\":{},\"raw_delta_bytes\":{},\"old_gzip_bytes\":",
    json_escape(&diff.artifact),
    diff.old_raw_bytes,
    diff.new_raw_bytes,
    diff.raw_delta_bytes
);
    match diff.old_gzip_bytes {
        Some(v) => {
            let _ = write!(out, "{v}");
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"new_gzip_bytes\":");
    match diff.new_gzip_bytes {
        Some(v) => {
            let _ = write!(out, "{v}");
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"gzip_delta_bytes\":");
    match diff.gzip_delta_bytes {
        Some(v) => {
            let _ = write!(out, "{v}");
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"section_deltas\":[");
    write_deltas_json(&mut out, &diff.section_deltas);
    out.push_str("],\"function_deltas\":[");
    write_deltas_json(&mut out, &diff.function_deltas);
    out.push(']');
    if !checks.kib.is_empty() || !checks.bytes.is_empty() {
        checks.write_json(&mut out);
    }
    out.push('}');
    out
}

fn write_deltas_json(out: &mut String, deltas: &[SizeDelta]) {
    for (i, d) in deltas.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"name\":\"{}\",\"old_bytes\":{},\"new_bytes\":{},\"delta_bytes\":{}}}",
            json_escape(&d.name),
            d.old_bytes,
            d.new_bytes,
            d.delta_bytes
        );
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}
