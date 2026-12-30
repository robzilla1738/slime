//! Offline compiler error catalog and language/stdlib topic guide (`slime explain`).

use crate::commands::json_escape;
use slime_diagnostics::{
    find_error_explanation, render_error_explanation_json, ErrorExplanation as ErrorEntry,
    ERROR_CATALOG,
};

/// Parsed CLI options for `slime explain`.
///
/// Structured as an enum so Wave 3 (Ticket 07) can add a `Codegen` variant for
/// `slime explain codegen <file|pkg> --fn <NAME>` with minimal diff.
#[derive(Clone, Debug)]
pub(crate) enum ExplainArgs {
    List { json: bool },
    Entry { query: String, json: bool },
    Codegen(crate::codegen_explain::CodegenArgs),
}

#[derive(Clone, Copy)]
struct TopicEntry {
    name: &'static str,
    aliases: &'static [&'static str],
    summary: &'static str,
    body: &'static str,
}

impl ExplainArgs {
    pub(crate) fn parse(args: &[String]) -> Result<Self, String> {
        if args.first().map(String::as_str) == Some("codegen") {
            return crate::codegen_explain::CodegenArgs::parse(&args[1..]).map(Self::Codegen);
        }
        let mut list = false;
        let mut json = false;
        let mut query = None;
        for arg in args {
            match arg.as_str() {
                "--list" => list = true,
                "--json" => json = true,
                flag if flag.starts_with('-') => {
                    return Err(format!("unknown option `{flag}` for `slime explain`"));
                }
                pos => {
                    if query.is_some() {
                        return Err(format!("unexpected extra argument `{pos}` for `slime explain`"));
                    }
                    query = Some(pos.to_owned());
                }
            }
        }
        if list {
            if query.is_some() {
                return Err("`slime explain --list` does not take a query argument".to_owned());
            }
            return Ok(Self::List { json });
        }
        let query = query.ok_or_else(|| {
            "usage: slime explain <E0xxx|E_*|topic> [--json]  (or `--list`, or `codegen <file|pkg> --fn <NAME> [--target native|web|gpu] [--json]`)"
                .to_owned()
        })?;
        Ok(Self::Entry { query, json })
    }

    pub(crate) fn run(self) -> Result<i32, String> {
        match self {
            Self::Codegen(args) => args.run(),
            Self::List { json } => {
                if json {
                    println!("{}", list_json());
                } else {
                    print!("{}", list_human());
                }
                Ok(0)
            }
            Self::Entry { query, json } => {
                if let Some(err) = find_error(&query) {
                    if json {
                        println!("{}", error_json(err));
                    } else {
                        print!("{}", error_human(err));
                    }
                    return Ok(0);
                }
                if let Some(topic) = find_topic(&query) {
                    if json {
                        println!("{}", topic_json(topic));
                    } else {
                        print!("{}", topic_human(topic));
                    }
                    return Ok(0);
                }
                Err(format!(
                    "unknown error code or topic `{query}` (run `slime explain --list`)"
                ))
            }
        }
    }
}

/// Looks up an error code or documentation topic and renders it as RFC 8259 JSON.
pub(crate) fn explain_query_json(query: &str) -> Result<String, String> {
    if query.trim() == "--list" {
        return Ok(list_json());
    }
    if let Some(err) = find_error(query) {
        return Ok(error_json(err));
    }
    if let Some(topic) = find_topic(query) {
        return Ok(topic_json(topic));
    }
    Err(format!(
        "unknown error code or topic `{query}` (run `slime explain --list`)"
    ))
}

fn find_error(query: &str) -> Option<&'static ErrorEntry> {
    find_error_explanation(query)
}

fn find_topic(query: &str) -> Option<&'static TopicEntry> {
    let normalized = query.trim().to_ascii_lowercase().replace('-', "_").replace('/', ".");
    TOPICS.iter().find(|t| {
        t.name == normalized || t.aliases.iter().any(|a| *a == normalized)
    })
}

fn quote(s: &str) -> String {
    format!("\"{}\"", json_escape(s))
}

fn list_human() -> String {
    let mut out = String::from("Error codes:\n");
    for e in ERROR_CATALOG {
        out.push_str(&format!("  {:<22} [{}] {}\n", e.code, e.phase, e.summary));
    }
    out.push_str("\nTopics:\n");
    for t in TOPICS {
        out.push_str(&format!("  {:<22} {}\n", t.name, t.summary));
    }
    out
}

fn list_json() -> String {
    let errors = ERROR_CATALOG
        .iter()
        .map(|e| {
            format!(
                r#"{{"code":{},"phase":{},"summary":{}}}"#,
                quote(e.code),
                quote(e.phase),
                quote(e.summary)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let topics = TOPICS
        .iter()
        .map(|t| {
            let aliases = t.aliases.iter().map(|a| quote(a)).collect::<Vec<_>>().join(",");
            format!(
                r#"{{"topic":{},"aliases":[{aliases}],"summary":{}}}"#,
                quote(t.name),
                quote(t.summary)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(r#"{{"schema_version":1,"errors":[{errors}],"topics":[{topics}]}}"#)
}

fn error_human(e: &ErrorEntry) -> String {
    format!(
        "{} [{}]\n{}\n\nFix: {}\n\nFailing example:\n{}\n\nFixed example:\n{}\n",
        e.code, e.phase, e.summary, e.fix, e.failing, e.fixed
    )
}

fn error_json(e: &ErrorEntry) -> String {
    render_error_explanation_json(e)
}

fn topic_human(t: &TopicEntry) -> String {
    format!("{}\n{}\n\n{}\n", t.name, t.summary, t.body)
}

fn topic_json(t: &TopicEntry) -> String {
    let aliases = t.aliases.iter().map(|a| quote(a)).collect::<Vec<_>>().join(",");
    format!(
        r#"{{"schema_version":1,"kind":"topic","topic":{},"aliases":[{aliases}],"summary":{},"body":{}}}"#,
        quote(t.name),
        quote(t.summary),
        quote(t.body)
    )
}

const TOPICS: &[TopicEntry] = &[
    TopicEntry {
        name: "columns",
        aliases: &["columns<t>", "soa", "project"],
        summary: "Handle-free dense SoA `columns<T>` and disjoint column projections.",
        body: "Use `columns<T>` when you want pure parallel dense `[Field]` arrays + `len` + `capacity` with zero slot map, reverse index, free list, or generation checks.\n\
               - Construct: `let mut cols = columns.<Particle>.with_capacity(64u32)` or `.new()`.\n\
               - Mutate/filter: `cols.push(p)`, `cols.try_push(p)` (`@no_alloc`), `cols.retain_mut(|mut p| ...)`, `cols.remove(i)`, `cols.swap_remove(i)`.\n\
               - Disjoint projections: `cols.project(pos)` returns `columns<Particle, pos>`. Calling `step(mut cols.project(pos), mut cols.project(vel))` compiles cleanly, while overlapping mutable projections fail with `E0404` and accessing an unprojected field fails with `E0306`.\n\
               - Convert explicitly with `table.into_columns()` and `cols.into_table()` (move-checked `E0407`).\n\
               - Binds directly to `Gpu.draw_instanced` and `@gpu(compute)` identically to `table<T>`.",
    },
    TopicEntry {
        name: "table",
        aliases: &["tables", "table<t>", "id"],
        summary: "Generational SoA `table<T>` with `Id<T>` handles.",
        body: "Use `table<T>` when entities need stable generational identity (`Id<T>`) across removals and reordering.\n\
               - Internal layout: dense parallel columns + `slot_map` + reverse index + deterministic free list + table tag.\n\
               - Operations: `new`, `with_capacity`, `insert`, `try_insert` (`@no_alloc`), `get`, `with_mut`, `remove` (stable), `swap_remove` (O(1)), `retain_mut`, `pair_mut`, `for_each_pair_mut`, `clear`, `stats`, `into_columns`.\n\
               - Stale or wrong-table handles return `None` from `.get(id)` or trap with `GENERATION` (4) / `WRONG_TABLE` (11).",
    },
    TopicEntry {
        name: "ownership",
        aliases: &["copy", "move", "raii", "modes"],
        summary: "Zero-GC value semantics, `@copy`, `mut`/`take` call-site markers, and RAII drops.",
        body: "Slime has zero GC, zero reference-counting cycles, and zero `'a` lifetime syntax.\n\
               - Move by default for owning types (`String`, `Vec<T>`, `Map<K, V>`, `Set<T>`, `table<T>`, `columns<T>`).\n\
               - Opt into POD duplication with `@copy` when every field is `Copy` (`E0401` otherwise).\n\
               - Parameter modes: `x: T` (read view), `mut x: T` (exclusive inout; call site writes `f(mut x)` or `E0406`), `take x: T` (transfer ownership).\n\
               - Deterministic MIR RAII drops run in reverse declaration order at scope exit, early `?`/`return`, `break`, or overwrite.",
    },
    TopicEntry {
        name: "exclusivity",
        aliases: &["borrow", "aliasing", "law_of_exclusivity", "split_at_mut"],
        summary: "Law of Exclusivity (`E0404`, `E_ALIAS_CONFLICT`) and disjoint access rules.",
        body: "An exclusive `mut` access cannot overlap any other live read or write to the same place.\n\
               - Allowed: disjoint struct fields (`step(mut w.players, mut w.bullets)`), disjoint `columns<T>.project(...)` subsets, distinct literal array indices (`a[0]`, `a[2]`), and `pair_mut`/`for_each_pair_mut`.\n\
               - Rejected: `swap(mut a, mut a)` (`E0404`), overlapping `columns<T>` mutable projections (`E0404`), structural mutation during `for ... in` (`E0403`), and overlapping range loans (`E_ALIAS_CONFLICT`).",
    },
    TopicEntry {
        name: "no_alloc",
        aliases: &["alloc", "dsp", "realtime"],
        summary: "Transitive `@no_alloc` static allocation checking for audio, hot loops, and shaders.",
        body: "Annotating `fn` with `@no_alloc` statically checks its entire transitive call graph for heap allocation (`E_ALLOC_IN_NO_ALLOC`) and unverified indirect calls (`E_INDIRECT_IN_NO_ALLOC`).\n\
               - Allowed on `table<T>` / `columns<T>`: `try_insert`, `try_push`, `retain_mut`, `pair_mut`, `for_each_pair_mut`.\n\
               - Rejected: `new`, `with_capacity`, `reserve`, `push`, `insert`, `into_table`, growing `Vec`/`String`/`Map`.\n\
               - Debug exact call chains with `slime query <file> explain-allocation --fn <NAME>`.",
    },
    TopicEntry {
        name: "gpu",
        aliases: &["shaders", "naga", "wgsl", "msl", "hlsl", "spirv"],
        summary: "`@gpu(vertex|fragment|compute)` lowering through Naga to WGSL, SPIR-V, MSL, and HLSL.",
        body: "Pure `@no_alloc` functions with empty `uses { }` compile via Naga IR to WGSL, SPIR-V, MSL, and HLSL.\n\
               - Stages: `@gpu(vertex)`, `@gpu(fragment)`, `@gpu(compute)` + `@workgroup_size(x, y, z)`.\n\
               - Legal types: `bool`, `i32`, `u32`, `f32`, `vec2/3/4*`, `mat2/3/4`, fixed arrays `[T; N]`, legal `@copy` structs, `@storage(read|read_write)` slices, and `@binding(group, slot)` textures/samplers.\n\
               - No recursion (`E_GPU_RECURSION`), no host effects (`E_GPU_EFFECT`), no `table`/`columns` allocation inside shaders (`E_GPU_ILLEGAL_OP`).\n\
               - Inspect bindings, pruned columns, and shader sizes with `slime inspect draw <file>` and `slime inspect layout <file> --type <T>`.",
    },
    TopicEntry {
        name: "cartridges",
        aliases: &["build", "lib", "targets", "web_worklet", "clap", "swift", "rust", "msvc"],
        summary: "Universal `slime build --lib` engine cartridge targets.",
        body: "Export functions with `@export` (or `@export(\"c_name\")`) using ABI-safe types (`E0611`).\n\
               - `--target web`: freestanding `.wasm` + `.wasm.sym` + `.d.ts` + zero-dep `.mjs` loader (+ `--simd128`, `--bundle-html`).\n\
               - `--target web-worklet`: zero-alloc `@no_alloc` `AudioWorkletProcessor` + `SharedArrayBuffer` SPSC ring (+ `--simd128`).\n\
               - `--target clap`: single-file CLAP 1.2 DSP plugin bundle (`.clap`, verified `@no_alloc`, optional `slime.hotswap`).\n\
               - `--target c`: static `.a` + `.h` C11/C++17 header.\n\
               - `--target swift`: `.xcframework` + `module.modulemap` + safe `.swift` wrapper + `.msl`.\n\
               - `--target rust`: static `.a` + safe Rust wrapper crate (`#![forbid(unsafe_code)]` caller).\n\
               - `--target windows-x86_64-msvc`: COFF `.obj`/`.lib` + `.h` + `.hlsl`.",
    },
    TopicEntry {
        name: "errors",
        aliases: &["result", "option", "try"],
        summary: "Single error channel: `Result<T, E>`, `Option<T>`, and `?` (no `null` or exceptions).",
        body: "Slime uses a single value-based error channel with no `null` and no exceptions.\n\
               - Use `Option<T>` (`Some(v)` / `None`) for absence and `Result<T, E>` (`Ok(v)` / `Err(e)`) for errors.\n\
               - Postfix `?` propagates `Err`/`None` out of matching functions (or fails `test \"...\"` cleanly).\n\
               - Integer arithmetic traps on overflow (`OVERFLOW` = 1) in both debug and release; use `.wrapping_*`, `.saturating_*`, or `.checked_*` explicitly.",
    },
    TopicEntry {
        name: "refinements",
        aliases: &["where", "check"],
        summary: "Lightweight `where` predicates and `T.check(value)` constructors.",
        body: "Attach boolean predicates (`E0501`) to struct fields or parameters, e.g. `life: f32 where self >= 0.0`.\n\
               - Defaults follow `where`: `life: f32 where self >= 0.0 = 1.0`.\n\
               - Missing static proofs insert runtime checks (`INVALID_REFINEMENT` = 15); validate untrusted inputs with `T.check(val)`.",
    },
    TopicEntry {
        name: "worlds",
        aliases: &["world", "replay", "tape", "capabilities", "uses", "with"],
        summary: "Explicit `uses`/`with` capabilities and opt-in `@world` deterministic replay.",
        body: "Effects (`Gpu`, `Window`, `Input`, `Audio`, `Clock`, `Fs`, `Net`, `Random`) declare `uses { ... }` and are specialized statically via `with { ... } { ... }`.\n\
               - `@world`, `@params`, `@step`, and `@render` are opt-in and excluded from release binaries that do not use history.\n\
               - Ticks are strictly 0-based: `state[0]` is initial state, and `inputs[t]` transitions `state[t]` -> `state[t + 1]`.",
    },
    TopicEntry {
        name: "budgets",
        aliases: &["size", "ledger", "why"],
        summary: "Decimal byte budgets (`< 1,000,000 B`), `slime size`, and 7-category byte attribution.",
        body: "Declare `@!budget(binary_kb <= N)` or pass `--budget-bytes N` / `--gzip-budget-bytes N` to `slime build` or `slime size`.\n\
               - `slime size <bin> --ledger`: decimal byte ledger across WASM/ELF/Mach-O/COFF.\n\
               - `slime size <bin> --why --source <file> --target native|web`: 7-category attribution aiming for `0 B` unassigned (standalone `.wasm`/`.o`/`.a` artifacts carry no build-profile header, so `profile` is `\"unknown\"` unless debug sections are present on COFF).\n\
               - `slime size <new> --diff <old>`: before/after raw & gzip section delta.",
    },
    TopicEntry {
        name: "upgrade",
        aliases: &["upgrade_diff", "migration", "compat"],
        summary: "Package compatibility checks and v0.2/v0.3 -> v0.4 upgrade audits (`slime upgrade-diff`).",
        body: "Two modes:\n\
               - `slime upgrade-diff OLD NEW [--consumer DIR]... [--repin] [--json]`: diffs public contracts and rechecks consumers (exit `3` on breakage).\n\
               - `slime upgrade-diff <path> [--baseline OLD.wasm] [--json]`: checks a single v0.2/v0.3 file or package against the current compiler, reports handle-free `columns<T>` candidates, cartridge target opportunities, and optional WASM byte-footprint deltas.",
    },
    TopicEntry {
        name: "std.math",
        aliases: &["math"],
        summary: "Pure `@no_alloc`, GPU-compatible math helpers (`std/math.slime`).",
        body: "Constants: `PI`, `TAU`, `EPSILON`.\n\
               Functions: `lerp`, `clamp01`, `smoothstep`, `remap`, `wrap_angle`, `aabb_overlaps`, `circle_overlaps`, `mat4_ortho`, `mat4_translate_scale`, plus deterministic PRNG helpers.",
    },
    TopicEntry {
        name: "std.io",
        aliases: &["io"],
        summary: "Freestanding `@no_alloc` byte cursors, comparisons, and checked parse/format (`std/io.slime`).",
        body: "Zero OS/allocator dependencies. Provides `Ord`, `ConvertError`, `NumParseError`, `FmtError`, `StreamError`, `combine_errors`, `cmp_u8`/`cmp_u32`/`cmp_i64`/`cmp_u64`, and checked integer/float parse and format into caller-owned `[u8]` buffers.",
    },
    TopicEntry {
        name: "std.collections",
        aliases: &["collections"],
        summary: "Fixed-capacity and allocator-backed collections (`std/collections.slime`).",
        body: "Provides `@copy` `RingQueue16`, `HeapEntry`, `MinHeap16`, `insertion_sort_stable`, and growable `Deque<T>` with checked non-growing `deque_try_push_back` / `deque_try_push_front` operations.",
    },
    TopicEntry {
        name: "std.audio",
        aliases: &["audio"],
        summary: "Real-time `@no_alloc` DSP building blocks (`std/audio.slime`).",
        body: "Provides `TWO_PI`, `Waveform`, `Oscillator`, `EnvStage`, `Adsr`, `OnePoleLowpass`, and `soft_clip`.",
    },
    TopicEntry {
        name: "std.color",
        aliases: &["color"],
        summary: "Pure `@no_alloc`, GPU-compatible color utilities (`std/color.slime`).",
        body: "Provides `Rgba`, `Hsva`, `rgba_lerp`, `premultiply`, `srgb_to_linear`, `hsv_to_rgba`, and `palette_neon`.",
    },
    TopicEntry {
        name: "std.csv",
        aliases: &["csv"],
        summary: "Strict `@no_alloc` streaming and slice CSV parser (`std/csv.slime`).",
        body: "Provides `CsvConfig`, `CsvError`, `CsvEvent`, `CsvParser`, `feed_csv_chunk`, `finish_csv_events`, and `parse_csv_slice_events`.",
    },
    TopicEntry {
        name: "std.json",
        aliases: &["json"],
        summary: "Strict RFC 8259 `@no_alloc` streaming JSON parser (`std/json.slime`).",
        body: "Bounded depth (`JSON_MAX_HARD_DEPTH = 64`), record, and string limits. Provides `DuplicateKeyPolicy`, `JsonLimits`, `JsonError`, `JsonEvent`, `JsonParser`, and chunk-safe streaming entry points.",
    },
    TopicEntry {
        name: "std.physics2d",
        aliases: &["physics2d"],
        summary: "Deterministic `@no_alloc` 2D physics on `table<Body2D>` (`std/physics2d.slime`).",
        body: "Provides `Body2D`, `integrate_bodies`, `resolve_collisions` (`for_each_pair_mut`), and `bounce_bounds`.",
    },
    TopicEntry {
        name: "std.ui",
        aliases: &["ui"],
        summary: "Zero-GC immediate-mode GPU UI layout (`std/ui.slime`).",
        body: "Emits flat `table<UiQuad>` instances for a single instanced draw call: `Rect`, `Insets`, `UiQuad`, `UiViewport`, `UiState`, `UiCommand`, `split_row`, `split_col`, `button`, `progress_bar`, `slider`, `toggle`.",
    },
    TopicEntry {
        name: "std.utf8",
        aliases: &["utf8"],
        summary: "Chunk-safe `@no_alloc` UTF-8 decoder/encoder and escaping (`std/utf8.slime`).",
        body: "Zero OS/allocator dependencies. Provides `Utf8Policy`, `Utf8Decoder`, `utf8_encoded_len`, `encode_utf8_scalar`, `ByteSliceIter`, and strict JSON/ASCII escape/unescape helpers.",
    },
    TopicEntry {
        name: "std.verify",
        aliases: &["verify"],
        summary: "Bounded finite-state model checker executed purely in `slime-vm` (`std/verify.slime`).",
        body: "States are packed into `u64` values with zero reflection or runtime dependencies.\n\
               - Types: `SearchStatus` (`Exhausted`, `MaxStatesReached`, `MaxDepthReached`, `Violation`), `ExploreConfig { action_count: u32, max_depth: u32, max_states: u32 }`, `ExploreResult { status, visited_states, explored_edges, max_depth_seen, failing_state, counterexample: Vec<u32> }`, `HistoryOp { op_kind, arg, result, invoke_time, response_time }`, `RefStep { ok, next_state, output }`, `LinearizeResult { linearizable, truncated, checked_states, witness_order: Vec<u32> }`.\n\
               - `explore(initial: u64, config: ExploreConfig, step: fn(u64, u32) -> Option<u64>, check: fn(u64) -> bool) -> ExploreResult` (BFS shortest counterexample)\n\
               - `explore_dfs(initial: u64, config: ExploreConfig, step: fn(u64, u32) -> Option<u64>, check: fn(u64) -> bool) -> ExploreResult` (DFS tracking shallowest discovery depth)\n\
               - `invariant(initial: u64, config: ExploreConfig, step: fn(u64, u32) -> Option<u64>, pred: fn(u64) -> bool) -> ExploreResult`\n\
               - `invariant_transition(initial: u64, config: ExploreConfig, step: fn(u64, u32) -> Option<u64>, transition_ok: fn(u64, u32, u64) -> bool) -> ExploreResult`\n\
               - `linearizable(initial_ref: u64, ops: [HistoryOp], max_states: u32, ref_step: fn(u64, u32, i32) -> RefStep) -> LinearizeResult` (Wing-Gong up to 64 ops; check `truncated` before trusting `false`).\n\
               - Return `Some(next_state)` from `step(state, action)` when enabled or `None` when disabled.\n\
               - Embedded in `slime-wasm`/Playground VFS as `use std.verify.{...}`; for standalone CLI runs, include `std/verify.slime` in your package (note: concatenating the file directly also runs its embedded `test` blocks).",
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    fn collect_codes_in_dir(dir: &Path, out: &mut BTreeSet<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if matches!(
                    path.file_name().and_then(|n| n.to_str()),
                    Some("tests" | "target")
                ) {
                    continue;
                }
                collect_codes_in_dir(&path, out);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            if matches!(
                path.file_name().and_then(|n| n.to_str()),
                Some("explain.rs" | "render.rs" | "fix.rs")
            ) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let bytes = text.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    let start = i + 1;
                    i += 1;
                    while i < bytes.len() && bytes[i] != b'"' {
                        if bytes[i] == b'\\' {
                            i += 2;
                        } else {
                            i += 1;
                        }
                    }
                    if i <= bytes.len() {
                        let lit = &text[start..i];
                        let is_num_code = lit.len() == 5
                            && lit.starts_with('E')
                            && lit[1..].bytes().all(|b| b.is_ascii_digit());
                        let is_named_code = lit.len() >= 4
                            && lit.starts_with("E_")
                            && lit[2..].bytes().all(|b| b.is_ascii_uppercase() || b == b'_' || b.is_ascii_digit())
                            && lit[2..].bytes().any(|b| b.is_ascii_uppercase());
                        if is_num_code || is_named_code {
                            out.insert(lit.to_owned());
                        }
                    }
                }
                i += 1;
            }
        }
    }

    fn check_example_errors(entry: &ErrorEntry, src: &str) -> usize {
        use slime_diagnostics::ExampleKind;
        match entry.kind {
            ExampleKind::Source => {
                let (_, diags) = crate::fix::check_source_full("explain.slime", src);
                diags
                    .iter()
                    .filter(|d| d.severity == slime_diagnostics::Severity::Error)
                    .count()
            }
            ExampleKind::Gpu => {
                let (_, mut diags) = crate::fix::check_source_full("explain.slime", src);
                if diags
                    .iter()
                    .all(|d| d.severity != slime_diagnostics::Severity::Error)
                {
                    if let Err(err) = slime_lower::compile_to_gpu("explain", src) {
                        diags.extend(err);
                    }
                }
                diags
                    .iter()
                    .filter(|d| d.severity == slime_diagnostics::Severity::Error)
                    .count()
            }
            ExampleKind::Interop => {
                let (_, mut diags) = crate::fix::check_source_full("explain.slime", src);
                if diags
                    .iter()
                    .all(|d| d.severity != slime_diagnostics::Severity::Error)
                {
                    if let Err(err) = slime_lower::compile_to_interop("explain", src) {
                        diags.extend(err);
                    }
                }
                diags
                    .iter()
                    .filter(|d| d.severity == slime_diagnostics::Severity::Error)
                    .count()
            }
            ExampleKind::Release => {
                let mut err_count = 0usize;
                match slime_lower::compile_to_mir_for_target(
                    "explain",
                    src,
                    slime_lower::BuildProfile::Release,
                    slime_check::PointerWidth::W64,
                ) {
                    Ok(mut mir) => {
                        if let Err(ds) = slime_lower::verify_mir(&mut mir) {
                            err_count += ds
                                .iter()
                                .filter(|d| d.severity == slime_diagnostics::Severity::Error)
                                .count();
                        }
                    }
                    Err(ds) => {
                        err_count += ds
                            .iter()
                            .filter(|d| d.severity == slime_diagnostics::Severity::Error)
                            .count();
                    }
                }
                err_count
            }
            ExampleKind::Package | ExampleKind::Internal => 0,
        }
    }

    #[test]
    fn verifier_rejects_lost_private_capability_inference() {
        let source = "fn io() uses { Clock } {}\nfn f() { io() }";
        let mut module = slime_lower::compile_to_mir("private", source).expect("inferred Clock");
        let caller = module.functions.iter_mut().find(|f| f.name == "f").expect("caller");
        assert!(caller.needs.caps.remove("Clock"));
        let errors = slime_lower::verify_mir(&mut module).expect_err("missing capability");
        assert!(errors.iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E_MISSING_CAPABILITY")));
    }

    #[test]
    fn catalog_covers_all_compiler_error_codes_and_examples_compile() {
        let workspace_crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("crates dir");
        let mut emitted = BTreeSet::new();
        collect_codes_in_dir(workspace_crates, &mut emitted);
        let catalog: BTreeSet<String> = ERROR_CATALOG.iter().map(|e| e.code.to_owned()).collect();
        let missing: Vec<_> = emitted.difference(&catalog).cloned().collect();
        assert!(
            missing.is_empty(),
            "error codes emitted in crates/ but missing from ERROR_CATALOG: {missing:?}"
        );

        let mut bad_examples = Vec::new();
        for entry in ERROR_CATALOG {
            assert!(
                !entry.failing.trim().is_empty() && !entry.fixed.trim().is_empty(),
                "empty example for {}",
                entry.code
            );
            assert_ne!(
                entry.failing.trim(),
                entry.fixed.trim(),
                "identical failing/fixed examples for {}",
                entry.code
            );
            if matches!(entry.kind, slime_diagnostics::ExampleKind::Package | slime_diagnostics::ExampleKind::Internal) {
                continue;
            }
            let fail_errs = check_example_errors(entry, entry.failing);
            let fix_errs = check_example_errors(entry, entry.fixed);
            if fail_errs == 0 {
                bad_examples.push(format!("{}: failing example compiled cleanly", entry.code));
            }
            if fix_errs > 0 {
                let (_, ds) = crate::fix::check_source_full("explain.slime", entry.fixed);
                let msgs: Vec<_> = ds.iter().map(|d| format!("{:?}: {}", d.code, d.message)).collect();
                bad_examples.push(format!(
                    "{}: fixed example failed with {fix_errs} error(s): {msgs:?}",
                    entry.code
                ));
            }
        }
        assert!(
            bad_examples.is_empty(),
            "invalid explain examples:\n{}",
            bad_examples.join("\n")
        );
    }
}
