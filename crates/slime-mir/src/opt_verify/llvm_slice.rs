//! Reproducible LLVM-slice contract and flag scanner.
//!
//! Inspects emitted LLVM IR slices handed to LLVM (`define ... @sym(...) { ... }`)
//! to verify preservation of strict floating-point rules (no unauthorized
//! `fast`/`nnan`/`ninf`/`nsz`/`arcp`/`reassoc`/`afn`/`contract` flags or
//! `@llvm.fma.*`/`@llvm.fmuladd.*` intrinsics outside `@fast_math`), trap and
//! drop call retention, `nsw`/`nuw` stability, and ABI signatures between
//! baseline (`-O0`) and optimized (`-O3`/`-Oz`/PGO) module emissions.
//!
//! This is a contract/flag scanner, not full LLVM IR semantic equivalence
//! validation (which requires a translation validator such as Alive2).

use std::collections::BTreeMap;

/// Parsed contract snapshot of one LLVM IR function slice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LlvmSliceSummary {
    pub symbol: String,
    pub signature: String,
    pub line_count: usize,
    pub trap_calls: usize,
    pub drop_calls: usize,
    pub fast_math_flags: usize,
    pub has_fp_contract: bool,
    pub has_nsw_nuw: usize,
}

/// Violation detected when comparing two LLVM IR emissions for the same slice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LlvmSliceViolation {
    pub symbol: String,
    pub detail: String,
}

/// Report returned by [`check_llvm_slice_pair`].
#[derive(Clone, Debug)]
pub struct LlvmSliceReport {
    pub baseline_label: String,
    pub optimized_label: String,
    pub slices_checked: usize,
    pub violations: Vec<LlvmSliceViolation>,
    pub notes: Vec<String>,
}

impl LlvmSliceReport {
    pub fn ok(&self) -> bool {
        self.violations.is_empty()
    }
}

fn line_has_fp_flag(line: &str, flags: &[&str]) -> usize {
    let body = line.split_once('=').map_or(line, |(_, rhs)| rhs).trim_start();
    let mut toks = body
        .split(|c: char| c.is_ascii_whitespace() || matches!(c, ',' | '(' | ')'))
        .filter(|t| !t.is_empty());
    let Some(first) = toks.next() else {
        return 0;
    };
    let is_fp_or_call = matches!(
        first,
        "fadd" | "fsub" | "fmul" | "fdiv" | "frem" | "fcmp" | "fneg" | "select" | "phi" | "call" | "tail" | "musttail" | "notail"
    );
    if !is_fp_or_call {
        return 0;
    }
    toks.filter(|tok| flags.contains(tok)).count()
}

/// Extracts per-function summaries from emitted LLVM IR text.
pub fn summarize_llvm_slices(llvm_ir: &str) -> BTreeMap<String, LlvmSliceSummary> {
    let mut map = BTreeMap::new();
    let mut current: Option<LlvmSliceSummary> = None;

    for raw in llvm_ir.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("define ") {
            if let Some(at) = rest.find('@') {
                let after_at = &rest[at + 1..];
                let end = after_at
                    .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '$')))
                    .unwrap_or(after_at.len());
                let sym = after_at[..end].to_owned();
                let sig = line.split('{').next().unwrap_or(line).trim().to_owned();
                current = Some(LlvmSliceSummary {
                    symbol: sym,
                    signature: sig,
                    line_count: 1,
                    trap_calls: 0,
                    drop_calls: 0,
                    fast_math_flags: 0,
                    has_fp_contract: false,
                    has_nsw_nuw: 0,
                });
            }
            continue;
        }
        if let Some(ref mut cur) = current {
            cur.line_count += 1;
            if line.contains("@__slime_trap") || line.contains("@llvm.trap") {
                cur.trap_calls += 1;
            }
            if line.contains("slime_drop") || line.contains("__drop_") {
                cur.drop_calls += 1;
            }
            cur.fast_math_flags +=
                line_has_fp_flag(line, &["fast", "nnan", "ninf", "nsz", "arcp", "reassoc", "afn"]);
            if line_has_fp_flag(line, &["contract"]) > 0
                || line.contains("@llvm.fma.")
                || line.contains("@llvm.fmuladd.")
            {
                cur.has_fp_contract = true;
            }
            cur.has_nsw_nuw += line
                .split(|c: char| c.is_ascii_whitespace() || matches!(c, ',' | '(' | ')'))
                .filter(|tok| *tok == "nsw" || *tok == "nuw")
                .count();
            if line == "}" {
                let finished = current.take();
                if let Some(s) = finished {
                    map.insert(s.symbol.clone(), s);
                }
            }
        }
    }
    map
}

/// Checks contract and flag preservation invariants between baseline and optimized
/// LLVM IR slices handed to LLVM (plus strict `@fast_math` opt-in enforcement).
pub fn check_llvm_slice_pair(
    baseline_label: &str,
    baseline_ir: &str,
    optimized_label: &str,
    optimized_ir: &str,
    allowed_fast_math: &[&str],
) -> LlvmSliceReport {
    let base = summarize_llvm_slices(baseline_ir);
    let opt = summarize_llvm_slices(optimized_ir);
    let mut violations = Vec::new();
    let mut checked = 0usize;

    for (sym, bs) in &base {
        let Some(os) = opt.get(sym) else {
            // Cold-outlined or specialized helpers may differ, but exported/user fns must match.
            if !sym.starts_with("__slime_") {
                violations.push(LlvmSliceViolation {
                    symbol: sym.clone(),
                    detail: format!("function `{sym}` present in {baseline_label} but missing from {optimized_label}"),
                });
            }
            continue;
        };
        checked += 1;
        let base_ret = normalize_sig_header(&bs.signature);
        let opt_ret = normalize_sig_header(&os.signature);
        if base_ret != opt_ret {
            violations.push(LlvmSliceViolation {
                symbol: sym.clone(),
                detail: format!("ABI signature drift: `{base_ret}` vs `{opt_ret}`"),
            });
        }
        let fast_ok = allowed_fast_math.contains(&sym.as_str());
        if !fast_ok && os.fast_math_flags > bs.fast_math_flags {
            violations.push(LlvmSliceViolation {
                symbol: sym.clone(),
                detail: format!(
                    "unauthorized fast-math flags introduced ({} -> {})",
                    bs.fast_math_flags, os.fast_math_flags
                ),
            });
        }
        if !fast_ok && os.has_fp_contract && !bs.has_fp_contract {
            violations.push(LlvmSliceViolation {
                symbol: sym.clone(),
                detail: "unauthorized floating-point contraction or fma intrinsic introduced".into(),
            });
        }
        if os.drop_calls < bs.drop_calls {
            violations.push(LlvmSliceViolation {
                symbol: sym.clone(),
                detail: format!("drop calls decreased ({} -> {})", bs.drop_calls, os.drop_calls),
            });
        }
        if os.trap_calls < bs.trap_calls {
            violations.push(LlvmSliceViolation {
                symbol: sym.clone(),
                detail: format!("trap calls decreased ({} -> {})", bs.trap_calls, os.trap_calls),
            });
        }
        if os.has_nsw_nuw != bs.has_nsw_nuw {
            violations.push(LlvmSliceViolation {
                symbol: sym.clone(),
                detail: format!("nsw/nuw count drifted ({} -> {})", bs.has_nsw_nuw, os.has_nsw_nuw),
            });
        }
    }

    LlvmSliceReport {
        baseline_label: baseline_label.to_owned(),
        optimized_label: optimized_label.to_owned(),
        slices_checked: checked,
        violations,
        notes: vec![
            "Contract and flag scanner only (ABI, FP flags/fma intrinsics, drop/trap calls, nsw/nuw) on IR slices before clang passes; does not prove arbitrary body equivalence.".into(),
            "For full LLVM-IR-to-machine-code equivalence validation (e.g. Alive2), run a nightly Linux x86-64 job when Alive2/Z3 are provisioned.".into(),
        ],
    }
}

fn normalize_sig_header(sig: &str) -> String {
    // Strip non-ABI LLVM optimization hints/attributes after the closing `)`
    // (such as `inlinehint`, `nounwind`, `cold`, `optsize`, `minsize`, `#0`)
    // while preserving the exact return type, symbol name, and parameter list.
    let before_hash = sig.split('#').next().unwrap_or(sig);
    let head = if let Some(close) = before_hash.rfind(')') {
        &before_hash[..=close]
    } else {
        before_hash
    };
    head.replace("local_unnamed_addr ", "")
        .replace("dso_local ", "")
        .replace("internal ", "")
        .trim()
        .to_owned()
}
