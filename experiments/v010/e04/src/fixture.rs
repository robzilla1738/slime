//! Deterministic 95,000-line program used by the E04 edit-cache experiment.
//!
//! Ten lines at the top define the connected graph (`base`, `price`, `limit`,
//! `identity`, `quote`, `entry`, two unused declarations and two tests). The
//! remaining lines are 9,499 ten-line functions. Every function body makes a
//! call, so `slime check --watch`'s closed-leaf path declines a body edit and
//! falls back to a full check, matching the reported starting point.

use std::collections::{HashMap, HashSet};

/// Line count required by the order.
pub const TARGET_LINES: usize = 95_000;
/// Number of ten-line rule functions in the target program.
pub const RULE_COUNT: usize = (TARGET_LINES - 10) / 10;

/// Mutable description of the generated program.
#[derive(Clone, Debug, Default)]
pub struct Model {
    /// Constant passed to `base` by `price`.
    pub price: u32,
    /// Whether `quote` takes an extra `fee` parameter (with its caller updated).
    pub quote_fee: bool,
    /// Per-rule multiplier overrides (rule index -> multiplier).
    pub multipliers: HashMap<usize, u32>,
    /// Per-rule extra parameter flags.
    pub extra_params: HashSet<usize>,
    /// Rule index whose body currently contains a type error.
    pub broken: Option<usize>,
}

impl Model {
    /// Initial valid program state.
    pub fn baseline() -> Self {
        Self {
            price: 7,
            quote_fee: false,
            multipliers: HashMap::new(),
            extra_params: HashSet::new(),
            broken: None,
        }
    }

    /// Render the full source text.
    pub fn render(&self) -> String {
        let mut out = String::with_capacity(TARGET_LINES * 19);
        out.push_str("fn base(x: i32) -> i32 { x }\n");
        out.push_str(&format!("fn price() -> i32 {{ base({}) }}\n", self.price));
        out.push_str("fn limit() -> i32 { 100 }\n");
        out.push_str("fn identity<T>(x: T) -> T { x }\n");
        if self.quote_fee {
            out.push_str("pub fn quote(x: i32, fee: i32) -> i32 { identity(x) + price() + fee }\n");
            out.push_str("fn entry() -> i32 { quote(rule_00000(3), 1) }\n");
        } else {
            out.push_str("pub fn quote(x: i32) -> i32 { identity(x) + price() }\n");
            out.push_str("fn entry() -> i32 { quote(rule_00000(3)) }\n");
        }
        out.push_str("fn draw() {}\n");
        out.push_str("fn retired() -> bool { false }\n");
        out.push_str("test \"orders\" { assert entry() > 0 }\n");
        out.push_str("test \"limits\" { assert limit() > 0 }\n");
        for i in 0..RULE_COUNT {
            let mult = self
                .multipliers
                .get(&i)
                .copied()
                .unwrap_or((i % 9 + 1) as u32);
            let extra_decl = if self.extra_params.contains(&i) {
                ", extra: i32"
            } else {
                ""
            };
            let extra_use = if self.extra_params.contains(&i) {
                " + extra"
            } else {
                ""
            };
            let cost_expr = if self.broken == Some(i) {
                format!("base(units) * {mult}{extra_use} + true")
            } else {
                format!("base(units) * {mult}{extra_use}")
            };
            out.push_str(&format!(
                "fn rule_{i:05}(units: i32{extra_decl}) -> i32 {{\n    let cost = {cost_expr}\n    let adjusted = cost + 10\n    let discount = if adjusted > 500 {{\n        20\n    }} else {{\n        0\n    }}\n    adjusted - discount\n}}\n"
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_is_exactly_95000_lines_and_valid() {
        let model = Model::baseline();
        let text = model.render();
        assert_eq!(text.lines().count(), TARGET_LINES);
        assert!(text.contains("fn price() -> i32 { base(7) }"));
        assert!(text.contains("fn rule_09498(units: i32) -> i32 {"));
        let parsed = slime_syntax::parse_with_edition(
            slime_diagnostics::FileId(0),
            &text,
            slime_syntax::Edition::V05,
        );
        assert!(!parsed.diagnostics.has_errors());
        let hir = slime_hir::lower_module_for_target(
            slime_hir::ModuleId(0),
            &parsed.module,
            slime_hir::PointerWidth::W64,
        );
        assert!(!hir.diagnostics.has_errors());
        let check = slime_check::check_module_for_target(&hir, slime_check::PointerWidth::W64);
        assert!(!check.diagnostics.has_errors());
    }
}
