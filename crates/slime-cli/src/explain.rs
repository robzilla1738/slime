//! Offline compiler error catalog and language/stdlib topic guide (`slime explain`).

use crate::commands::json_escape;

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
struct ErrorEntry {
    code: &'static str,
    phase: &'static str,
    summary: &'static str,
    fix: &'static str,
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

fn find_error(query: &str) -> Option<&'static ErrorEntry> {
    let normalized = query.trim().to_ascii_uppercase();
    ERROR_CATALOG.iter().find(|e| e.code == normalized)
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
        "{} [{}]\n{}\n\nFix: {}\n",
        e.code, e.phase, e.summary, e.fix
    )
}

fn error_json(e: &ErrorEntry) -> String {
    format!(
        r#"{{"schema_version":1,"kind":"error","code":{},"phase":{},"summary":{},"fix":{}}}"#,
        quote(e.code),
        quote(e.phase),
        quote(e.summary),
        quote(e.fix)
    )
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

const ERROR_CATALOG: &[ErrorEntry] = &[
    // Lexical (E0001..E0099)
    ErrorEntry { code: "E0001", phase: "lexer", summary: "Invalid or unexpected character/token in source.", fix: "Remove stray punctuation or replace non-ASCII delimiters with valid Slime syntax." },
    ErrorEntry { code: "E0002", phase: "lexer", summary: "Unterminated block comment.", fix: "Add a matching closing `*/` (block comments nest in Slime)." },
    ErrorEntry { code: "E0003", phase: "lexer", summary: "Unterminated string literal.", fix: "Close the string with `\"` (or match `#` delimiters on raw strings `r#\"...\"#`)." },
    ErrorEntry { code: "E0004", phase: "lexer", summary: "Empty or unterminated character literal.", fix: "Write exactly one Unicode scalar inside single quotes, e.g. `'a'` or `'\\n'`." },
    ErrorEntry { code: "E0005", phase: "lexer", summary: "Floating-point exponent has no digits.", fix: "Provide digits after `e`/`E`, e.g. `1.0e-3`." },
    ErrorEntry { code: "E0006", phase: "lexer", summary: "Invalid digit for integer literal radix.", fix: "Use only `0-1` for `0b`, `0-7` for `0o`, `0-9` for decimal, and `0-9a-fA-F` for `0x`." },
    ErrorEntry { code: "E0007", phase: "lexer", summary: "Invalid escape sequence in string or char literal.", fix: "Use valid escapes: `\\n`, `\\r`, `\\t`, `\\\\`, `\\\"`, `\\'`, `\\0`, `\\xHH`, or `\\u{H+}`." },
    ErrorEntry { code: "E0008", phase: "lexer", summary: "`::` is not used in Slime.", fix: "Use `.` for module paths, associated functions, and enum variants (e.g. `Option.None`, `World.new()`)." },
    // Syntax (E0100..E0199)
    ErrorEntry { code: "E0101", phase: "parser", summary: "Syntax error or reserved keyword used as identifier.", fix: "Rename the identifier or match Slime's grammar (`slime explain --list` or `docs/spec/01-grammar-and-types.md`)." },
    ErrorEntry { code: "E0102", phase: "parser", summary: "Unclosed block or delimiter.", fix: "Add the matching `}`, `)`, or `]`." },
    ErrorEntry { code: "E0108", phase: "parser", summary: "Range operators (`..`, `..=`) are non-associative.", fix: "Add explicit parentheses or rewrite as a single range expression." },
    ErrorEntry { code: "E0199", phase: "parser", summary: "Source nesting exceeded the parser recursion limit (96).", fix: "Flatten deeply nested blocks, expressions, or types into helper functions." },
    // Attributes, resolution, and packages (E0200..E0299)
    ErrorEntry { code: "E0200", phase: "hir", summary: "Attribute does not accept arguments.", fix: "Remove the `(...)` argument list from the attribute (e.g. write `@copy`, `@no_alloc`)." },
    ErrorEntry { code: "E0201", phase: "hir/pkg", summary: "Invalid `@gpu` stage attribute or missing/unreadable `slime.toml` manifest.", fix: "Choose exactly one stage (`@gpu(vertex)`, `@gpu(fragment)`, or `@gpu(compute)`) or fix the manifest path." },
    ErrorEntry { code: "E0202", phase: "hir/vfs", summary: "`@export` symbol override must be a string literal (or invalid package path).", fix: "Use `@export` or `@export(\"c_symbol_name\")`." },
    ErrorEntry { code: "E0203", phase: "hir", summary: "`@location` expects a single non-negative integer index.", fix: "Write `@location(0)`, `@location(1)`, etc." },
    ErrorEntry { code: "E0204", phase: "hir", summary: "`@builtin` expects a single identifier name.", fix: "Use a valid builtin name such as `@builtin(position)`, `@builtin(vertex_index)`, or `@builtin(global_invocation_id)`." },
    ErrorEntry { code: "E0205", phase: "hir", summary: "`@storage` expects `read` or `read_write`.", fix: "Annotate storage parameters with `@storage(read)` or `@storage(read_write)`." },
    ErrorEntry { code: "E0206", phase: "hir", summary: "`@workgroup_size` expects 1 to 3 positive integer dimensions.", fix: "Write `@workgroup_size(64)` or `@workgroup_size(8, 8, 1)`." },
    ErrorEntry { code: "E0207", phase: "hir", summary: "`@budget` expects a valid comparison.", fix: "Write e.g. `@!budget(binary_kb <= 512)`, `@!budget(gzip_kb <= 48)`, or `@budget(frame_ms <= 8.0)`." },
    ErrorEntry { code: "E0208", phase: "hir", summary: "`@derive` argument must be a trait name.", fix: "Pass trait identifiers such as `Eq` or `Default`." },
    ErrorEntry { code: "E0209", phase: "hir", summary: "Warning: unrecognized attribute `@name`.", fix: "Check attribute spelling (`@copy`, `@no_alloc`, `@export`, `@gpu(...)`, `@world`, `@step`, `@render`, `@params`, `@budget`)." },
    ErrorEntry { code: "E0210", phase: "hir", summary: "Duplicate top-level definition.", fix: "Rename or remove one of the conflicting declarations." },
    ErrorEntry { code: "E0211", phase: "check", summary: "Name/value not found in scope.", fix: "Check spelling, imports (`use pkg.item`), or whether the binding is in scope." },
    ErrorEntry { code: "E0212", phase: "pkg", summary: "Cyclic package dependency detected.", fix: "Break the cycle between `slime.toml` dependencies by extracting shared types into a third package." },
    ErrorEntry { code: "E0213", phase: "pkg", summary: "Vendored dependency name/version mismatch.", fix: "Re-vendor the matching version with `slime vendor <package> --into <client>`." },
    ErrorEntry { code: "E0214", phase: "pkg", summary: "Package does not support the requested build target.", fix: "Choose a target listed in `slime.toml` or update the package's supported targets." },
    ErrorEntry { code: "E0215", phase: "hir", summary: "Invalid `@binding(group, slot)` GPU binding index.", fix: "Use portable group indices `0..=3` and slot indices `0..=999`." },
    ErrorEntry { code: "E0220", phase: "pkg", summary: "`--locked` build/check requested but `slime.lock` is missing.", fix: "Generate `slime.lock` without `--locked` first, then commit it and re-run with `--locked`." },
    ErrorEntry { code: "E0221", phase: "pkg", summary: "`slime.lock` verification failed against current dependencies.", fix: "Inspect changed dependency hashes or refresh the lockfile intentionally." },
    // Type, trait, and effect checking (E0300..E0399)
    ErrorEntry { code: "E0301", phase: "check", summary: "Type mismatch, invalid default parameter reference, or cyclic default.", fix: "Match expected types explicitly (no implicit numeric casts) and ensure default expressions only reference earlier parameters." },
    ErrorEntry { code: "E0302", phase: "check", summary: "Operator applied to incompatible operand type.", fix: "Convert operands explicitly (`.to_i32()`, `.to_f32()`, etc.) or use a supported type." },
    ErrorEntry { code: "E0304", phase: "check", summary: "Invalid `Range` element type or non-contiguous slice indexing.", fix: "Use integer ranges (`0..n`, `0usize..n`) and slice only contiguous arrays, slices, or vectors." },
    ErrorEntry { code: "E0305", phase: "check", summary: "Unknown enum variant.", fix: "Use a variant declared on the enum." },
    ErrorEntry { code: "E0306", phase: "check", summary: "Invalid field access, unprojected `columns<T, ...>` field, or duplicate swizzle assignment.", fix: "Access only fields included in the `columns<T, ...>` projection, and do not assign to duplicate swizzles like `p.xx`." },
    ErrorEntry { code: "E0307", phase: "check", summary: "Missing required field in struct literal.", fix: "Initialize every field that lacks a default value." },
    ErrorEntry { code: "E0308", phase: "check", summary: "Attempted to call a non-callable value.", fix: "Call a function, method, or closure value." },
    ErrorEntry { code: "E0309", phase: "check", summary: "Wrong arity, wrong type argument count, or invalid named argument on a callback.", fix: "Match the declared parameter/generic argument count; pass callback arguments positionally." },
    ErrorEntry { code: "E0310", phase: "check", summary: "Associated function or method not found on type.", fix: "Check method spelling, imports, and whether `impl` is in scope." },
    ErrorEntry { code: "E0312", phase: "check", summary: "Non-exhaustive `match` expression.", fix: "Cover every remaining variant/case (note: `if` guards do not count toward exhaustiveness) or add a `_` arm." },
    ErrorEntry { code: "E0313", phase: "check", summary: "Incompatible `?` error type or enclosing function does not return `Result`/`Option`.", fix: "Return a matching `Result<T, E>` or `Option<T>`, or map the error before applying `?`." },
    ErrorEntry { code: "E0314", phase: "check", summary: "Invalid control flow (`let ... else` block does not diverge, or invalid `break`).", fix: "End `let ... else` with `return`, `break`, or `continue`; `while` cannot `break value`." },
    ErrorEntry { code: "E0315", phase: "check", summary: "Forbidden presentation/IO capability required by `@step` function.", fix: "Remove `Gpu`/`Window`/`Fs`/`Net` from `@step`; perform presentation in `@render` and pass pure inputs via `Tape<I>`." },
    ErrorEntry { code: "E0316", phase: "check", summary: "Conflicting trait implementation for the same type.", fix: "Keep only one `impl Trait for Type` block." },
    ErrorEntry { code: "E0317", phase: "check", summary: "Ambiguous method on a bounded type parameter.", fix: "Disambiguate which trait provides the method or tighten the bound." },
    ErrorEntry { code: "E0318", phase: "check", summary: "Type does not satisfy required trait bound.", fix: "Add the trait implementation (e.g. `@copy` for `Copy`) or change the argument type." },
    ErrorEntry { code: "E0319", phase: "check", summary: "Integer literal out of range for target type.", fix: "Use a wider integer type or a literal inside the type's bounds (remember `usize`/`isize` are 32-bit on `wasm32`)." },
    ErrorEntry { code: "E0320", phase: "check", summary: "Invalid pattern or fixed array length outside `u32` bounds.", fix: "Adjust the pattern to match the scrutinee type, and keep `[T; N]` lengths within `u32`." },
    ErrorEntry { code: "E0321", phase: "hir", summary: "Invalid `const` initializer expression.", fix: "Use a pure compile-time constant expression." },
    ErrorEntry { code: "E0322", phase: "check", summary: "Invalid range value (missing endpoint) or non-iterable `for` target.", fix: "Provide both `start..end` endpoints for stored range values, and iterate ranges, arrays, slices, `table<T>`, or `columns<T>`." },
    ErrorEntry { code: "E0323", phase: "lower", summary: "Missing concrete generic arguments or non-scalar lowering error.", fix: "Specify concrete type arguments (e.g. `foo.<i32>(...)`) so field layout can be monomorphized." },
    ErrorEntry { code: "E0324", phase: "hir", summary: "Local item attempted to capture an outer local binding.", fix: "Pass the captured value as an explicit parameter to the nested `fn`." },
    ErrorEntry { code: "E0330", phase: "hir", summary: "GPU resource handle used outside direct shader parameter position.", fix: "Pass `texture2d<f32>`, `sampler`, etc. directly as `@binding(group, slot)` shader parameters." },
    ErrorEntry { code: "E0331", phase: "check", summary: "Invalid GPU resource binding or sampling operation.", fix: "Verify resource types, binding slots, and fragment-only derivative sampling rules." },
    ErrorEntry { code: "E0332", phase: "check", summary: "Unsupported parameter type in `forall` property test.", fix: "Use bool, integers, f32/f64, String, Vec<T>, [T; N], or non-linear structs/enums." },
    // Ownership, exclusivity, and table safety (E0400..E0499)
    ErrorEntry { code: "E0401", phase: "check", summary: "`@copy` struct or enum contains a non-`Copy` field.", fix: "Remove `@copy` or replace owning fields (`String`, `Vec`, `table`, `columns`) with `Copy` types or `Id<T>` handles." },
    ErrorEntry { code: "E0402", phase: "check", summary: "`@world` struct contains a non-serializable / non-world field.", fix: "Remove raw pointers, live OS handles, closures, or borrowed views from `@world` state." },
    ErrorEntry { code: "E0403", phase: "check", summary: "Structural mutation (`insert`, `remove`, `push`, `clear`) during mutable iteration.", fix: "Use `retain_mut` to filter in place, or collect IDs/indices and mutate after the loop ends." },
    ErrorEntry { code: "E0404", phase: "check", summary: "Law of Exclusivity violation: overlapping mutable and shared/mutable access.", fix: "Separate conflicting borrows sequentially, project disjoint struct fields or `columns<T>.project(...)` subsets, or use `pair_mut`/`for_each_pair_mut`." },
    ErrorEntry { code: "E0405", phase: "check", summary: "Attempted write through a shared (immutable) view or non-`mut` binding.", fix: "Mark the binding `let mut` and the parameter/view `mut`." },
    ErrorEntry { code: "E0406", phase: "check", summary: "Missing call-site `mut` marker for a mutable parameter.", fix: "Prefix the argument with `mut` at the call site: `f(mut x)`." },
    ErrorEntry { code: "E0407", phase: "check", summary: "Use after move (or moving an earlier parameter inside a default expression).", fix: "Pass by read view instead of `take`, clone/copy explicitly if needed, or reorder operations before the move." },
    ErrorEntry { code: "E0408", phase: "check", summary: "Direct recursive value-type cycle without indirection.", fix: "Break the cycle with a handle (`Id<T>`) or heap-backed collection." },
    ErrorEntry { code: "E0409", phase: "check", summary: "Mutable split view escaped its enclosing `match` arm.", fix: "Consume both split views inside the `match` arm that binds `split_at_mut`." },
    // Refinements, GPU, release (E0500..E0599)
    ErrorEntry { code: "E0501", phase: "check", summary: "`where` refinement predicate is not of type `bool`.", fix: "Write a boolean condition such as `where self >= 0.0`." },
    ErrorEntry { code: "E0510", phase: "lower/gpu", summary: "Type is not legal inside `@gpu` shader code.", fix: "Use only `bool`, `i32`, `u32`, `f32`, `vec2/3/4*`, `mat2/3/4`, fixed arrays, legal `@copy` structs, and `@storage` slices." },
    ErrorEntry { code: "E0529", phase: "lower/gpu", summary: "Unsupported operation in `@gpu` shader lowering.", fix: "Keep shader bodies within pure arithmetic, control flow, and legal Naga operations." },
    ErrorEntry { code: "E0590", phase: "lower", summary: "Development-only `Replay` API reachable in a `--release` build.", fix: "Move replay/inspection code into `test \"...\"` blocks or dev-only entry points." },
    // Interop and app descriptor (E0600..E0699)
    ErrorEntry { code: "E0610", phase: "lower/interop", summary: "Invalid interop ABI module configuration.", fix: "Ensure exported symbol names are unique, valid C identifiers, and use ABI-safe signatures." },
    ErrorEntry { code: "E0611", phase: "lower/interop", summary: "Type is not directly `@export` ABI-exportable.", fix: "Expose scalars, math vectors/matrices, `@copy` structs, slices, `Result`/`Option`, or non-generic concrete types at `@export` boundaries." },
    ErrorEntry { code: "E0620", phase: "lower/app", summary: "Missing mandatory app export (e.g. init/step/render).", fix: "Export the required app lifecycle functions for the selected bundle mode." },
    ErrorEntry { code: "E0621", phase: "lower/app", summary: "Ambiguous `@gpu` entry points for automatic app descriptor.", fix: "Expose a single vertex and fragment entry point per app descriptor or bind them explicitly." },
    // MIR verifier, ownership, @no_alloc, @gpu, release (E_*)
    ErrorEntry { code: "E_ALIAS_CONFLICT", phase: "mir/ownership", summary: "Overlapping exclusive borrow, slice window, or dynamic bound conflict in MIR.", fix: "Use disjoint fields/projections, constant disjoint slice bounds, or sequential statements; avoid mutating loop-carried bound variables." },
    ErrorEntry { code: "E_ALLOC_IN_NO_ALLOC", phase: "mir/no_alloc", summary: "`@no_alloc` (or `@gpu`) function transitively reaches a heap allocation path.", fix: "Inspect the printed call chain (or run `slime query <file> explain-allocation --fn NAME`); use `try_push`, `try_insert`, `retain_mut`, or pre-allocated buffers." },
    ErrorEntry { code: "E_BAD_CFG", phase: "mir/verify", summary: "Malformed MIR control-flow graph (missing terminator or invalid block target).", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug." },
    ErrorEntry { code: "E_BAD_ENTRY", phase: "mir/verify", summary: "MIR module references a non-existent entry-point function ID.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug." },
    ErrorEntry { code: "E_BAD_FUNC_ID", phase: "mir/verify", summary: "MIR instruction references an invalid function ID.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug." },
    ErrorEntry { code: "E_BAD_GLOBAL", phase: "mir/verify", summary: "MIR instruction references an invalid global slot.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug." },
    ErrorEntry { code: "E_BAD_LOCAL_ID", phase: "mir/verify", summary: "MIR instruction references an invalid local slot.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug." },
    ErrorEntry { code: "E_BAD_PARAMS", phase: "mir/verify", summary: "MIR function parameter declaration mismatch.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug." },
    ErrorEntry { code: "E_BAD_PLACE", phase: "mir/verify", summary: "MIR place projection is invalid for the local's type.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug." },
    ErrorEntry { code: "E_BAD_SWITCH", phase: "mir/verify", summary: "MIR switch terminator has incompatible scrutinee or target type.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug." },
    ErrorEntry { code: "E_BAD_TABLE_TYPE", phase: "mir/verify", summary: "`table<T>` or `columns<T>` references an unknown element type descriptor.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug." },
    ErrorEntry { code: "E_BAD_WORLD", phase: "mir/verify", summary: "Module `@world` type ID does not exist in MIR.", fix: "Internal compiler invariant violation; minimize the input and file a compiler bug." },
    ErrorEntry { code: "E_BORROW_ESCAPE", phase: "mir/verify", summary: "Borrowed view or reference tried to escape its scope via return or storage.", fix: "Return an owned value, `@copy` value, or `Id<T>` handle instead of a borrowed slice/view." },
    ErrorEntry { code: "E_BUFFER_LAYOUT", phase: "mir/verify", summary: "Invalid buffer/container element layout (e.g. non-`Copy` or zero-sized buffer element, or unsupported narrow width).", fix: "Use a non-zero `@copy` element type (8/16-bit narrowing applies only to `i32`/`u32`)." },
    ErrorEntry { code: "E_COPY_INVALID", phase: "mir/verify", summary: "Type marked `Copy` in MIR contains a non-`Copy` field or handle.", fix: "Remove `@copy` from the owning struct/enum." },
    ErrorEntry { code: "E_COPY_NON_COPY", phase: "mir/ownership", summary: "Attempted implicit copy of a move-only value.", fix: "Borrow with a read view, move explicitly with `take`, or mark the type `@copy` if all fields are `Copy`." },
    ErrorEntry { code: "E_GPU_BINDING_ALIAS", phase: "gpu/exclusivity", summary: "Aliased mutable storage binding or read-only/read-write mismatch within a single GPU dispatch.", fix: "Use disjoint SoA columns or separate dispatches so no `@storage(read_write)` binding overlaps another access, and match `@storage(read|read_write)`/`@uniform` access modes." },
    ErrorEntry { code: "E_GPU_DIVERGENT_BARRIER", phase: "gpu/uniformity", summary: "Workgroup or storage barrier executed inside divergent (non-uniform) control flow.", fix: "Move `workgroup_barrier()` outside branches/loops whose condition or early `return`/`break`/`continue` depends on invocation IDs, storage/workgroup loads, or other non-uniform values." },
    ErrorEntry { code: "E_GPU_EFFECT", phase: "mir/gpu", summary: "`@gpu` function or helper requires a forbidden capability or `extern \"c\"` call.", fix: "Remove host effects and `extern \"c\"` calls from `@gpu` entry points and helpers." },
    ErrorEntry { code: "E_GPU_ILLEGAL_OP", phase: "mir/gpu", summary: "Illegal host operation (such as `table<T>`/`columns<T>` allocation) inside `@gpu` code.", fix: "Bind column slices via `@storage(read|read_write)` parameters and pass row values into shaders." },
    ErrorEntry { code: "E_GPU_ILLEGAL_TYPE", phase: "mir/gpu", summary: "`@gpu` parameter, local, or return uses a type outside the shader subset.", fix: "Use `bool`, `i32`, `u32`, `f32`, vectors, matrices, fixed arrays, or legal `@copy` structs." },
    ErrorEntry { code: "E_GPU_RECURSION", phase: "mir/gpu", summary: "Direct or mutual recursion inside `@gpu` call graph.", fix: "Replace recursion with a bounded loop." },
    ErrorEntry { code: "E_INDIRECT_IN_NO_ALLOC", phase: "mir/no_alloc", summary: "`@no_alloc` function reaches an indirect/closure call that cannot be proved allocation-free.", fix: "Call concrete `@no_alloc` functions directly or inline the helper." },
    ErrorEntry { code: "E_LINEAR_COPY", phase: "check/linear", summary: "`@linear` resource type was implicitly copied or marked `@copy`.", fix: "Pass `@linear` handles by read/mut view or consume them explicitly with `take` instead of copying." },
    ErrorEntry { code: "E_LINEAR_UNCONSUMED", phase: "check/linear", summary: "`@linear` resource handle was dropped or overwritten without being consumed on every path.", fix: "Consume the handle via a `take self` method (or destructure it) on every exit path, including early `?`/`return`/`break`." },
    ErrorEntry { code: "E_MISSING_CAPABILITY", phase: "mir/verify", summary: "Function calls an operation requiring a capability not declared in its `needs { ... }` clause.", fix: "Add the missing capability to `needs { ... }` or satisfy it inside `provide { ... } { ... }`." },
    ErrorEntry { code: "E_MOVE_OUT_OF_BORROW", phase: "mir/ownership", summary: "Attempted to move an owned value out of a borrowed parameter or view.", fix: "Read the value by view or change the parameter mode to `take`." },
    ErrorEntry { code: "E_MUTABILITY", phase: "mir/verify", summary: "Attempted write to an immutable MIR place or binding.", fix: "Declare the binding `let mut` and pass `mut` where exclusive access is required." },
    ErrorEntry { code: "E_RELEASE_DEV_CAP", phase: "mir/release", summary: "Release build (`--release`) reaches a dev-only `Replay.*` or `__test_*` function.", fix: "Keep replay and tests out of release entry points." },
    ErrorEntry { code: "E_TABLE_OP", phase: "mir/verify", summary: "Invalid `table<T>` or `columns<T>` operation in MIR.", fix: "Verify receiver is the matching `table<T>` or `columns<T>` instance and check projection field names." },
    ErrorEntry { code: "E_TYPE_MISMATCH", phase: "mir/verify", summary: "MIR operand or destination type does not match instruction signature.", fix: "Internal compiler invariant violation (or mismatched lowered generic); report a minimal reproducer." },
    ErrorEntry { code: "E_USE_AFTER_MOVE", phase: "mir/ownership", summary: "Value was moved earlier and used again.", fix: "Borrow the value instead of moving it, or move it only at its last use." },
    ErrorEntry { code: "E_USE_UNINIT", phase: "mir/ownership", summary: "Local binding read before initialization on at least one control-flow path.", fix: "Initialize the binding on every branch before reading it." },
    ErrorEntry { code: "E_WORLD_INVALID", phase: "mir/verify", summary: "`@world` struct violates closed serializable world rules.", fix: "Ensure all reachable fields are `@copy`, owned containers, `table<T>`, `columns<T>`, or `Id<T>` with no pointers/views." },
    ErrorEntry { code: "E_WRONG_TABLE_HANDLE", phase: "mir/verify", summary: "`Id<T>` handle used with a table of a different element type.", fix: "Use an `Id<T>` belonging to the exact same `table<T>` type." },
];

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
        body: "Pure `@no_alloc` functions with empty `needs { }` compile via Naga IR to WGSL, SPIR-V, MSL, and HLSL.\n\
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
        summary: "Single error channel: `Result<T, E>`, `Option<T>`, and `?` (no `fails`/`null`/exceptions).",
        body: "Slime has no `null`, no exceptions, and no `fails` keyword.\n\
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
        aliases: &["world", "replay", "tape", "capabilities", "needs", "provide"],
        summary: "Explicit `needs`/`provide` capabilities and opt-in `@world` deterministic replay.",
        body: "Effects (`Gpu`, `Window`, `Input`, `Audio`, `Clock`, `Fs`, `Net`, `Random`) require `needs { ... }` and are specialized statically via `provide { ... } { ... }`.\n\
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
