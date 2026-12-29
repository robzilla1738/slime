//! Program model, oracle expectations and the feature inventory aligned with H04.

/// One independently generated top-level program section.
///
/// Sections are the unit the shrinker removes or keeps. Every positive section
/// owns its definitions and exposes one zero-argument oracle probe function.
#[derive(Clone, Debug)]
pub struct Section {
    /// Stable lower-case identifier used in oracle output lines.
    pub name: String,
    /// H04 feature keys exercised by this section.
    pub features: Vec<&'static str>,
    /// Self-contained top-level Slime items (no trailing main or probe wrapper).
    pub items: String,
    /// How this section affects the program oracle.
    pub kind: SectionKind,
}

/// How one section contributes to the whole-program oracle.
#[derive(Clone, Debug)]
pub enum SectionKind {
    /// A positive feature probe returning an exact integer value.
    Value {
        /// Name of the zero-argument function in `items` returning `i64`.
        function: String,
        /// Expected return value computed independently by the Rust oracle.
        value: i64,
    },
    /// A section containing exactly one planted ownership or type error.
    Reject {
        /// Diagnostic code expected from `slime check`.
        code: &'static str,
        /// 1-based line within `items` where the offending expression sits.
        line_in_items: u32,
        /// Substring on the offending line, used to verify line mapping after shrinking.
        marker: &'static str,
    },
    /// A section whose called function intentionally traps with a known trap code.
    Trap {
        /// Name of the zero-argument function invoked by main.
        function: String,
        /// Standardized trap name expected from every runtime backend (`BOUNDS`, `DIV_ZERO`, ...).
        code: &'static str,
    },
}

/// Top-level program shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramMode {
    /// Positive typed program with exact stdout and exported probe value.
    Positive,
    /// Invalid program whose sole planted ownership error must be refused.
    Reject,
    /// Valid program whose planned runtime trap must match on every backend.
    Trap,
}

/// Expected result for a generated program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Oracle {
    /// Positive program: exact line-oriented stdout and exported probe result.
    Output {
        /// Exact stdout expected, including final newline.
        stdout: String,
        /// Expected return value of the exported `probe` function.
        probe: i64,
    },
    /// Rejected program: `slime check` must fail with this code at this line.
    Reject {
        /// Expected diagnostic code.
        code: &'static str,
        /// 1-based absolute line in the rendered source.
        line: u32,
    },
    /// Trapping program: every runtime backend must report this trap.
    Trap {
        /// Expected trap code name.
        code: &'static str,
    },
}

/// Random constant used to fold probe values into one exported checksum.
const FOLD_SEED: i64 = 0x2545_f491_4f6c_dd1d_u64 as i64;
/// Multiplicative constant in the independent checksum fold.
const FOLD_MUL: i64 = 0x5851_f42d_4c95_7f2d_u64 as i64;
/// Per-section weight in the independent checksum fold.
const SECTION_WEIGHT: i64 = 0x9e37_79b9_7f4a_7c15_u64 as i64;

/// Folds section values in source order into the exported probe result.
pub fn fold_values(values: &[i64]) -> i64 {
    let mut acc = FOLD_SEED;
    for &value in values {
        acc = acc.wrapping_mul(FOLD_MUL);
        acc = acc.wrapping_add(value.wrapping_mul(SECTION_WEIGHT));
    }
    acc
}

/// Rendered whole program plus everything the runner needs to judge it.
#[derive(Clone, Debug)]
pub struct Program {
    /// Agent-side identifier.
    pub id: u64,
    /// Seed that produced this program.
    pub seed: u64,
    /// Program mode.
    pub mode: ProgramMode,
    /// Sections that can be shrunk while preserving the oracles.
    pub sections: Vec<Section>,
    /// Rendered Slime source.
    pub source: String,
    /// Independent oracle expectation.
    pub oracle: Oracle,
    /// All H04 feature keys reached by this program.
    pub features: Vec<&'static str>,
}

impl Program {
    /// Returns a copy with source/oracle recomputed from `sections`.
    pub fn with_sections(&self, sections: Vec<Section>) -> Result<Self, String> {
        render_program(self.id, self.seed, sections)
    }
}

/// Renders sections into a whole program with a freshly computed oracle.
pub fn render_program(id: u64, seed: u64, sections: Vec<Section>) -> Result<Program, String> {
    let mode = if sections
        .iter()
        .any(|s| matches!(s.kind, SectionKind::Reject { .. }))
    {
        ProgramMode::Reject
    } else if sections
        .iter()
        .any(|s| matches!(s.kind, SectionKind::Trap { .. }))
    {
        ProgramMode::Trap
    } else {
        ProgramMode::Positive
    };
    let mut source = String::new();
    source.push_str(&format!(
        "// Generated by slime-fuzz id={id} seed={seed} mode={mode:?}\n"
    ));
    // Keep a stable mapping from section start line to first line of items.
    let mut reject_expect = None;
    let mut section_lines: Vec<usize> = Vec::new();
    for section in &sections {
        source.push_str(&format!("// section {}\n", section.name));
        section_lines.push(source.lines().count() + 1);
        source.push_str(&section.items);
        if !section.items.ends_with('\n') {
            source.push('\n');
        }
        if let SectionKind::Reject {
            code,
            line_in_items,
            marker,
        } = &section.kind
        {
            let abs_line = (section_lines.last().copied().unwrap_or(1) as u32) + line_in_items - 1;
            if let Some(line_text) = source.lines().nth(abs_line as usize - 1) {
                if !line_text.contains(marker) {
                    return Err(format!(
                        "reject marker `{marker}` not on line {abs_line}: `{line_text}`"
                    ));
                }
            } else {
                return Err(format!("reject line {abs_line} out of range"));
            }
            reject_expect = Some((*code, abs_line));
        }
    }

    let mut features: Vec<&'static str> = Vec::new();
    for section in &sections {
        for &f in &section.features {
            if !features.contains(&f) {
                features.push(f);
            }
        }
    }

    match mode {
        ProgramMode::Positive => {
            let values: Vec<(&str, &str, i64)> = sections
                .iter()
                .filter_map(|s| match &s.kind {
                    SectionKind::Value { function, value } => {
                        Some((s.name.as_str(), function.as_str(), *value))
                    }
                    _ => None,
                })
                .collect();
            if values.is_empty() {
                return Err("positive program needs at least one value section".into());
            }
            source.push_str("\nfn main() {\n");
            for (name, function, _) in &values {
                source.push_str(&format!("    let {function}_v = {function}()\n"));
                source.push_str(&format!("    println(\"{name}={{{function}_v}}\")\n"));
            }
            source.push_str("}\n\n");
            source.push_str("@export(\"probe\")\npub fn probe() -> i64 {\n");
            for (_, function, _) in &values {
                source.push_str(&format!("    let {function}_v = {function}()\n"));
            }
            source.push_str(&format!("    let mut acc: i64 = {FOLD_SEED}i64\n"));
            for (_, function, _) in &values {
                source.push_str(&format!(
                    "    acc = acc.wrapping_mul({FOLD_MUL}i64).wrapping_add({function}_v.wrapping_mul({SECTION_WEIGHT}i64))\n"
                ));
            }
            source.push_str("    acc\n}\n");
            let mut stdout = String::new();
            for (name, _, value) in &values {
                stdout.push_str(&format!("{name}={value}\n"));
            }
            let expected_values: Vec<i64> = values.iter().map(|(_, _, v)| *v).collect();
            Ok(Program {
                id,
                seed,
                mode,
                sections,
                source,
                oracle: Oracle::Output {
                    stdout,
                    probe: fold_values(&expected_values),
                },
                features,
            })
        }
        ProgramMode::Reject => {
            let (code, line) = reject_expect.ok_or("reject program missing reject section")?;
            source.push_str("\nfn main() {\n    println(\"unreachable\")\n}\n");
            Ok(Program {
                id,
                seed,
                mode,
                sections,
                source,
                oracle: Oracle::Reject { code, line },
                features,
            })
        }
        ProgramMode::Trap => {
            let Some(trap) = sections.iter().find_map(|s| match &s.kind {
                SectionKind::Trap { function, code } => Some((function.clone(), *code)),
                _ => None,
            }) else {
                return Err("trap program missing trap section".into());
            };
            source.push_str(&format!("\nfn main() {{\n    let _ = {}()\n}}\n", trap.0));
            Ok(Program {
                id,
                seed,
                mode,
                sections,
                source,
                oracle: Oracle::Trap { code: trap.1 },
                features,
            })
        }
    }
}

/// One row of the H04-facing feature inventory this generator guarantees to reach.
#[derive(Clone, Copy, Debug)]
pub struct FeatureRow {
    /// Stable key used in section descriptors and coverage reports.
    pub key: &'static str,
    /// Major category matching the H07 brief / H04 open feature family.
    pub family: &'static str,
    /// What the generated section demonstrates.
    pub description: &'static str,
}

/// Feature inventory. H04 owns the canonical table; until `conformance/` lands,
/// this list mirrors every named family and documented operation cluster in the
/// specification and is the coverage contract checked by the generator tests.
pub const FEATURE_TABLE: &[FeatureRow] = &[
    FeatureRow {
        key: "own.copy_struct",
        family: "ownership",
        description: "@copy struct value semantics and field mutation",
    },
    FeatureRow {
        key: "own.move_string",
        family: "ownership",
        description: "String move transfers ownership",
    },
    FeatureRow {
        key: "own.take_param",
        family: "ownership",
        description: "take parameter consumes an owned String",
    },
    FeatureRow {
        key: "own.return_owned",
        family: "ownership",
        description: "function returns a freshly owned String",
    },
    FeatureRow {
        key: "own.clone_derive",
        family: "ownership",
        description: "@derive(Clone, PartialEq) deep clone and equality",
    },
    FeatureRow {
        key: "own.mut_inout",
        family: "ownership",
        description: "mut parameter writes caller storage",
    },
    FeatureRow {
        key: "own.linear_consume",
        family: "ownership",
        description: "@linear resource consumed by take self method",
    },
    FeatureRow {
        key: "own.last_use",
        family: "ownership",
        description: "owner mutated after last use of borrowed view",
    },
    FeatureRow {
        key: "view.str_return",
        family: "views",
        description: "returned str view with from source contract",
    },
    FeatureRow {
        key: "view.slice",
        family: "views",
        description: "shared [T] slice view and indexing",
    },
    FeatureRow {
        key: "view.mut_slice",
        family: "views",
        description: "exclusive mut [T] slice writes through",
    },
    FeatureRow {
        key: "view.field_loan",
        family: "views",
        description: "borrow one struct field while mutating sibling",
    },
    FeatureRow {
        key: "view.struct_span",
        family: "views",
        description: "view struct with str and StrSpan offset/slice",
    },
    FeatureRow {
        key: "view.owned_parse",
        family: "views",
        description: "Owned.parse freezes view struct backing buffer",
    },
    FeatureRow {
        key: "view.vec_place",
        family: "views",
        description: "Vec non-Copy place index get_mut and structural update",
    },
    FeatureRow {
        key: "closure.non_capture",
        family: "closures",
        description: "non-capturing closure variable called directly",
    },
    FeatureRow {
        key: "closure.imm_capture",
        family: "closures",
        description: "immutable Copy capture snapshots at creation",
    },
    FeatureRow {
        key: "closure.mut_capture",
        family: "closures",
        description: "mutable capture called repeatedly and observed",
    },
    FeatureRow {
        key: "closure.nested",
        family: "closures",
        description: "nested closure capturing outer local",
    },
    FeatureRow {
        key: "closure.hof",
        family: "closures",
        description: "closure passed to fn callback and sort_by/retain_mut",
    },
    FeatureRow {
        key: "closure.stored_fn",
        family: "closures",
        description: "returned Fn and FnMut closure values",
    },
    FeatureRow {
        key: "generic.fn",
        family: "generics",
        description: "generic function specialized at two types",
    },
    FeatureRow {
        key: "generic.struct",
        family: "generics",
        description: "generic struct pair with methods",
    },
    FeatureRow {
        key: "generic.enum",
        family: "generics",
        description: "Option/Result pattern matching and ? propagation",
    },
    FeatureRow {
        key: "generic.const",
        family: "generics",
        description: "const generic array wrapper",
    },
    FeatureRow {
        key: "trait.method",
        family: "traits",
        description: "trait self method implemented for struct",
    },
    FeatureRow {
        key: "trait.generic_bound",
        family: "traits",
        description: "generic function bounded by trait",
    },
    FeatureRow {
        key: "trait.dyn",
        family: "traits",
        description: "borrowed dyn Trait dispatch",
    },
    FeatureRow {
        key: "trait.box_dyn",
        family: "traits",
        description: "Box<dyn Trait> owned dynamic dispatch",
    },
    FeatureRow {
        key: "shared.clone",
        family: "ownership",
        description: "acyclic Shared<T> clone and shared read",
    },
    FeatureRow {
        key: "coll.vec",
        family: "collections",
        description: "Vec push pop remove swap_remove sort_by retain_mut",
    },
    FeatureRow {
        key: "coll.vec_view",
        family: "collections",
        description: "Vec get/get_mut/find/first/last/split_at",
    },
    FeatureRow {
        key: "coll.map",
        family: "collections",
        description: "Map insert overwrite remove entry iteration order",
    },
    FeatureRow {
        key: "coll.map_text",
        family: "collections",
        description: "Map<String, _> zero-alloc str lookup",
    },
    FeatureRow {
        key: "coll.set",
        family: "collections",
        description: "Set insert contains remove and iteration",
    },
    FeatureRow {
        key: "coll.array",
        family: "collections",
        description: "fixed array indexing, fill and slice copy",
    },
    FeatureRow {
        key: "coll.range",
        family: "collections",
        description: "Range loops with rev and step_by",
    },
    FeatureRow {
        key: "coll.table",
        family: "collections",
        description: "generational table insert get_mut remove retain_mut",
    },
    FeatureRow {
        key: "coll.columns",
        family: "collections",
        description: "columns push project retain_mut into_table",
    },
    FeatureRow {
        key: "text.from_push",
        family: "text",
        description: "String.from, push_str, push and len",
    },
    FeatureRow {
        key: "text.interp",
        family: "text",
        description: "edition 0.5 interpolation with format specs",
    },
    FeatureRow {
        key: "text.split_chars",
        family: "text",
        description: "split, split_once, chars, bytes iteration",
    },
    FeatureRow {
        key: "text.trim_replace",
        family: "text",
        description: "trim, replace, starts_with, contains, find",
    },
    FeatureRow {
        key: "text.utf8",
        family: "text",
        description: "multibyte UTF-8 byte view and valid slicing",
    },
    FeatureRow {
        key: "text.parse",
        family: "text",
        description: "str.parse.<i32> Result and format length",
    },
    FeatureRow {
        key: "text.escape_raw",
        family: "text",
        description: "string escapes \\t \\n \\x \\u and raw string literals",
    },
    FeatureRow {
        key: "task.spawn_atomic",
        family: "tasks",
        description: "tasks spawn join with AtomicU64/AtomicBool",
    },
    FeatureRow {
        key: "task.channel",
        family: "tasks",
        description: "bounded Chan FIFO send recv close",
    },
    FeatureRow {
        key: "task.par_for",
        family: "tasks",
        description: "par for reduction over range and slice",
    },
    FeatureRow {
        key: "task.lock",
        family: "tasks",
        description: "Lock.with exclusive closure",
    },
    FeatureRow {
        key: "effect.clock",
        family: "effects",
        description: "Clock capability under with Clock.Fixed",
    },
    FeatureRow {
        key: "effect.nested",
        family: "effects",
        description: "nested fixed clock scopes restore outer provider",
    },
    FeatureRow {
        key: "const.arithmetic",
        family: "numbers",
        description: "top-level const integer expressions evaluated by HIR",
    },
    FeatureRow {
        key: "ops.binary",
        family: "numbers",
        description: "all source binary operators + - * / % & | ^ << >> comparisons && ||",
    },
    FeatureRow {
        key: "ops.precedence",
        family: "numbers",
        description: "unparenthesized expressions across operator precedence levels",
    },
    FeatureRow {
        key: "num.ints",
        family: "numbers",
        description: "typed i32/i64/u32/u64 arithmetic and locals",
    },
    FeatureRow {
        key: "num.typed_ops",
        family: "numbers",
        description: "deterministic typed wrapping/saturating/bit/float/compare ops on every width",
    },
    FeatureRow {
        key: "num.vector_ops",
        family: "numbers",
        description: "vector add/sub/mul/scale/dot/cross on vec3",
    },
    FeatureRow {
        key: "num.wrap_sat",
        family: "numbers",
        description: "wrapping and saturating arithmetic methods",
    },
    FeatureRow {
        key: "num.checked",
        family: "numbers",
        description: "checked_* Option results and match",
    },
    FeatureRow {
        key: "num.bits",
        family: "numbers",
        description: "count_ones, leading/trailing zeros, rotate, shifts",
    },
    FeatureRow {
        key: "num.convert",
        family: "numbers",
        description: "integer conversions wrapping/saturating/try_from",
    },
    FeatureRow {
        key: "num.float_bits",
        family: "numbers",
        description: "f32/f64 from_bits/to_bits round trip and ops",
    },
    FeatureRow {
        key: "num.float_round",
        family: "numbers",
        description: "round, fract, clamp, div_rn on exact values",
    },
    FeatureRow {
        key: "num.vectors",
        family: "numbers",
        description: "vec2/vec3 math dot len cross swizzle",
    },
    FeatureRow {
        key: "gpu.pointwise",
        family: "gpu",
        description: "@cpu_gpu pointwise map exercised on CPU and GPU oracle",
    },
    FeatureRow {
        key: "gpu.compute",
        family: "gpu",
        description: "@gpu(compute) kernel with storage binding exercised by GPU oracle",
    },
    FeatureRow {
        key: "trap.planned_bounds",
        family: "traps",
        description: "planned BOUNDS trap via slice index",
    },
    FeatureRow {
        key: "reject.move_after_move",
        family: "ownership_reject",
        description: "planted E0407 use after move",
    },
    FeatureRow {
        key: "reject.mutate_borrowed",
        family: "ownership_reject",
        description: "planted E0404 mutate while view live",
    },
    FeatureRow {
        key: "reject.missing_mut",
        family: "ownership_reject",
        description: "planted E0405 write through immutable binding",
    },
    FeatureRow {
        key: "reject.view_escape",
        family: "ownership_reject",
        description: "planted E0409 returning local view",
    },
    FeatureRow {
        key: "reject.mutate_in_loop",
        family: "ownership_reject",
        description: "planted E0403 structural mutation during iteration",
    },
    FeatureRow {
        key: "reject.task_borrow",
        family: "ownership_reject",
        description: "planted E0421 mutate while task borrow lives",
    },
    FeatureRow {
        key: "reject.linear_drop",
        family: "ownership_reject",
        description: "planted E_LINEAR_UNCONSUMED discard linear resource",
    },
    FeatureRow {
        key: "reject.duplicate_mut",
        family: "ownership_reject",
        description: "planted E0404 overlapping mutable arguments",
    },
];

/// Returns all feature keys in `FEATURE_TABLE`.
pub fn all_feature_keys() -> Vec<&'static str> {
    FEATURE_TABLE.iter().map(|f| f.key).collect()
}

/// Formatting helper for a compact report of missing features.
pub fn missing_features(covered: &[&'static str]) -> Vec<&'static str> {
    FEATURE_TABLE
        .iter()
        .map(|f| f.key)
        .filter(|k| !covered.contains(k))
        .collect()
}
