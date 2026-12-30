//! Canonical H04 feature rows and source-based coverage verification.

use crate::model::ExpectedDiagnostic;

/// One canonical H04 feature row with markers that must literally appear in emitted source.
#[derive(Clone, Copy, Debug)]
pub struct FeatureRow {
    /// Canonical row id from `conformance/table.toml`.
    pub key: &'static str,
    /// Feature family prefix used in reports.
    pub family: &'static str,
    /// Accurate description of what emitted generated source demonstrates.
    pub description: &'static str,
    /// Literal source substrings that must all appear in generated program text.
    pub markers: &'static [&'static str],
    /// Expected refusal diagnostic code for negative feature rows.
    pub refusal_code: Option<&'static str>,
}

/// Canonical H04 feature inventory, in table order.
pub const FEATURE_TABLE: &[FeatureRow] = &[
    FeatureRow {
        key: "feature.lex_comments_whitespace",
        family: "lex",
        description: "Comments and whitespace separate tokens.",
        markers: &[
            "// line comment for the generated language probe",
            "/* block /* nested */ comment */",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.lex_identifiers_keywords",
        family: "lex",
        description: "Identifiers and control-flow keywords parse.",
        markers: &["while i < n", "match c {"],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.lex_integer_literals",
        family: "lex",
        description: "Decimal, hex, octal, binary, underscores and suffixes.",
        markers: &[
            "1_000i32",
            "0xFfu32",
            "0o77u32",
            "0b1010u32",
            "9_000_000_000i64",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.lex_float_literals",
        family: "lex",
        description: "Float literals with exponents and suffixes.",
        markers: &["1.5f32", "2.5e2f64", "1e3f32"],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.lex_string_char_bool",
        family: "lex",
        description: "Escaped and raw strings, Unicode chars and bools.",
        markers: &[
            "let raw = r#\"a\\b\"#",
            "'\\u{1f600}'",
            "\"a\\nb\"",
            "true && !false",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.lex_operators_precedence",
        family: "lex",
        description: "Arithmetic, bitwise, logical, range and comparison precedence.",
        markers: &[
            "let mixed_mul = 2i32 + 3i32 * 4i32",
            "let mixed_shift = 24i32 >> 1u32 + 2u32",
            "let mixed_bor = 9i32 | 2i32 ^ 3i32",
            "let mixed_range = if (0i32..=2i32) == (0i32..=2i32)",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.lex_optional_semicolons",
        family: "lex",
        description: "Newline-terminated statements and leading-dot chains.",
        markers: &["let s = xs\n        .len()\n        .to_i32()"],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.grammar_items",
        family: "grammar",
        description: "Core item declarations and type aliases.",
        markers: &[
            "enum LexChoice",
            "trait LexNamed",
            "impl LexNamed for LexPair",
            "pub type LexCount = i32",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.grammar_modules_aliases",
        family: "grammar",
        description: "Inline modules and use aliases preserve type identity.",
        markers: &[
            "use std.sim.{SimClock, SimSeed}",
            "mod LexMod { pub const LEX_K: i32 = 3i32 }",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.types_scalars_math",
        family: "types",
        description: "Integer and float scalars, vector math and rounding.",
        markers: &[
            "let a = vec3(",
            "mat4.identity()",
            ".round()",
            ".fract()",
            "let i8v: i8 = -8i8",
            "let u16v: u16 = 12u16",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.types_elementary_math",
        family: "types",
        description: "CORE-MATH elementary functions and explicit division.",
        markers: &[
            "sqrt(9.0f32)",
            "abs(-3.0f32)",
            "floor(1.9f32)",
            "ceil(1.1f32)",
            "pow(2.0f32, 3.0f32)",
            "exp2(3.0f32)",
            "log2(8.0f32)",
            "sign(-2.0f32)",
            "sin(0.0f32)",
            "cos(0.0f32)",
            "tan(0.0f32)",
            "asin(0.0f32)",
            "acos(1.0f32)",
            "atan(0.0f32)",
            "atan2(0.0f32, 1.0f32)",
            "div_rn(",
            "min(2.0f32, 3.0f32)",
            "max(2.0f32, 3.0f32)",
            "hypot(",
            "lerp(",
            "distance(",
            "normalize(",
            "exp(0.0f32)",
            "log(1.0f32)",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.types_compound",
        family: "types",
        description: "Built-in compound and verification types.",
        markers: &[
            "let opt: Option<i32> = None",
            "let xs = [1i32, -2i32, 3i32]",
            "let tup = (true, 7i32)",
            "for i in (0i32..=4i32).rev()",
            "match gen_none()",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.types_collections",
        family: "types",
        description: "Owned collection and SoA containers.",
        markers: &[
            "Vec.new()",
            "Map.new()",
            "Set.new()",
            "table.<TblRow>",
            "columns.<ColRow>",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.numeric_conversions_checked",
        family: "numeric",
        description: "Explicit conversions, bit helpers and checked alternatives.",
        markers: &[
            ".wrapping_to_u8()",
            ".saturating_to_u8()",
            "u8.try_from(255u32)",
            "i16.try_from(40000i32)",
            ".checked_add(",
            ".checked_sub(",
            ".checked_mul(",
            ".checked_div(",
            ".checked_rem(",
            ".wrapping_add(",
            ".saturating_add(",
            "f32.from_bits(",
            ".to_bits()",
            ".count_ones()",
            ".rotate_left(",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.numeric_pointer_width",
        family: "numeric",
        description: "usize/isize follow target pointer width.",
        markers: &[
            "let usz: usize = 7usize",
            "let isz: isize = -3isize",
            "let usz64 = usz.to_u64()",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.generics_traits",
        family: "generics",
        description: "Generic functions, impls, supertraits and trait-bounded calls.",
        markers: &[
            "fn gen_identity<T>",
            "struct GenPair<T>",
            "trait Price {",
            "trait TrSpecial: Price",
            "impl TrSpecial for TrItem",
            "fn gen_pick<T: Copy>",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.generics_dyn_shared",
        family: "generics",
        description: "Dynamic dispatch, acyclic shared values and closures.",
        markers: &[
            "dyn Price",
            "Box<dyn Price>",
            "Shared.new(",
            "let double = |x: i32|",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.generics_comptime",
        family: "generics",
        description: "Comptime field iteration and projected reads.",
        markers: &["comptime for f in CtPair.fields", "s += p.(f)"],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.text_print_format",
        family: "text",
        description: "Universal printing and string formatting.",
        markers: &[
            "print(\"a\")",
            "print(1i32)",
            "println(\"\")",
            "println(true)",
            "println(vec2(1.0f32, 2.0f32))",
            "fmt_into(mut buf, \"x={x}\")",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.text_fmt_into_noalloc",
        family: "text",
        description: "Zero-allocation formatting into a caller buffer.",
        markers: &["@no_alloc\nfn na_fmt", "fmt_into(mut buf, \"{x}\")"],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.text_utf8_methods",
        family: "text",
        description: "Search, split, trim, replace, chars/bytes and parse.",
        markers: &[
            "starts_with(",
            "ends_with(",
            "contains(",
            "find(",
            ".split(",
            "split_once(",
            ".trim()",
            ".replace(",
            ".chars()",
            ".bytes()",
            ".lines()",
            ".parse.<i32>()",
            ".to_string()",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.match_error_refinements",
        family: "match",
        description: "Pattern matching, error propagation and checked refinements.",
        markers: &[
            "where self >= 0.0 = 1.0",
            "match s.parse.<i32>()",
            "lex_parse(s)?",
            "let opt: Option<i32> = None",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.ownership_move_copy",
        family: "ownership",
        description: "Copy structs remain usable; owners move.",
        markers: &["@copy\nstruct OwnCPair", "let moved = raw", "let q = p"],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.ownership_clone_derive",
        family: "ownership",
        description: "Derived cloning and structural comparison.",
        markers: &[
            "@derive(Clone, PartialEq)",
            "let mut cloned = bundle.clone()",
            "bundle == cloned",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.ownership_parameter_modes",
        family: "ownership",
        description: "Call sites match declared parameter passing modes.",
        markers: &[
            "take s: String",
            "fn own_bump(mut t: OwnThing)",
            "own_bump(mut thing)",
            "own_take_text(take moved)",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.ownership_returned_views",
        family: "ownership",
        description: "Lifetime-free views borrow from named sources.",
        markers: &[
            "fn view_label(s: String) -> str from s",
            "fn view_read(s: String) -> str from s",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.ownership_view_spans",
        family: "ownership",
        description: "Borrowed aggregates, spans and owned views.",
        markers: &[
            "view struct ViewTok",
            "Owned.parse(raw, |src| view_split(src))",
            ".span_of(",
            "StrSpan",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.ownership_view_struct_field",
        family: "ownership",
        description: "Replacing a view field retires the previous loan.",
        markers: &[
            "view struct ExLabels",
            "labels.first = next.as_str()",
            "old.clear()",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.ownership_reassign_slice",
        family: "ownership",
        description: "Slice bindings switch lenders safely.",
        markers: &[
            "let mut window = first.as_slice()",
            "window = second[1usize..3usize]",
            "let mut w = data.as_mut_slice()",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.ownership_vec_place_index",
        family: "ownership",
        description: "Borrowing non-Copy Vec places, place updates and resizing after last use.",
        markers: &[
            "items.get(0usize)",
            "items.get_mut(1usize)",
            "items[0usize].qty += 3i32",
            "items.push(ViewItem",
            "let final_len = items.len().to_i32()",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.ownership_raii_nested",
        family: "ownership",
        description: "Nested owned containers release their storage.",
        markers: &[
            "let mut rows: Vec<Vec<u32>> = Vec.with_capacity(2usize)",
            "rows[0usize][0usize]",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.ownership_scoped_mut",
        family: "ownership",
        description: "Disjoint mutable borrows and scoped captures.",
        markers: &[
            "fn ex_bump_a(mut t: ExTwo)",
            "fn ex_call_disjoint(mut x: i32, mut y: i32)",
            "ex_call_disjoint(mut n1, mut n2)",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.tasks_borrow_until_join",
        family: "tasks",
        description: "Scoped task borrows end at join.",
        markers: &[
            "spawn { let _ = total.fetch_add(nums[0usize].to_u64()) }",
            "nums_arr.fill(0)",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.tasks_generic_transfer",
        family: "tasks",
        description: "Generic senders satisfy transfer bounds.",
        markers: &[
            "fn ex_publish<T>(ch: Chan<T>, x: T)",
            "fn ex_relay<U>(ch: Chan<U>",
            "ex_relay(ch, ",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.tasks_generic_callbacks",
        family: "tasks",
        description: "Function pointers and closures as generic callbacks.",
        markers: &[
            "fn ex_apply<T>(f: fn(Chan<T>, T) -> bool",
            "let publish = ex_publish",
            "ex_apply(publish, ch,",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.tasks_bounded_channel",
        family: "tasks",
        description: "Bounded send, recv, try_recv and close operations.",
        markers: &[
            "Chan.bounded(4usize)",
            ".send(",
            ".recv()",
            ".try_recv()",
            "ch.close()",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.tasks_par_for",
        family: "tasks",
        description: "Parallel loops over ranges and slices with atomics.",
        markers: &[
            "par for i in 0u64..",
            "par for x in arr",
            "par for i in 0u64..4u64 {\n        let _ = par_side_counter.fetch_add(1u64)",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.columns_projection",
        family: "columns",
        description: "Handle-free SoA storage and projected views.",
        markers: &["columns<ColRow, x>", "cols.project(x)", "cols.into_table()"],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.table_generations",
        family: "table",
        description: "Generational handles, removal and stale lookup.",
        markers: &[
            "table.<TblRow>.with_capacity",
            "rows.remove(h0)",
            "match rows.get(h0)",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.linear_consume",
        family: "linear",
        description: "Linear values are consumed exactly once.",
        markers: &[
            "@linear\nstruct OwnToken",
            "fn consume(take self) -> i64",
            "tok.consume()",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.map_set_deterministic",
        family: "map",
        description: "Insertion order, str lookup, entry and removal.",
        markers: &[
            "m.insert(",
            "m.entry(",
            "for _, value in m",
            "m.remove(",
            "st.insert(",
            "st.contains(",
            "for key in st",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.no_alloc_pure",
        family: "no",
        description: "Pure allocation-free function compiles.",
        markers: &["@no_alloc\nfn na_sum", "while i < n"],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.gpu_entry_points",
        family: "gpu",
        description: "Shader entry points and attributes compile in the @gpu subset.",
        markers: &[
            "@gpu(vertex)",
            "@gpu(fragment)",
            "@gpu(compute)",
            "@builtin(position)",
            "@location(0)",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.gpu_pointwise",
        family: "gpu",
        description: "CPU call and shader generation for @cpu_gpu.",
        markers: &["@cpu_gpu\nfn gpu_map_scale", "@uniform k: f32"],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.gpu_workgroup_memory",
        family: "gpu",
        description: "Workgroup variables, barriers, storage bindings and column buffers.",
        markers: &[
            "@workgroup_var var tile",
            "Gpu.workgroup_barrier()",
            "@storage(read) gx_in: gpu_buf<f32>",
            "@storage(read_write) gx_out: gpu_columns<f32>",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.gpu_layout_structs",
        family: "gpu",
        description: "Matrix uniform structs, vertex locations and storage columns.",
        markers: &[
            "@uniform cam: GxCamera",
            "mat4",
            "@location(0) pos: vec3",
            "gpu_columns<f32>",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.caps_uses_with",
        family: "caps",
        description: "Effects are declared and providers bound lexically.",
        markers: &[
            "fn fx_invoke<T>(callback: fn(T) -> f32 uses { Clock }",
            "with { Clock.Fixed(",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.caps_runtime_grants",
        family: "caps",
        description: "File access uses the runtime grant.",
        markers: &[
            "Fs.write_atomic(\"hello.txt\"",
            "Fs.read_bytes(\"hello.txt\"",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.caps_rooted_files",
        family: "caps",
        description: "mkdir_p, exists, write_atomic and read_bytes.",
        markers: &[
            "Fs.mkdir_p(\"sub\")",
            "Fs.exists(\"sub\")",
            "Fs.write_atomic(\"sub/a.txt\"",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.verify_forall",
        family: "verify",
        description: "forall tests type-check and run in the test runner.",
        markers: &["test \"wrapping add commutes\" (forall a: i32, b: i32)"],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.verify_std_verify",
        family: "verify",
        description: "std.verify explore runs over packed states.",
        markers: &[
            "use std.verify.{explore, ExploreConfig, SearchStatus}",
            "ExploreConfig { action_count: 1u32",
            "SearchStatus.Exhausted",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.sim_std_sim",
        family: "sim",
        description: "SimClock and SimSeed produce deterministic values.",
        markers: &[
            "SimClock.new(",
            "SimSeed.from_u64(",
            "c.advance()",
            ".next_u64()",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.recording_secret",
        family: "recording",
        description: "Secret values read safely through expose_secret.",
        markers: &["Secret.new(", ".expose_secret()"],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.recording_release_order",
        family: "recording",
        description: "Deterministic release order is recorded.",
        markers: &["test \"order\" releases \"v1:3:t2,t3,t1\""],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.clock_replay_fixture",
        family: "clock",
        description: "Fixed clock reads and recorded fixture syntax.",
        markers: &[
            "replay \"clock-v1|0,delta_secs,,f32:0x3f000000\"",
            "with { Clock.Fixed(0.5f32) }",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.tooling_budget_export",
        family: "tooling",
        description: "Budgeted module with a no_alloc ABI export.",
        markers: &[
            "@!budget(binary_kb <= 4096)",
            "@export(\"probe\")",
            "@export(\"fuzz_move\")\n@no_alloc",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.tooling_cartridge_columns",
        family: "tooling",
        description: "Exportable function over a slice of Copy records.",
        markers: &[
            "@export(\"fuzz_move\")",
            "pub fn adv_move_points(mut pos: [AdvPoint], dx: f32)",
        ],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.tooling_extern_c",
        family: "tooling",
        description: "Foreign C declaration parses in a module.",
        markers: &["extern \"c\" fn fuzz_peek8(address: usize) -> u8;"],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.tooling_world",
        family: "tooling",
        description: "World state and step declaration compile.",
        markers: &["@world\nstruct AdvWorld", "@step\nfn adv_advance"],
        refusal_code: None,
    },
    FeatureRow {
        key: "feature.refusal_use_after_move",
        family: "refusal",
        description: "Using a moved owner is refused with E0407.",
        markers: &["let current = s"],
        refusal_code: Some("E0407"),
    },
    FeatureRow {
        key: "feature.refusal_borrow_parent",
        family: "refusal",
        description: "Replacing the parent of a live label is refused.",
        markers: &["stock.product = RejProduct"],
        refusal_code: Some("E0404"),
    },
    FeatureRow {
        key: "feature.refusal_linear_unconsumed",
        family: "refusal",
        description: "Dropping a linear value without consumption is refused.",
        markers: &["let h = RejectLinear"],
        refusal_code: Some("E_LINEAR_UNCONSUMED"),
    },
    FeatureRow {
        key: "feature.refusal_no_alloc_heap",
        family: "refusal",
        description: "Vec allocation inside @no_alloc is refused.",
        markers: &["let tmp: Vec<f32> = Vec.new()"],
        refusal_code: Some("E_ALLOC_IN_NO_ALLOC"),
    },
    FeatureRow {
        key: "feature.refusal_gpu_divergent_barrier",
        family: "refusal",
        description: "Barrier inside a branch is refused.",
        markers: &["Gpu.workgroup_barrier()"],
        refusal_code: Some("E_GPU_DIVERGENT_BARRIER"),
    },
    FeatureRow {
        key: "feature.refusal_gpu_binding_alias",
        family: "refusal",
        description: "Passing one buffer as read and read_write is refused.",
        markers: &["Gpu.dispatch(reject_copy_buf"],
        refusal_code: Some("E_GPU_BINDING_ALIAS"),
    },
    FeatureRow {
        key: "feature.refusal_unknown_net_op",
        family: "refusal",
        description: "Net.dns_resolve is refused with E0310.",
        markers: &["Net.dns_resolve(\"localhost\")"],
        refusal_code: Some("E0310"),
    },
    FeatureRow {
        key: "feature.refusal_private_effect",
        family: "refusal",
        description: "Private effect escaping a public boundary is refused.",
        markers: &["pub fn reject_tick() -> f32 { reject_sample() }"],
        refusal_code: Some("E0315"),
    },
    FeatureRow {
        key: "feature.refusal_clock_precision",
        family: "refusal",
        description: "Clock.Fixed(dt: f64) mismatch is refused.",
        markers: &["with { Clock.Fixed(dt: 0.125f64) }"],
        refusal_code: Some("E0301"),
    },
    FeatureRow {
        key: "feature.refusal_str_in_task",
        family: "refusal",
        description: "A `str` from parameter cannot return through a spawned task.",
        markers: &["spawn { return label }"],
        refusal_code: Some("E0409"),
    },
    FeatureRow {
        key: "feature.refusal_literal_width",
        family: "refusal",
        description: "Literal exceeding u8 after inference is refused.",
        markers: &["let start = reject_identity(256)"],
        refusal_code: Some("E0319"),
    },
];

/// Returns every canonical H04 feature key.
pub fn all_feature_keys() -> Vec<&'static str> {
    FEATURE_TABLE.iter().map(|f| f.key).collect()
}

/// Formats the feature keys from the canonical table that are missing from `covered`.
pub fn missing_features(covered: &[&'static str]) -> Vec<&'static str> {
    FEATURE_TABLE
        .iter()
        .map(|f| f.key)
        .filter(|k| !covered.contains(k))
        .collect()
}

/// Source-verified feature coverage from actual emitted program texts.
#[derive(Clone, Debug)]
pub struct FeatureCoverage {
    /// Positive feature keys whose markers all appear in generated positive/extra source.
    pub covered_positive: Vec<&'static str>,
    /// Refusal feature keys whose marker appears in a reject source and expected diagnostic.
    pub covered_refusal: Vec<&'static str>,
    /// All covered keys (positive + refusal) in canonical table order.
    pub covered: Vec<&'static str>,
    /// Missing keys in canonical table order.
    pub missing: Vec<&'static str>,
    /// For every missing key, the markers that were not observed in the required sources.
    pub missing_markers: Vec<(&'static str, Vec<&'static str>)>,
}

/// Checks features whose markers are present in one emitted positive source.
pub fn features_in_source(source: &str, diagnostics: &[ExpectedDiagnostic]) -> Vec<&'static str> {
    let mut out = Vec::new();
    for row in FEATURE_TABLE {
        let markers_present = row.markers.iter().all(|m| source.contains(m));
        let matched = if let Some(code) = row.refusal_code {
            markers_present && diagnostics.iter().any(|d| d.code == code)
        } else {
            markers_present && diagnostics.is_empty()
        };
        if matched {
            out.push(row.key);
        }
    }
    out
}

/// Computes coverage strictly from generated source text and expected reject diagnostics.
///
/// Positive features must have every marker in at least one generated positive source
/// (whole positive program or specialized extra program). Refusal features must have
/// every marker in a reject program source and the expected diagnostic code.
pub fn evaluate_coverage(
    positive_sources: &[&str],
    reject_sources: &[(&str, &[ExpectedDiagnostic])],
) -> FeatureCoverage {
    let mut covered_positive = Vec::new();
    let mut covered_refusal = Vec::new();
    let mut covered = Vec::new();
    let mut missing = Vec::new();
    let mut missing_markers = Vec::new();
    for row in FEATURE_TABLE {
        let missing_for_row: Vec<&'static str> = if let Some(code) = row.refusal_code {
            let mut absent = Vec::new();
            for marker in row.markers {
                let hit = reject_sources.iter().any(|(source, diagnostics)| {
                    source.contains(marker) && diagnostics.iter().any(|d| d.code == code)
                });
                if !hit {
                    absent.push(*marker);
                }
            }
            if absent.is_empty() {
                covered_refusal.push(row.key);
                covered.push(row.key);
            } else {
                missing.push(row.key);
                missing_markers.push((row.key, absent.clone()));
            }
            absent
        } else {
            let mut absent = Vec::new();
            for marker in row.markers {
                if !positive_sources
                    .iter()
                    .any(|source| source.contains(marker))
                {
                    absent.push(*marker);
                }
            }
            if absent.is_empty() {
                covered_positive.push(row.key);
                covered.push(row.key);
            } else {
                missing.push(row.key);
                missing_markers.push((row.key, absent.clone()));
            }
            absent
        };
        let _ = missing_for_row;
    }
    FeatureCoverage {
        covered_positive,
        covered_refusal,
        covered,
        missing,
        missing_markers,
    }
}
