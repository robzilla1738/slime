//! Unified binary size reporting (`slime size`), ASCII/JSON formatters, and `@budget` enforcement.

use std::fmt::Write as _;

use crate::abi::BudgetDecl;
use crate::elf_size::ElfSizeReport;
use crate::wasm_size::WasmSizeReport;

/// Target artifact format represented by a [`SizeReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeKind {
    /// Freestanding WebAssembly module (`.wasm`).
    Wasm,
    /// Native Linux ELF executable or shared library.
    Elf,
}

impl SizeKind {
    /// Lowercase label used in table headers and JSON output.
    pub fn as_str(self) -> &'static str {
        match self {
            SizeKind::Wasm => "wasm",
            SizeKind::Elf => "elf",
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
    /// Artifact format (`wasm` or `elf`).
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
            .filter(|s| s.size > 0)
            .map(|s| SectionEntry {
                name: s.name.clone(),
                bytes: s.size,
            })
            .collect();
        Self {
            artifact: artifact.into(),
            kind: SizeKind::Elf,
            raw_bytes: report.file_bytes as u64,
            gzip_bytes: None,
            code_bytes: report.text_bytes,
            sections,
            functions: Vec::new(),
        }
    }
}

/// Outcome of checking a single `@budget` constraint.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetCheck {
    /// Constraint name (`binary_kb`, `gzip_kb`, or `code_kb`).
    pub metric: &'static str,
    /// Actual measured value in KiB (`1024`-byte units).
    pub actual_kb: f64,
    /// Configured maximum limit in KiB.
    pub limit_kb: f64,
    /// Whether `actual_kb <= limit_kb`.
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

/// Evaluates all configured `@budget` limits against `report`.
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
            // Explicitly fail if a gzip budget is requested without gzip measurement.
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

/// Formats a human-readable section table, bar chart, top functions, and budget status.
pub fn format_size_table(report: &SizeReport, budget: &BudgetDecl) -> String {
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

    let outcome = evaluate_budgets(report, budget);
    if !outcome.checks.is_empty() {
        let _ = writeln!(out, "\nBudgets:");
        for c in &outcome.checks {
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

    out
}

/// Formats a strictly escaped RFC 8259 JSON representation of `report` and `@budget` results.
pub fn format_size_json(report: &SizeReport, budget: &BudgetDecl) -> String {
    let outcome = evaluate_budgets(report, budget);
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
    let _ = write!(
        out,
        "],\"budget_passed\":{},\"budgets\":[",
        outcome.passed
    );
    for (i, c) in outcome.checks.iter().enumerate() {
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
    out.push_str("]}");
    out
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
