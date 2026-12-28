//! Zero-dependency CLI argument parsing for the `slime` toolchain binary.

use crate::templates::{ProjectTemplate, Scaffold};
use crate::test_plan::Mode;

/// Execution backend selected for `slime run`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunBackend {
    /// Deterministic MIR Reference Oracle (`slime-vm`).
    Vm,
    /// Native Cranelift JIT (`slime-cranelift`).
    Jit,
    /// Ahead-of-time LLVM `-O3` executable (`slime-llvm`).
    Native,
}

/// Execution backend selected for `slime test`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TestBackend {
    /// Deterministic MIR Reference Oracle (`slime-vm`).
    Vm,
    /// Native Cranelift JIT (`slime-cranelift`).
    Jit,
}

/// Output target selected for `slime build`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildTarget {
    /// Host native executable (or `.o`/`.a` with `--lib`).
    Native,
    /// Freestanding `wasm32-unknown-unknown` module (or Web cartridge with `--lib`).
    Web,
    /// Zero-allocation browser `AudioWorklet` DSP cartridge (`--lib --target web-worklet`).
    WebWorklet,
    /// Native single-file CLAP 1.2 DSP plugin bundle (`--lib --target clap`).
    Clap,
    /// Native C-ABI library object/archive + `.h` header (`--lib --target c`).
    C,
    /// Apple Swift cartridge (`.xcframework` + `module.modulemap` + `.swift` + `.msl`).
    Swift,
    /// Safe Rust wrapper crate cartridge (`.a` + `Cargo.toml` + `build.rs` + `src/lib.rs`).
    Rust,
    /// Windows x86-64 MSVC COFF library cartridge (`.obj` + `.lib` + `.h` + `.hlsl`).
    WindowsX86_64Msvc,
}

/// Parsed top-level CLI command.
#[derive(Clone, Debug)]
pub enum Command {
    /// Bundle an explicit contract and a request recording.
    KeepCase { path: String, expect: String, out: String, reduce_with: Option<String> },
    /// Evaluate a retained case with an explicitly chosen candidate.
    KeepSource { path: String, out: String, limit: Option<u64> },
    TestCase { path: String, candidate: String, json: bool },
    /// Plan required CI checks without executing any job.
    Ci(crate::ci::CiArgs),
    /// Inspect a source type.
    Layout { file:String, name:String, target:String, json:bool },
    /// Explain reachable allocation effects.
    Allocation { file:String, func:Option<String>, offset:Option<u32>, json:bool },
    /// Explain artifact size.
    Why { binary:String, source:Option<String>, target:Option<String>, json:bool },
    /// Inspect workspace/files/AST items (`slime map [--sig] [--path DIR] [glob] [--json]`).
    Map(crate::map::MapArgs),
    /// Offline error code and topic reference (`slime explain <E0xxx|topic|--list> [--json]`).
    Explain(crate::explain::ExplainArgs),
    /// Apply safe, verified machine-applicable fixes (`slime fix <path> [--plan] [--edition 0.4|0.5] [--json]`).
    Fix(crate::fix::FixArgs),
    /// Token-budgeted semantic context slice (`slime context <symbol|file:line> [--tokens N] [--path DIR|FILE] [--target native|web] [--json]`).
    Context(crate::context::ContextArgs),
    /// Embedded Slime Agent Guide (`slime guide [--section TOPIC] [--list] [--json]`).
    Guide(crate::guide::GuideArgs),
    /// Zero-dependency stdio MCP server (`slime mcp`).
    Mcp,
    /// Compare two packages and recheck known consumers.
    UpgradeDiff(crate::upgrade::UpgradeArgs),
    BehaviorDiff(crate::behavior_diff::DiffArgs),
    /// Print help text.
    Help,
    /// Usage and options for a specific subcommand.
    Usage(String),
    /// Print version info.
    Version,
    /// Mark one local registry release as unavailable for new adds.
    Yank { name: String, version: semver::Version, registry: String },
    /// Recover a signed dependency without changing its manifest or lock.
    Restore { name: String },
    /// Copy a package into a client's offline cache.
    Vendor {
        /// Package source directory.
        source: String,
        /// Client package directory.
        client: String,
    },
    /// `slime new <name> [--template app|game|lib|service|dispatch]`
    New {
        /// Project directory and package name.
        name: String,
        /// Scaffold template kind.
        template: Scaffold,
    },
    /// `slime check <file|pkg> [--locked] [--offline] [--watch [--stdin]] [--json]`
    Check {
        /// Follow edits and publish diagnostics after each save.
        watch: bool,
        /// Check only on explicit line-delimited requests after startup.
        stdin: bool,
        /// Source file or package directory / `slime.toml` path.
        file: String,
        /// Enforce `slime.lock` verification.
        locked: bool,
        /// Forbid network/non-local fetches.
        offline: bool,
        /// Emit RFC 8259 JSON diagnostics.
        json: bool,
    },
    /// `slime fmt <file|dir|slime.toml> [--check] [--json]`
    Fmt {
        /// Source file, directory, or `slime.toml` path.
        file: String,
        /// Check formatting without rewriting files.
        check: bool,
        /// Emit RFC 8259 JSON report.
        json: bool,
    },
    /// Execute a function with explicit provider grants. See `slime run --help`.
    Run {
        record_clock: bool,
        record_mode: Option<String>,
        record_policy: Option<String>,
        record_out: Option<String>,
        io_cfg: crate::cap_providers::RunIoConfig,
        /// Source file or package path.
        file: String,
        /// Optional entrypoint function name.
        func: Option<String>,
        /// Typed positional arguments.
        args: Vec<String>,
        /// Execution backend.
        backend: RunBackend,
        /// Enable Cranelift shadow/epoch memory verifier (requires `--backend jit`).
        jit_verify: bool,
        /// Save `.slimerun` recording on crash (explicit path or default `.slime/runs/...`).
        save_run: Option<String>,
        /// Disable automatic `.slimerun` crash recording.
        no_record: bool,
        /// Emit JSON result.
        json: bool,
    },
    /// `slime test <file|pkg> [--sims N] [--backend vm|jit] [--jit-verify] [--gpu-oracle] [--fuzz-cases N] [--seed S] [--locked] [--offline] [--save-run [PATH]] [--no-record] [--json] [--filter <pat>]`
    Test {
        /// Source file or package directory / `slime.toml` path.
        file: String,
        /// Additional VM sibling dispatch orders per selected test.
        sims: usize,
        /// Substring filter for test names.
        filter: Vec<String>,
        max_steps: Option<u64>,
        jobs: usize,
        /// Execution backend.
        backend: TestBackend,
        /// Enable Cranelift shadow/epoch memory verifier (requires `--backend jit`).
        jit_verify: bool,
        /// Execute `@gpu(vertex|fragment|compute)` entry points in the deterministic `slime-vm` shader oracle.
        gpu_oracle: bool,
        /// Number of seeded cases executed for each `forall` property test.
        fuzz_cases: usize,
        /// Root PRNG seed for deterministic `forall` property testing.
        seed: u64,
        /// Enforce `slime.lock` verification.
        locked: bool,
        /// Forbid network/non-local fetches.
        offline: bool,
        /// Save `.slimerun` recording on test failure.
        save_run: Option<String>,
        /// Disable automatic `.slimerun` failure recording.
        no_record: bool,
        /// Observe or consume eligible VM test verdicts.
        plan: Mode,
        /// Watch the current workspace and emit one result per revision.
        watch: bool,
        /// Emit JSON test report.
        json: bool,
    },
    /// `slime build <file|pkg> [options]`
    Build {
        /// Source file or package directory / `slime.toml` path.
        file: String,
        /// Build target.
        target: BuildTarget,
        /// Emit a drop-in library instead of an executable/app.
        lib: bool,
        /// Link a live native AppKit or X11 window host (`--target native --window`).
        window: bool,
        /// Shipping profile (`--release`: strips dev/test/replay/HUD/scrubber).
        release: bool,
        /// Opt-in flight recording for `--release` builds (`0 B` linked when omitted).
        record: bool,
        /// Opt-in fault-injection barrier linking for `--target native` (`0 B` linked when omitted).
        fault_inject: bool,
        opt: Option<slime_llvm::OptLevel>,
        codegen_units: Option<usize>,
        target_cpu: slime_llvm::TargetCpu,
        target_triple: Option<String>,
        simd128: Option<bool>,
        host_allocator: bool,
        /// Emit native DWARF or a WebAssembly source map.
        debug: bool,
        /// Retain symbol tables in native `--release` executables (for auditing).
        no_strip: bool,
        /// Enforce `slime.lock` verification.
        locked: bool,
        /// Forbid non-local fetches.
        offline: bool,
        /// Emit `.slime.iface.json` package interface(s).
        emit_iface: bool,
        reuse: bool,
        /// Output directory or artifact path.
        out: Option<String>,
        /// Emit LLVM IR (`.ll`).
        emit_llvm: bool,
        /// Emit Naga shaders (`.wgsl`, `.spv`, `.msl`, `.hlsl`, `.manifest.json`).
        emit_shaders: bool,
        emit_glsl_es: bool,
        /// Use Y-up with a positive-height Vulkan viewport.
        spirv_y_up: bool,
        /// Emit Vulkan combined image samplers.
        spirv_combined_samplers: bool,
        emit_compute: bool,
        /// Bundle freestanding `.wasm` + WGSL + manifest + descriptor into a single `.html` app.
        bundle_html: bool,
        /// Strict decimal raw binary byte budget (e.g. `1000000`).
        budget_bytes: Option<u64>,
        /// Strict decimal gzipped byte budget.
        gzip_budget_bytes: Option<u64>,
        /// Override max raw binary budget (KiB, 1024-byte units).
        budget_kb: Option<f64>,
        /// Override max gzipped binary budget (KiB, 1024-byte units).
        gzip_budget_kb: Option<f64>,
        /// Emit JSON build & size report.
        json: bool,
    },
    /// Portable whole-file measurement for non-binary assets.
    AssetSize { path: String, raw_limit: Option<u64>, gzip_limit: Option<u64>, json: bool },
    /// `slime size <binary> [--ledger] [--diff <other>] [--budget-bytes N] [--budget-kb N] [--gzip-budget-kb N] [--json]`
    Size {
        /// Path to a WASM, ELF or thin 64-bit Mach-O binary.
        binary: String,
        /// Emit machine-readable decimal ByteLedger.
        ledger: bool,
        /// Compare against an older baseline binary.
        diff: Option<String>,
        /// Strict decimal raw byte budget (e.g. `1000000`).
        budget_bytes: Option<u64>,
        /// Strict decimal gzipped byte budget.
        gzip_budget_bytes: Option<u64>,
        /// Max raw size budget (KiB).
        budget_kb: Option<f64>,
        /// Max gzipped size budget (KiB).
        gzip_budget_kb: Option<f64>,
        /// Emit JSON size report.
        json: bool,
    },
    /// `slime inspect draw <file> [--json]`
    InspectDraw {
        /// Source file path.
        file: String,
        /// Emit JSON manifest & shader stats.
        json: bool,
    },
    /// `slime query <file> <query> [--offset N] [--json]`
    Query {
        /// Source file path.
        file: String,
        /// Query kind (`diagnostics`, `hover`, `definition`, `symbols`, `completions`, `references`, `stats`).
        query: String,
        /// Byte offset for cursor-based queries.
        offset: Option<u32>,
        /// Emit JSON (default for query).
        json: bool,
    },
    /// `slime dev <file> [--fn <name>] [--once | --watch] [--max-reloads N] [--allow-reset] [--json]`
    Dev {
        /// Source file path.
        file: String,
        /// Function to execute on startup and after each reload.
        func: Option<String>,
        /// Exit after initial compile/run.
        once: bool,
        /// Maximum watch reloads before exiting cleanly (0 = unlimited).
        max_reloads: usize,
        /// Permit a fresh JIT session when live layout changes.
        allow_reset: bool,
        /// Emit JSON telemetry lines.
        json: bool,
    },
    /// `slime replay <file> --tape <tape> [--tick N] [--init FN] [--step FN] [--params FN] [--json]`
    Replay {
        /// Source file path.
        file: String,
        /// Tape file path (`.tape` binary or JSON).
        tape: String,
        /// Optional tick to inspect (defaults to final tick).
        tick: Option<u32>,
        /// Optional initializer fn.
        init_fn: Option<String>,
        /// Optional step fn.
        step_fn: Option<String>,
        /// Optional params fn.
        params_fn: Option<String>,
        /// Emit JSON output.
        json: bool,
    },
    /// `slime branch <orig> --tape <tape> --after <tick> --candidate <edited> ...`
    Branch {
        /// Baseline source file.
        orig: String,
        /// Candidate edited source file.
        candidate: String,
        /// Tape file path.
        tape: String,
        /// Branch point tick (`0..=after` inherited).
        after_tick: u32,
        /// Optional initializer fn.
        init_fn: Option<String>,
        /// Optional step fn.
        step_fn: Option<String>,
        /// Optional baseline params fn.
        params_fn: Option<String>,
        /// Optional candidate params fn.
        candidate_params_fn: Option<String>,
        /// Optional field name to observe.
        observe: Option<String>,
        /// Emit JSON output.
        json: bool,
    },
    /// `slime compare <orig> <edited> --tape <tape> [--after <tick>] ...`
    Compare {
        /// Baseline source file.
        orig: String,
        /// Candidate edited source file.
        candidate: String,
        /// Tape file path.
        tape: String,
        /// Optional branch point tick (defaults to 0).
        after_tick: u32,
        /// Optional initializer fn.
        init_fn: Option<String>,
        /// Optional step fn.
        step_fn: Option<String>,
        /// Optional baseline params fn.
        params_fn: Option<String>,
        /// Optional candidate params fn.
        candidate_params_fn: Option<String>,
        /// Optional field name to observe.
        observe: Option<String>,
        /// Emit JSON output.
        json: bool,
    },
    /// `slime keep --replay <token> [--file <path>] [--name <test_name>] [--out <path> | --stdout]`
    KeepReplay {
        /// `slime-replay-v1:...` token emitted by a failing `forall` test.
        token: String,
        /// Optional source file override (defaults to module path recorded in token).
        file: Option<String>,
        /// Optional custom test name override.
        name: Option<String>,
        /// Optional output file path (prints to stdout if omitted or `--stdout`).
        out: Option<String>,
    },
    /// `slime keep <orig> --tape <tape> --candidate <edited> --after <tick> --out <test_out.slime>`
    Keep {
        /// Baseline source file.
        orig: String,
        /// Candidate edited source file.
        candidate: String,
        /// Tape file path.
        tape: String,
        /// Branch point tick.
        after_tick: u32,
        /// Output regression `.slime` file.
        out: String,
        /// Optional initializer fn.
        init_fn: Option<String>,
        /// Optional step fn.
        step_fn: Option<String>,
        /// Optional baseline params fn.
        params_fn: Option<String>,
        /// Optional candidate params fn.
        candidate_params_fn: Option<String>,
        /// Optional field name to observe.
        observe: Option<String>,
    },
    /// `slime lsp`
    Lsp,
    /// `slime gpu cost <file|pkg> [--json]`
    GpuCost { target: String, json: bool },
    /// `slime bind <header.h> --out <pkg_dir> [--name N] [--lib L] [--json]`
    Bind {
        header: String,
        out_dir: String,
        name: Option<String>,
        lib: Option<String>,
        json: bool,
    },
    /// `slime audit [<file|pkg>] [--json]`
    Audit { target: Option<String>, json: bool },
    /// `slime add <source> [--path DIR] [--rev REV] [--registry DIR] [--pubkey HEX] [--cap C]... [--allow-trusted] [--json]`
    Add {
        source: String,
        client_path: String,
        rev: Option<String>,
        registry: Option<String>,
        pubkey: Option<String>,
        caps: Vec<String>,
        allow_trusted: bool,
        json: bool,
    },
    /// `slime add --c <lib> [client_path] [--path DIR] [--name PKG] [--json]`
    AddC {
        lib_name: String,
        client_path: String,
        pkg_name: Option<String>,
        json: bool,
    },
    /// `slime publish [<pkg_dir>] --dry-run [--baseline OLD] [--json]`
    Publish {
        pkg_path: String,
        dry_run: bool,
        baseline: Option<String>,
        json: bool,
    },
    /// `slime package [<file|pkg>] [--format deb|appimage|appdir|nsis|app|all] [--name NAME] [--id ID] [--version VER] [--icon PATH] [--binary PATH] [--include PATH]... [--triple TRIPLE] [--out DIR] [--sign-cmd CMD] [--json]`
    Package(crate::package::PackageArgs),
    /// `slime open <file.slimerun> [--json]`
    Open { path: String, json: bool },
    /// `slime query <file.slimerun> <events|tasks|value|last-write> [--at STEP|crash] [--target SPEC] [--json]`
    QuerySlimerun {
        path: String,
        kind: String,
        at: Option<String>,
        target: Option<String>,
        json: bool,
    },
    /// `slime dap [<file.slimerun>]`
    Dap { path: Option<String> },
    /// `slime rewind <file.slimerun> [--request ID] [--at EVENT|commit] [--step-back N] [--json]`
    Rewind {
        path: String,
        request: Option<String>,
        at: Option<String>,
        step_back: usize,
        json: bool,
    },
    /// `slime prove <file.slimerun> [--candidate PKG | --source FILE] [--original FILE] [--expect CONTRACT|T:V] [--emit-test PATH] [--continue sim] [--sims N] [--json]`
    Prove {
        path: String,
        source: Option<String>,
        original: Option<String>,
        expect: Option<String>,
        emit_test: Option<String>,
        continue_sim: bool,
        sims: usize,
        json: bool,
    },
    /// `slime keep <file.slimerun> [--sims N] --name NAME --source FILE --expect T:V [--original FILE] [--out FILE] [--json]`
    KeepSlimerun {
        sims: usize,
        path: String,
        source: String,
        original: Option<String>,
        expect: String,
        name: String,
        out: Option<String>,
        json: bool,
    },
}

fn next_arg(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| format!("missing value for `{flag}`"))
}

fn parse_non_neg_f64(raw: &str, flag: &str) -> Result<f64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("invalid `{flag}`: empty value"));
    }
    let val: f64 = trimmed
        .parse()
        .map_err(|_| format!("invalid `{flag}` value `{raw}`"))?;
    if !val.is_finite() || val < 0.0 {
        return Err(format!("invalid `{flag}` value `{raw}` (must be finite >= 0)"));
    }
    Ok(val)
}

/// Parse CLI arguments (excluding `argv[0]`).
pub fn parse_args(args: &[String]) -> Result<Command, String> {
    let Some(sub) = args.first() else {
        return Ok(Command::Help);
    };
    let rest = &args[1..];
    if sub == "keep" && rest.first().is_some_and(|p| p.ends_with(".slimecase")) {
        let (opts,limit) = match rest {
            [args @ .., flag, n] if flag == "--max-opens" =>
                (args, Some(n.parse::<u64>().map_err(|_| "expected unsigned --max-opens")?)),
            _ => (rest, None),
        };
        return match opts {
            [path, flag, out] if flag == "--out" && out.ends_with(".slime") =>
                Ok(Command::KeepSource { path: path.clone(), out: out.clone(), limit }),
            _ => Err("usage: slime keep TEST.slimecase --out TEST.slime [--max-opens N]".into()),
        };
    }
    if sub == "keep" && rest.windows(2).any(|p| p[0] == "--out" && p[1].ends_with(".slimecase")) {
        let (args, reduce_with) = match rest {
            [args @ .., flag, candidate] if flag == "--reduce-with" => (args, Some(candidate.clone())),
            _ => (rest, None),
        };
        return match args {
            [path, exp, expect, flag, out] if exp == "--expect" && flag == "--out" && path.ends_with(".slimerun") =>
                Ok(Command::KeepCase { path: path.clone(), expect: expect.clone(), out: out.clone(), reduce_with }),
            _ => Err("usage: slime keep RUN.slimerun --expect CONTRACT --out TEST.slimecase [--reduce-with BAD]".into()),
        };
    }
    if sub == "test" && rest.first().is_some_and(|s| s.ends_with(".slimecase") || (s.ends_with(".slime") && rest.iter().any(|o| o == "--candidate"))) {
        let (opts, json) = match rest.split_last() {
            Some((last, opts)) if last == "--json" => (opts, true),
            _ => (rest, false),
        };
        return match opts {
            [path, offline, flag, candidate] if offline == "--offline" && flag == "--candidate" =>
                Ok(Command::TestCase { path: path.clone(), candidate: candidate.clone(), json }),
            _ => Err("usage: slime test TEST.slimecase --offline --candidate PATH [--json]".into()),
        };
    }

    if matches!(rest, [flag] if flag == "-h" || flag == "--help") {
        let prefix = format!("  {sub} ");
        let mut lines = HELP_TEXT.lines().skip_while(|s| !s.starts_with(&prefix));
        if let Some(first) = lines.next() {
            let mut usage = format!("slime {}", first.trim_start());
            for line in lines.take_while(|s| s.starts_with("    ")) {
                usage.push('\n');
                usage.push_str(line);
            }
            return Ok(Command::Usage(usage));
        }
    }
    match sub.as_str() {
        "-h" | "--help" | "help" => Ok(Command::Help),
        "-V" | "--version" | "version" => Ok(Command::Version),
        "lsp" => Ok(Command::Lsp),
        "yank" => match rest {
            [spec, flag, registry] if flag == "--registry" => {
                let (name, version) = spec.split_once('@').ok_or("expected name@version")?;
                Ok(Command::Yank {
                    name: name.to_owned(),
                    version: version.parse().map_err(|e| format!("invalid version: {e}"))?,
                    registry: registry.clone(),
                })
            }
            _ => Err("usage: slime yank NAME@VERSION --registry DIR".into()),
        },
        "restore" => match rest {
            [name] => Ok(Command::Restore { name: name.clone() }),
            _ => Err("usage: slime restore NAME".into()),
        },
        "vendor" => match rest {
            [source, flag, client] if flag == "--into" => Ok(Command::Vendor {
                source: source.clone(),
                client: client.clone(),
            }),
            _ => Err("usage: slime vendor <package> --into <client>".into()),
        },
        "new" => parse_new(rest),
        "ci" => crate::ci::CiArgs::parse(rest).map(Command::Ci),
        "map" => crate::map::MapArgs::parse(rest).map(Command::Map),
        "explain" => crate::explain::ExplainArgs::parse(rest).map(Command::Explain),
        "fix" => crate::fix::FixArgs::parse(rest).map(Command::Fix),
        "context" => crate::context::ContextArgs::parse(rest).map(Command::Context),
        "guide" => crate::guide::GuideArgs::parse(rest).map(Command::Guide),
        "mcp" => {
            if !rest.is_empty() {
                return Err(format!("unexpected option `{}` for `slime mcp`", rest[0]));
            }
            Ok(Command::Mcp)
        }
        "upgrade-diff" => crate::upgrade::UpgradeArgs::parse(rest).map(Command::UpgradeDiff),
        "check" => parse_check(rest),
        "fmt" => parse_fmt(rest),
        "run" => parse_run(rest),
        "test" => parse_test(rest),
        "build" => parse_build(rest),
        "size" => parse_size(rest),
        "inspect" => parse_inspect(rest),
        "query" => parse_query(rest),
        "dev" => parse_dev(rest),
        "replay" => parse_replay(rest),
        "branch" => parse_branch(rest),
        "compare" => parse_compare(rest),
        "keep" => parse_keep(rest),
        "gpu" => parse_gpu(rest),
        "bind" => parse_bind(rest),
        "audit" => parse_audit(rest),
        "add" => parse_add(rest),
        "publish" => parse_publish(rest),
        "package" => crate::package::PackageArgs::parse(rest).map(Command::Package),
        "open" => parse_open(rest),
        "dap" => parse_dap(rest),
        "diff" => crate::behavior_diff::DiffArgs::parse(rest).map(Command::BehaviorDiff),
        "rewind" => parse_rewind(rest),
        "prove" => parse_prove(rest),
        other => Err(format!("unknown subcommand `{other}` (run `slime --help`)")),
    }
}

fn parse_new(args: &[String]) -> Result<Command, String> {
    let mut name = None;
    let mut template = Scaffold::Project(ProjectTemplate::App);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--template" | "-t" => {
                let raw = next_arg(args, &mut i, "--template")?;
                template = Scaffold::parse(&raw)
                    .ok_or_else(|| format!("unknown template `{raw}` (expected app|game|lib|service|dispatch)"))?;
            }
            a if a.starts_with('-') => return Err(format!("unknown option `{a}` for `slime new`")),
            pos => {
                if name.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                name = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    let name = name.ok_or_else(|| "missing project <name> for `slime new`".to_owned())?;
    Ok(Command::New { name, template })
}

fn parse_u64_flag(raw: &str, flag: &str) -> Result<u64, String> {
    raw.trim()
        .parse::<u64>()
        .map_err(|_| format!("invalid `{flag}` value `{raw}` (expected non-negative integer bytes)"))
}

fn parse_check(args: &[String]) -> Result<Command, String> {
    let mut file = None;
    let mut locked = false;
    let mut offline = false;
    let mut watch = false;
    let mut stdin = false;
    let mut json = false;
    for a in args {
        match a.as_str() {
            "--locked" => locked = true,
            "--offline" => offline = true,
            "--watch" => watch = true,
            "--stdin" => stdin = true,
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime check`")),
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
    }
    if stdin && !(watch && json) {
        return Err("slime check --stdin requires --watch and --json".to_owned());
    }
    Ok(Command::Check {
        file: file.ok_or_else(|| "missing <file|pkg> for `slime check`".to_owned())?,
        watch,
        stdin,
        locked,
        offline,
        json,
    })
}

fn parse_fmt(args: &[String]) -> Result<Command, String> {
    let mut file = None;
    let mut check = false;
    let mut json = false;
    for a in args {
        match a.as_str() {
            "--check" => check = true,
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime fmt`")),
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
    }
    Ok(Command::Fmt {
        file: file.ok_or_else(|| "missing <file|dir|slime.toml> for `slime fmt`".to_owned())?,
        check,
        json,
    })
}

fn parse_run(args: &[String]) -> Result<Command, String> {
    let mut file = None;
    let mut func = None;
    let mut fn_args = Vec::new();
    let mut backend = RunBackend::Vm;
    let mut jit_verify = false;
    let mut save_run = None;
    let mut record_mode: Option<String> = None;
    let mut record_policy: Option<String> = None;
    let mut record_out: Option<String> = None;
    let mut record_clock = false;
    let mut no_record = false;
    let mut io_cfg = crate::cap_providers::RunIoConfig::default();
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--fn" => func = Some(next_arg(args, &mut i, "--fn")?),
            "--arg" => fn_args.push(next_arg(args, &mut i, "--arg")?),
            "--backend" => {
                let b = next_arg(args, &mut i, "--backend")?;
                backend = match b.as_str() {
                    "vm" => RunBackend::Vm,
                    "jit" => RunBackend::Jit,
                    "native" => RunBackend::Native,
                    _ => return Err(format!("unknown backend `{b}` (expected vm|jit|native)")),
                };
            }
            "--jit-verify" => jit_verify = true,
            "--save-run" => {
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with('-') && next.ends_with(".slimerun") {
                        i += 1;
                        save_run = Some(next.clone());
                    }
                }
                if save_run.is_none() {
                    save_run = Some(String::new());
                }
            }
            "--record" => {
                let mode = next_arg(args, &mut i, "--record")?;
                if !matches!(mode.as_str(), "off" | "failed" | "all") {
                    return Err(format!("invalid `--record` mode `{mode}` (expected off|failed|all)"));
                }
                record_mode = Some(mode);
            }
            "--record-policy" => record_policy = Some(next_arg(args, &mut i, "--record-policy")?),
            "--record-out" => record_out = Some(next_arg(args, &mut i, "--record-out")?),
            "--record-clock" => record_clock = true,
            "--no-record" => no_record = true,
            "--io-mode" => {
                let m = next_arg(args, &mut i, "--io-mode")?;
                io_cfg.mode = match m.as_str() {
                    "os" => crate::cap_providers::IoMode::Os,
                    "memory" => crate::cap_providers::IoMode::Memory,
                    "recorded" => crate::cap_providers::IoMode::Recorded,
                    _ => return Err(format!("invalid `--io-mode` `{m}` (expected os|memory|recorded)")),
                };
            }
            "--grant-fs" => {
                let root = next_arg(args, &mut i, "--grant-fs")?;
                io_cfg.fs_root = Some((std::path::PathBuf::from(root), false));
            }
            "--grant-fs-ro" => {
                if let Some((_, ro)) = io_cfg.fs_root.as_mut() {
                    *ro = true;
                } else {
                    return Err("--grant-fs-ro requires --grant-fs <dir>".to_owned());
                }
            }
            "--grant-net" => io_cfg.net_grant.push(next_arg(args, &mut i, "--grant-net")?),
            "--grant-db" => io_cfg.db_grant = Some(next_arg(args, &mut i, "--grant-db")?),
            "--record-io" => io_cfg.record_io = Some(std::path::PathBuf::from(next_arg(args, &mut i, "--record-io")?)),
            "--replay-io" => io_cfg.replay_io = Some(std::path::PathBuf::from(next_arg(args, &mut i, "--replay-io")?)),
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime run`")),
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    // A native process only has OS providers. Silently ignoring a requested
    // memory provider could turn a simulated write into a real one.
    if backend == RunBackend::Native
        && (io_cfg.mode != crate::cap_providers::IoMode::Os
            || io_cfg.record_io.is_some()
            || io_cfg.replay_io.is_some())
    {
        return Err("--backend native requires --io-mode os. Use --backend vm or jit for memory, --record-io or --replay-io".into());
    }
    if io_cfg.replay_io.is_some() && io_cfg.mode != crate::cap_providers::IoMode::Recorded {
        return Err("--replay-io requires --io-mode recorded".into());
    }
    if io_cfg.mode == crate::cap_providers::IoMode::Recorded && io_cfg.record_io.is_some() {
        return Err("--record-io requires --io-mode os or memory".into());
    }
    if io_cfg.mode != crate::cap_providers::IoMode::Recorded && !io_cfg.net_grant.is_empty() {
        io_cfg.net_grant()?;
    }
    if jit_verify && backend != RunBackend::Jit {
        return Err("--jit-verify requires --backend jit".to_owned());
    }
    if record_clock && (backend != RunBackend::Vm || no_record) {
        return Err("--record-clock requires VM recording".into());
    }
    if record_mode.as_deref() == Some("off") && (save_run.is_some() || record_clock) {
        return Err("--record off cannot be combined with --save-run or --record-clock".into());
    }
    Ok(Command::Run {
        record_clock,
        record_mode,
        record_policy,
        record_out,
        io_cfg,
        file: file.ok_or_else(|| "missing <file> for `slime run`".to_owned())?,
        func,
        args: fn_args,
        backend,
        jit_verify,
        save_run,
        no_record,
        json,
    })
}

#[test]
fn run_help_lists_and_demonstrates_every_parsed_option() {
    use std::collections::BTreeSet;

    let Command::Usage(help) = parse_args(&["run".into(), "--help".into()]).expect("run help") else {
        panic!("missing run help");
    };
    // Discover literal flags directly from parse_run, including aliases. A
    // second hand-maintained list could miss a new flag in both places.
    let parser = include_str!("args.rs")
        .split_once("fn parse_run(").expect("run parser").1
        .split_once("\n}").expect("end of run parser").0;
    let flags: BTreeSet<_> = parser.split('"')
        .filter(|s| s.starts_with("--") && !s.contains(char::is_whitespace))
        .collect();
    assert!(!flags.is_empty());
    let (usage, examples) = help.split_once("    Examples\n").expect("run examples");
    let listed: BTreeSet<_> = usage.split_ascii_whitespace()
        .map(|word| word.trim_matches(['[', ']']))
        .filter(|word| word.starts_with("--"))
        .collect();
    let mut shown = BTreeSet::new();
    for example in examples.lines().filter_map(|line| line.trim().strip_prefix("slime run ")) {
        let args: Vec<_> = example.split_ascii_whitespace().map(String::from).collect();
        parse_run(&args).unwrap_or_else(|e| panic!("invalid example {example}: {e}"));
        shown.extend(example.split_ascii_whitespace().filter(|word| word.starts_with("--")));
    }
    assert_eq!(flags, listed, "run usage and parser disagree");
    assert_eq!(flags, shown, "run examples and parser disagree");
}

#[test]
fn grant_fs_resets_read_only_for_subsequent_grant() {
    let parse = |raw: &[&str]| {
        let args: Vec<String> = raw.iter().map(|s| (*s).to_owned()).collect();
        match parse_run(&args).expect("parse_run") {
            Command::Run { io_cfg, .. } => io_cfg.fs_root,
            _ => panic!("expected Command::Run"),
        }
    };
    assert_eq!(
        parse(&["app.slime", "--grant-fs", "./a", "--grant-fs-ro", "--grant-fs", "./b"]),
        Some((std::path::PathBuf::from("./b"), false))
    );
    assert_eq!(
        parse(&["app.slime", "--grant-fs", "./a", "--grant-fs-ro"]),
        Some((std::path::PathBuf::from("./a"), true))
    );
    assert_eq!(
        parse(&["app.slime", "--grant-fs", "./a", "--grant-fs", "./b", "--grant-fs-ro"]),
        Some((std::path::PathBuf::from("./b"), true))
    );
}

fn parse_sims(args: &[String], i: &mut usize) -> Result<usize, String> {
    let raw = next_arg(args, i, "--sims")?;
    raw.parse().map_err(|_| format!("invalid `--sims` value `{raw}`"))
}

fn parse_test(args: &[String]) -> Result<Command, String> {
    let mut file = None;
    let mut filter = Vec::new();
    let mut max_steps = None;
    let mut jobs = None;
    let mut backend = TestBackend::Vm;
    let mut jit_verify = false;
    let mut gpu_oracle = false;
    let mut fuzz_cases: usize = 64;
    let mut seed: u64 = 0;
    let mut locked = false;
    let mut offline = false;
    let mut save_run = None;
    let mut no_record = false;
    let mut plan = Mode::Full;
    let mut all = false;
    let mut fresh = false;
    let mut watch = false;
    let mut sims = 0;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--sims" => sims = parse_sims(args, &mut i)?,
            "--filter" => filter.push(next_arg(args, &mut i, "--filter")?),
            "--max-steps" => {
                let value = next_arg(args, &mut i, "--max-steps")?;
                max_steps = Some(value.parse::<u64>().map_err(|_| "expected --max-steps N (0 disables the limit)")?);
            }
            "--jobs" => {
                let value = next_arg(args, &mut i, "--jobs")?;
                jobs = Some(value.parse::<usize>().ok().filter(|n| (1..=256).contains(n))
                    .ok_or("--jobs must be in 1..=256")?);
            }
            "--fuzz-cases" => {
                let raw = next_arg(args, &mut i, "--fuzz-cases")?;
                fuzz_cases = raw
                    .parse::<usize>()
                    .map_err(|_| format!("invalid `--fuzz-cases` `{raw}`"))?;
                if fuzz_cases == 0 {
                    return Err("`--fuzz-cases` must be at least 1".to_owned());
                }
            }
            "--seed" => {
                let raw = next_arg(args, &mut i, "--seed")?;
                seed = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid `--seed` `{raw}`"))?;
            }
            "--backend" => {
                let b = next_arg(args, &mut i, "--backend")?;
                backend = match b.as_str() {
                    "vm" => TestBackend::Vm,
                    "jit" => TestBackend::Jit,
                    _ => return Err(format!("unknown test backend `{b}` (expected vm|jit)")),
                };
            }
            "--jit-verify" => jit_verify = true,
            "--gpu-oracle" => gpu_oracle = true,
            "--locked" => locked = true,
            "--offline" => offline = true,
            "--save-run" => {
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with('-') && next.ends_with(".slimerun") {
                        i += 1;
                        save_run = Some(next.clone());
                    }
                }
                if save_run.is_none() {
                    save_run = Some(String::new());
                }
            }
            "--no-record" => no_record = true,
            "--all" => all = true,
            "--fresh" => fresh = true,
            "--watch" => watch = true,
            "--plan" | "--reuse" => {
                if plan != Mode::Full { return Err("choose either --plan or --reuse".into()); }
                plan = if args[i] == "--plan" { Mode::Observe } else { Mode::Reuse };
            }
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime test`")),
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    if jit_verify && backend != TestBackend::Jit {
        return Err("--jit-verify requires --backend jit".to_owned());
    }
    if backend == TestBackend::Vm {
        if jobs.is_some() {
            return Err("--jobs requires --backend jit".into());
        }
        if max_steps.is_none() {
            if let Some(value) = std::env::var_os("SLIME_VM_MAX_STEPS") {
                max_steps = Some(value.to_str().and_then(|s| s.parse().ok())
                    .ok_or("SLIME_VM_MAX_STEPS must be an unsigned integer")?);
            }
        }
    } else if max_steps.is_some() {
        return Err("--max-steps requires --backend vm".into());
    }
    if (all || fresh) && (!filter.is_empty() || plan != Mode::Full) {
        return Err("--all and --fresh require a full suite without --filter, --plan or --reuse".into());
    }
    if fresh && watch {
        return Err("--fresh requires a single clean invocation without --watch".into());
    }
    if sims > 0 && (backend != TestBackend::Vm || gpu_oracle || save_run.is_some()) {
        return Err("--sims requires VM tests without --gpu-oracle or --save-run".into());
    }
    Ok(Command::Test {
        sims,
        file: file.ok_or_else(|| "missing <file|pkg> for `slime test`".to_owned())?,
        filter,
        max_steps,
        jobs: jobs.unwrap_or(1),
        backend,
        jit_verify,
        gpu_oracle,
        fuzz_cases,
        seed,
        locked,
        offline,
        save_run,
        no_record,
        plan,
        watch,
        json,
    })
}

fn parse_build(args: &[String]) -> Result<Command, String> {
    let mut file = None;
    let mut target = BuildTarget::Native;
    let mut lib = false;
    let mut window = false;
    let mut release = false;
    let mut dev = false;
    let mut record = false;
    let mut fault_inject = false;
    let mut opt = None;
    let mut codegen_units: Option<Option<usize>> = None;
    let mut target_cpu = None;
    let mut target_triple: Option<String> = None;
    let mut simd128 = None;
    let mut host_allocator = false;
    let mut debug = false;
    let mut no_strip = false;
    let mut locked = false;
    let mut offline = false;
    let mut emit_iface = false;
    let mut reuse = false;
    let mut out = None;
    let mut emit_llvm = false;
    let mut emit_shaders = false;
    let mut emit_glsl_es = false;
    let mut spirv_y_up = None;
    let mut spirv_combined_samplers = false;
    let mut emit_compute = false;
    let mut bundle_html = false;
    let mut budget_bytes = None;
    let mut gzip_budget_bytes = None;
    let mut budget_kb = None;
    let mut gzip_budget_kb = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--target" | "--backend" => {
                let flag = args[i].clone();
                let t = next_arg(args, &mut i, &flag)?;
                target = match t.as_str() {
                    "native" => BuildTarget::Native,
                    "web" | "wasm" => BuildTarget::Web,
                    "web-worklet" | "worklet" => BuildTarget::WebWorklet,
                    "clap" => BuildTarget::Clap,
                    "c" => BuildTarget::C,
                    "swift" => BuildTarget::Swift,
                    "rust" => BuildTarget::Rust,
                    "windows-x86_64-msvc" | "msvc" => BuildTarget::WindowsX86_64Msvc,
                    _ => {
                        return Err(format!(
                            "unknown target `{t}` (expected native|web|web-worklet|clap|c|swift|rust|windows-x86_64-msvc)"
                        ))
                    }
                };
            }
            "--lib" => lib = true,
            "--window" => window = true,
            "--release" => release = true,
            "--record" | "--record-runtime" => record = true,
            "--fault-inject" => fault_inject = true,
            "--codegen-units" => {
                let raw = next_arg(args, &mut i, "--codegen-units")?;
                codegen_units = Some(match raw.as_str() {
                    "auto" => None,
                    _ => Some(
                        raw.parse::<usize>()
                            .ok()
                            .filter(|n| (1..=64).contains(n))
                            .ok_or("--codegen-units must be auto or 1..=64")?,
                    ),
                });
            }
            "--target-cpu" => {
                let value = next_arg(args, &mut i, "--target-cpu")?;
                target_cpu = Some(slime_llvm::TargetCpu::parse(&value).map_err(|e| e.message)?);
            }
            "--target-triple" => {
                let value = next_arg(args, &mut i, "--target-triple")?;
                if value.is_empty()
                    || !value.contains('-')
                    || !value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                {
                    return Err(format!("invalid target triple `{value}`"));
                }
                target_triple = Some(value);
            }
            "--simd128" => simd128 = Some(true),
            "--no-simd128" => simd128 = Some(false),
            "--host-allocator" => host_allocator = true,
            "--opt" => {
                let value = next_arg(args, &mut i, "--opt")?;
                opt = Some(match value.as_str() {
                    "size" => slime_llvm::OptLevel::Oz,
                    "speed" => slime_llvm::OptLevel::O3,
                    _ => return Err(format!("unknown optimization `{value}` (expected size|speed)")),
                });
            }
            "--debug" => debug = true,
            "--no-strip" => no_strip = true,
            "--dev" => dev = true,
            "--locked" => locked = true,
            "--offline" => offline = true,
            "--emit-iface" => emit_iface = true,
            "--reuse" => reuse = true,
            "--out" | "-o" => out = Some(next_arg(args, &mut i, "--out")?),
            "--emit-llvm" => emit_llvm = true,
            "--emit-shaders" => emit_shaders = true,
            "--emit-glsl-es" => emit_glsl_es = true,
            "--spirv-y-up" | "--spirv-y-down" => {
                let up = args[i] == "--spirv-y-up";
                if spirv_y_up.replace(up).is_some_and(|old| old != up) {
                    return Err("--spirv-y-up and --spirv-y-down are mutually exclusive".into());
                }
            }
            "--spirv-combined-samplers" => spirv_combined_samplers = true,
            "--emit-compute" => emit_compute = true,
            "--bundle-html" => bundle_html = true,
            "--budget-bytes" => {
                let raw = next_arg(args, &mut i, "--budget-bytes")?;
                budget_bytes = Some(parse_u64_flag(&raw, "--budget-bytes")?);
            }
            "--gzip-budget-bytes" => {
                let raw = next_arg(args, &mut i, "--gzip-budget-bytes")?;
                gzip_budget_bytes = Some(parse_u64_flag(&raw, "--gzip-budget-bytes")?);
            }
            "--budget-kb" | "--budget-kib" => {
                let raw = next_arg(args, &mut i, "--budget-kib")?;
                budget_kb = Some(parse_non_neg_f64(&raw, "--budget-kib")?);
            }
            "--gzip-budget-kb" | "--gzip-budget-kib" => {
                let raw = next_arg(args, &mut i, "--gzip-budget-kib")?;
                gzip_budget_kb = Some(parse_non_neg_f64(&raw, "--gzip-budget-kib")?);
            }
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime build`")),
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    let native_map = emit_compute && lib && simd128 == Some(true)
        && matches!(target, BuildTarget::Native | BuildTarget::C | BuildTarget::WindowsX86_64Msvc);
    if emit_glsl_es && !emit_shaders {
        return Err("--emit-glsl-es requires --emit-shaders".into());
    }
    if !emit_shaders && (spirv_y_up.is_some() || spirv_combined_samplers) {
        return Err("SPIR-V options require --emit-shaders".into());
    }
    if emit_compute && !native_map && (!lib || target != BuildTarget::Web) {
        return Err("--emit-compute requires --lib --target web or --lib --target native|c|windows-x86_64-msvc --simd128".into());
    }
    if host_allocator && target != BuildTarget::Web {
        return Err("--host-allocator requires --target web".into());
    }
    if simd128.is_some() && !native_map && !matches!(target, BuildTarget::Web | BuildTarget::WebWorklet) {
        return Err("--simd128/--no-simd128 requires --target web or web-worklet, or use --simd128 with --lib --emit-compute on native, c or windows-x86_64-msvc".into());
    }
    if target_cpu.is_some() && matches!(target, BuildTarget::Web | BuildTarget::WebWorklet) {
        return Err("--target-cpu is only supported on native targets (use --simd128 for web)".into());
    }
    let target_cpu = target_cpu.unwrap_or_default();
    if window && target != BuildTarget::Native {
        return Err("--window requires --target native".into());
    }
    if let Some(ref triple) = target_triple {
        if target != BuildTarget::Native {
            return Err("--target-triple requires --target native".into());
        }
        if window && slime_llvm::driver::is_cross_triple(triple) {
            return Err("--window requires the host target triple".into());
        }
        target_cpu.validate_for_triple(triple).map_err(|e| e.message)?;
    }
    if native_map && target == BuildTarget::WindowsX86_64Msvc
        && !matches!(target_cpu, slime_llvm::TargetCpu::Generic | slime_llvm::TargetCpu::X86_64V3)
    {
        return Err("Windows SIMD requires --target-cpu generic or x86-64-v3".into());
    }
    if bundle_html && target == BuildTarget::WebWorklet {
        return Err("--bundle-html is not supported with --target web-worklet".into());
    }
    if codegen_units.is_some() && (target != BuildTarget::Native || lib || window) {
        return Err("--codegen-units requires a native executable without --window".into());
    }
    let codegen_units = codegen_units.flatten();
    if dev && release {
        return Err("choose either --dev or --release".into());
    }
    if dev && target == BuildTarget::Native && opt.is_none() {
        opt = Some(slime_llvm::OptLevel::O0);
    } else if opt.is_some() && !release {
        return Err("--opt requires --release".into());
    }
    if record && target != BuildTarget::Native {
        return Err("--record requires --target native".into());
    }
    if no_strip && target != BuildTarget::Native {
        return Err("--no-strip requires --target native".into());
    }
    if fault_inject && target != BuildTarget::Native {
        return Err("--fault-inject requires --target native".into());
    }
    if reuse && !(matches!(target, BuildTarget::C | BuildTarget::Rust | BuildTarget::Web | BuildTarget::WebWorklet) || (target == BuildTarget::Native && (lib || codegen_units != Some(1)))) {
        return Err("build --reuse requires --target web, web-worklet, c, rust or native --lib or --codegen-units > 1".into());
    }
    Ok(Command::Build {
        opt,
        codegen_units,
        target_cpu,
        target_triple,
        simd128,
        host_allocator,
        file: file.ok_or_else(|| "missing <file|pkg> for `slime build`".to_owned())?,
        target,
        lib,
        window,
        release,
        record,
        fault_inject,
        debug,
        no_strip,
        locked,
        offline,
        emit_iface,
        reuse,
        out,
        emit_llvm,
        emit_shaders,
        emit_glsl_es,
        spirv_y_up: spirv_y_up.unwrap_or(true),
        spirv_combined_samplers,
        emit_compute,
        bundle_html,
        budget_bytes,
        gzip_budget_bytes,
        budget_kb,
        gzip_budget_kb,
        json,
    })
}

fn parse_size(args: &[String]) -> Result<Command, String> {
    let mut asset = false;
    let mut binary = None;
    let mut why = false;
    let mut source = None;
    let mut target = None;
    let mut ledger = false;
    let mut diff = None;
    let mut budget_bytes = None;
    let mut gzip_budget_bytes = None;
    let mut budget_kb = None;
    let mut gzip_budget_kb = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--asset" if !asset => asset = true,
            "-" if binary.is_none() => binary = Some("-".into()),
            "--why" => why=true,
            "--source" => source=Some(next_arg(args,&mut i,"--source")?),
            "--target" => target=Some(next_arg(args,&mut i,"--target")?),
            "--ledger" => ledger = true,
            "--diff" => diff = Some(next_arg(args, &mut i, "--diff")?),
            "--budget-bytes" => {
                let raw = next_arg(args, &mut i, "--budget-bytes")?;
                budget_bytes = Some(parse_u64_flag(&raw, "--budget-bytes")?);
            }
            "--gzip-budget-bytes" => {
                let raw = next_arg(args, &mut i, "--gzip-budget-bytes")?;
                gzip_budget_bytes = Some(parse_u64_flag(&raw, "--gzip-budget-bytes")?);
            }
            "--budget-kb" | "--budget-kib" => {
                let raw = next_arg(args, &mut i, "--budget-kib")?;
                budget_kb = Some(parse_non_neg_f64(&raw, "--budget-kib")?);
            }
            "--gzip-budget-kb" | "--gzip-budget-kib" => {
                let raw = next_arg(args, &mut i, "--gzip-budget-kib")?;
                gzip_budget_kb = Some(parse_non_neg_f64(&raw, "--gzip-budget-kib")?);
            }
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime size`")),
            pos => {
                if binary.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                binary = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    if asset {
        if why || ledger || diff.is_some() || source.is_some() || target.is_some()
            || budget_kb.is_some() || gzip_budget_kb.is_some() {
            return Err("--asset accepts only byte budgets and --json".into());
        }
        return Ok(Command::AssetSize {
            path: binary.ok_or("expected an asset path or - for stdin")?,
            raw_limit: budget_bytes,
            gzip_limit: gzip_budget_bytes,
            json,
        });
    }
    if binary.as_deref() == Some("-") {
        return Err("stdin requires --asset".into());
    }
    if why {
        if ledger || diff.is_some() || budget_bytes.is_some() || gzip_budget_bytes.is_some() || budget_kb.is_some() || gzip_budget_kb.is_some() {
            return Err("use --why separately from ledger, diff and budget checks".into());
        }
        return Ok(Command::Why {binary:binary.ok_or("missing binary")?, source, target, json});
    }
    if source.is_some() || target.is_some() {return Err("--source and --target require --why".into());}
    Ok(Command::Size {
        binary: binary.ok_or_else(|| "missing <binary> for `slime size`".to_owned())?,
        ledger,
        diff,
        budget_bytes,
        gzip_budget_bytes,
        budget_kb,
        gzip_budget_kb,
        json,
    })
}

fn parse_inspect(args: &[String]) -> Result<Command, String> {
    let Some(kind) = args.first() else {
        return Err("missing inspect subcommand (expected `draw` or `layout`)".to_owned());
    };
    if kind == "layout" {
        let (mut file, mut name, mut target, mut json)=(None,None,String::from("native"),false);
        let mut i=1;
        while i<args.len() {
            match args[i].as_str() {
                "--type"=>name=Some(next_arg(args,&mut i,"--type")?),
                "--target"=>target=next_arg(args,&mut i,"--target")?,
                "--json"=>json=true,
                path if !path.starts_with('-') && file.is_none()=>file=Some(path.to_owned()),
                bad=>return Err(format!("unexpected layout argument `{bad}`")),
            }
            i+=1;
        }
        return Ok(Command::Layout{file:file.ok_or("missing file")?, name:name.ok_or("missing --type")?,target,json});
    }
    if kind != "draw" {
        return Err(format!("unknown inspect target `{kind}` (expected `draw` or `layout`)"));
    }
    let mut file = None;
    let mut json = false;
    for a in &args[1..] {
        match a.as_str() {
            "--json" => json = true,
            f if f.starts_with('-') => {
                return Err(format!("unknown option `{f}` for `slime inspect draw`"));
            }
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
    }
    Ok(Command::InspectDraw {
        file: file.ok_or_else(|| "missing <file> for `slime inspect draw`".to_owned())?,
        json,
    })
}

fn parse_query(args: &[String]) -> Result<Command, String> {
    if args.first().is_some_and(|a| a.ends_with(".slimerun")) {
        let path = args[0].clone();
        let mut kind = None;
        let mut at = None;
        let mut target = None;
        let mut json = false;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--at" => at = Some(next_arg(args, &mut i, "--at")?),
                "--target" => target = Some(next_arg(args, &mut i, "--target")?),
                "--json" => json = true,
                f if f.starts_with('-') => {
                    return Err(format!("unknown option `{f}` for `slime query <.slimerun>`"));
                }
                p => {
                    if kind.is_some() {
                        return Err(format!("unexpected extra argument `{p}`"));
                    }
                    kind = Some(p.to_owned());
                }
            }
            i += 1;
        }
        return Ok(Command::QuerySlimerun {
            path,
            kind: kind.ok_or_else(|| "missing query kind (events|tasks|value|last-write)".to_owned())?,
            at,
            target,
            json,
        });
    }
    let mut pos = Vec::new();
    let mut offset = None;
    let mut json = false;
    let mut func=None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--fn"=>func=Some(next_arg(args,&mut i,"--fn")?),
            "--explain-allocation"=>pos.push("explain-allocation".to_owned()),
            "--offset" => {
                let raw = next_arg(args, &mut i, "--offset")?;
                let v: u32 = raw
                    .parse()
                    .map_err(|_| format!("invalid `--offset` value `{raw}`"))?;
                offset = Some(v);
            }
            "--json" => json = true,
            f if f.starts_with('-') => {
                return Err(format!("unknown option `{f}` for `slime query`"));
            }
            p => pos.push(p.to_owned()),
        }
        i += 1;
    }
    if pos.len() != 2 {
        return Err("usage: slime query <file> <diagnostics|hover|definition|symbols|completions|references|stats> [--offset N] [--json]".to_owned());
    }
    if pos[1]=="explain-allocation" {
        return Ok(Command::Allocation{file:pos[0].clone(),func,offset,json});
    }
    if func.is_some() {return Err("--fn requires explain-allocation".into());}
    Ok(Command::Query {
        file: pos[0].clone(),
        query: pos[1].clone(),
        offset,
        json:true,
    })
}

fn parse_dev(args: &[String]) -> Result<Command, String> {
    let mut file = None;
    let mut func = None;
    let mut once = false;
    let mut max_reloads = 0usize;
    let mut allow_reset = false;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--fn" => func = Some(next_arg(args, &mut i, "--fn")?),
            "--once" => once = true,
            "--watch" => once = false,
            "--allow-reset" => allow_reset = true,
            "--max-reloads" => {
                let raw = next_arg(args, &mut i, "--max-reloads")?;
                max_reloads = raw
                    .parse()
                    .map_err(|_| format!("invalid `--max-reloads` value `{raw}`"))?;
            }
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime dev`")),
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    Ok(Command::Dev {
        file: file.ok_or_else(|| "missing <file> for `slime dev`".to_owned())?,
        func,
        once,
        max_reloads,
        allow_reset,
        json,
    })
}

fn parse_replay(args: &[String]) -> Result<Command, String> {
    let mut file = None;
    let mut tape = None;
    let mut tick = None;
    let mut init_fn = None;
    let mut step_fn = None;
    let mut params_fn = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--tape" => tape = Some(next_arg(args, &mut i, "--tape")?),
            "--tick" => {
                let raw = next_arg(args, &mut i, "--tick")?;
                tick = Some(raw.parse::<u32>().map_err(|_| format!("invalid `--tick` `{raw}`"))?);
            }
            "--init" => init_fn = Some(next_arg(args, &mut i, "--init")?),
            "--step" => step_fn = Some(next_arg(args, &mut i, "--step")?),
            "--params" => params_fn = Some(next_arg(args, &mut i, "--params")?),
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime replay`")),
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    Ok(Command::Replay {
        file: file.ok_or_else(|| "missing <file> for `slime replay`".to_owned())?,
        tape: tape.ok_or_else(|| "missing `--tape <path>` for `slime replay`".to_owned())?,
        tick,
        init_fn,
        step_fn,
        params_fn,
        json,
    })
}

fn parse_branch(args: &[String]) -> Result<Command, String> {
    let mut orig = None;
    let mut candidate = None;
    let mut tape = None;
    let mut after_tick = None;
    let mut init_fn = None;
    let mut step_fn = None;
    let mut params_fn = None;
    let mut candidate_params_fn = None;
    let mut observe = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--tape" => tape = Some(next_arg(args, &mut i, "--tape")?),
            "--candidate" => candidate = Some(next_arg(args, &mut i, "--candidate")?),
            "--after" => {
                let raw = next_arg(args, &mut i, "--after")?;
                after_tick = Some(raw.parse::<u32>().map_err(|_| format!("invalid `--after` `{raw}`"))?);
            }
            "--init" => init_fn = Some(next_arg(args, &mut i, "--init")?),
            "--step" => step_fn = Some(next_arg(args, &mut i, "--step")?),
            "--params" => params_fn = Some(next_arg(args, &mut i, "--params")?),
            "--candidate-params" => candidate_params_fn = Some(next_arg(args, &mut i, "--candidate-params")?),
            "--observe" => observe = Some(next_arg(args, &mut i, "--observe")?),
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime branch`")),
            pos => {
                if orig.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                orig = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    Ok(Command::Branch {
        orig: orig.ok_or_else(|| "missing <orig.slime> for `slime branch`".to_owned())?,
        candidate: candidate.ok_or_else(|| "missing `--candidate <edited.slime>` for `slime branch`".to_owned())?,
        tape: tape.ok_or_else(|| "missing `--tape <path>` for `slime branch`".to_owned())?,
        after_tick: after_tick.ok_or_else(|| "missing `--after <tick>` for `slime branch`".to_owned())?,
        init_fn,
        step_fn,
        params_fn,
        candidate_params_fn,
        observe,
        json,
    })
}

fn parse_compare(args: &[String]) -> Result<Command, String> {
    let mut pos = Vec::new();
    let mut tape = None;
    let mut after_tick = 0u32;
    let mut init_fn = None;
    let mut step_fn = None;
    let mut params_fn = None;
    let mut candidate_params_fn = None;
    let mut observe = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--tape" => tape = Some(next_arg(args, &mut i, "--tape")?),
            "--after" => {
                let raw = next_arg(args, &mut i, "--after")?;
                after_tick = raw.parse::<u32>().map_err(|_| format!("invalid `--after` `{raw}`"))?;
            }
            "--init" => init_fn = Some(next_arg(args, &mut i, "--init")?),
            "--step" => step_fn = Some(next_arg(args, &mut i, "--step")?),
            "--params" => params_fn = Some(next_arg(args, &mut i, "--params")?),
            "--candidate-params" => candidate_params_fn = Some(next_arg(args, &mut i, "--candidate-params")?),
            "--observe" => observe = Some(next_arg(args, &mut i, "--observe")?),
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime compare`")),
            p => pos.push(p.to_owned()),
        }
        i += 1;
    }
    if pos.len() != 2 {
        return Err("usage: slime compare <orig.slime> <edited.slime> --tape <tape> [--after N] [--observe FIELD] [--json]".to_owned());
    }
    Ok(Command::Compare {
        orig: pos[0].clone(),
        candidate: pos[1].clone(),
        tape: tape.ok_or_else(|| "missing `--tape <path>` for `slime compare`".to_owned())?,
        after_tick,
        init_fn,
        step_fn,
        params_fn,
        candidate_params_fn,
        observe,
        json,
    })
}

fn parse_keep(args: &[String]) -> Result<Command, String> {
    if args.first().is_some_and(|a| a.ends_with(".slimerun")) {
        let path = args[0].clone();
        let mut source = None;
        let mut original = None;
        let mut expect = None;
        let mut name = None;
        let mut out = None;
        let mut sims = 0;
        let mut json = false;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--sims" => sims = parse_sims(args, &mut i)?,
                "--source" => source = Some(next_arg(args, &mut i, "--source")?),
                "--original" => original = Some(next_arg(args, &mut i, "--original")?),
                "--expect" => expect = Some(next_arg(args, &mut i, "--expect")?),
                "--name" => name = Some(next_arg(args, &mut i, "--name")?),
                "--out" | "-o" => out = Some(next_arg(args, &mut i, "--out")?),
                "--json" => json = true,
                f if f.starts_with('-') => {
                    return Err(format!("unknown option `{f}` for `slime keep <.slimerun>`"));
                }
                p => return Err(format!("unexpected extra argument `{p}`")),
            }
            i += 1;
        }
        return Ok(Command::KeepSlimerun {
            sims,
            path,
            original,
            source: source.ok_or_else(|| "missing `--source FILE` for `slime keep`".to_owned())?,
            expect: expect.ok_or_else(|| "missing `--expect T:V` for `slime keep`".to_owned())?,
            name: name.ok_or_else(|| "missing `--name <test_name>` for `slime keep`".to_owned())?,
            out,
            json,
        });
    }
    if args.iter().any(|a| a == "--replay") {
        let mut token = None;
        let mut file = None;
        let mut name = None;
        let mut out = None;
        let mut stdout = false;
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--replay" => token = Some(next_arg(args, &mut i, "--replay")?),
                "--file" => file = Some(next_arg(args, &mut i, "--file")?),
                "--name" => name = Some(next_arg(args, &mut i, "--name")?),
                "--out" | "-o" => out = Some(next_arg(args, &mut i, "--out")?),
                "--stdout" => stdout = true,
                f if f.starts_with('-') => {
                    return Err(format!("unknown option `{f}` for `slime keep --replay`"));
                }
                pos => return Err(format!("unexpected extra argument `{pos}` for `slime keep --replay`")),
            }
            i += 1;
        }
        if stdout && out.is_some() {
            return Err("cannot pass both `--stdout` and `--out` to `slime keep --replay`".to_owned());
        }
        return Ok(Command::KeepReplay {
            token: token.ok_or_else(|| "missing token after `--replay`".to_owned())?,
            file,
            name,
            out: if stdout { None } else { out },
        });
    }
    let mut orig = None;
    let mut candidate = None;
    let mut tape = None;
    let mut after_tick = None;
    let mut out = None;
    let mut init_fn = None;
    let mut step_fn = None;
    let mut params_fn = None;
    let mut candidate_params_fn = None;
    let mut observe = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--tape" => tape = Some(next_arg(args, &mut i, "--tape")?),
            "--candidate" => candidate = Some(next_arg(args, &mut i, "--candidate")?),
            "--after" => {
                let raw = next_arg(args, &mut i, "--after")?;
                after_tick = Some(raw.parse::<u32>().map_err(|_| format!("invalid `--after` `{raw}`"))?);
            }
            "--out" | "-o" => out = Some(next_arg(args, &mut i, "--out")?),
            "--init" => init_fn = Some(next_arg(args, &mut i, "--init")?),
            "--step" => step_fn = Some(next_arg(args, &mut i, "--step")?),
            "--params" => params_fn = Some(next_arg(args, &mut i, "--params")?),
            "--candidate-params" => candidate_params_fn = Some(next_arg(args, &mut i, "--candidate-params")?),
            "--observe" => observe = Some(next_arg(args, &mut i, "--observe")?),
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime keep`")),
            pos => {
                if orig.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                orig = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    Ok(Command::Keep {
        orig: orig.ok_or_else(|| "missing <orig.slime> for `slime keep`".to_owned())?,
        candidate: candidate.ok_or_else(|| "missing `--candidate <edited.slime>` for `slime keep`".to_owned())?,
        tape: tape.ok_or_else(|| "missing `--tape <path>` for `slime keep`".to_owned())?,
        after_tick: after_tick.ok_or_else(|| "missing `--after <tick>` for `slime keep`".to_owned())?,
        out: out.ok_or_else(|| "missing `--out <path>` for `slime keep`".to_owned())?,
        init_fn,
        step_fn,
        params_fn,
        candidate_params_fn,
        observe,
    })
}

/// CLI help banner.
pub const HELP_TEXT: &str = concat!("Slime v", env!("CARGO_PKG_VERSION"), " — native + WebAssembly + unified CPU/GPU systems language toolchain

Usage: slime <command> [options]

Commands:
  vendor <package> --into <client>               Install a pinned source package offline
  yank NAME@VERSION --registry DIR               Withdraw a local registry version from new adds
  restore NAME                                   Restore an exact signed registry pin from slime.lock
  new <name> [--template app|game|lib|service|dispatch]   Scaffold a new Slime project
  package [file|pkg] [--format deb|appimage|appdir|nsis|app|all] [--name NAME]
                     [--id ID] [--version VER] [--description DESC] [--categories LIST]
                     [--icon PATH] [--binary PATH] [--include PATH]... [--triple TRIPLE]
                     [--no-window] [--out DIR] [--sign-cmd CMD] [--json]
                                                 Package a desktop app (.deb, AppImage, NSIS, .app)
  map [--sig] [--path DIR] [glob] [--json]       List packages, files, AST items, and signatures
  explain <E0xxx|E_*|topic> [--json]             Explain a compiler error code or language topic
  explain --list [--json]                        List all error codes and documentation topics
  explain codegen <file|pkg> --fn NAME [--target native|web|gpu] [--opt speed|size|none]
                  [--target-cpu generic|x86-64-v3|apple-m1|native]
                  [--simd128|--no-simd128] [--json]
                                                 Explain MIR, traps, allocs, SIMD, bytes, and GPU bindings
  check <file|pkg> [--locked] [--offline] [--watch [--stdin]] [--json]
      --watch --json --stdin emits startup, then one report per check line. EOF exits.
                                                 Parse, resolve, and type-check source or package
  ci --plan --base REV [--json]                  Report affected jobs and prerequisites in shadow mode
  fix <file|pkg> [--plan] [--edition 0.4|0.5] [--json]
                                                 Apply safe, verified compiler quick-fixes
  context <symbol|file:line> [--tokens N] [--path DIR|FILE] [--target native|web] [--json]
                                                 Emit token-budgeted semantic context slice
  guide [--section TOPIC] [--list] [--json]      Read embedded Slime Agent Guide (SKILL.md)
  mcp                                            Run zero-dep stdio MCP server (JSON-RPC 2.0)
  upgrade-diff <path> [--baseline OLD.wasm] [--json]
                                                 Audit v0.2/v0.3 compatibility and v0.4 upgrades
  upgrade-diff OLD NEW [--consumer DIR]... [--repin] [--json]
                                                 Check package changes and consumers (exit 3 on breakage)
  fmt <file|dir|slime.toml> [--check] [--json]   Format file or package canonically (or verify)
  run <file|pkg> [--fn F] [--arg T:V]... [--backend vm|jit|native] [--jit-verify] [--json]
                 [--record off|failed|all] [--record-policy TOML] [--record-out PATH]
                 [--record-clock] [--save-run [PATH]] [--no-record]
    Execute a function (default main on the VM). Recording is off by default.
    Host files, TCP and SQLite need explicit grants, even with uses { Fs, Net, Db }.
      --grant-fs DIR              Read and write beneath an existing directory
      --grant-fs-ro               Make the preceding --grant-fs read-only
      --grant-net SPEC            Allow loopback, 127.0.0.1:PORT, listen:IP:PORT|*, or connect:HOST:PORT|* (repeatable)
      --grant-db PATH             Allow one database, a directory ending in / or :memory:
      --io-mode os|memory|recorded   OS by default. Memory and replay require VM or JIT.
      --record-io PATH            Save provider responses for offline replay (VM or JIT)
      --replay-io PATH            Supply the transcript for --io-mode recorded
    Examples
      slime run write.slime --io-mode os --grant-fs ./data
      slime run read.slime --grant-fs ./data --grant-fs-ro
      slime run server.slime --grant-net 127.0.0.1:8080 --grant-db ./shop.db
      slime run demo.slime --io-mode memory --record-io calls.tsv
      slime run demo.slime --io-mode recorded --replay-io calls.tsv
      slime run math.slime --fn square --arg i32:7 --backend jit --jit-verify --json
      slime run demo.slime --record all --record-policy record.toml --record-out demo.slimerun
      slime run demo.slime --record-clock --save-run clock.slimerun
      slime run demo.slime --no-record
    For built executables set SLIME_GRANT_FS_ROOT, SLIME_GRANT_FS_RO=1,
    SLIME_GRANT_NET or SLIME_GRANT_DB in the process environment.
  test TEST.slimecase --offline --candidate PATH [--json]
  test TEST.slime --offline --candidate PATH [--json]
  keep TEST.slimecase --out TEST.slime [--max-opens N]
  test <file|pkg> [--sims N] [--watch] [--plan|--reuse|--all [--fresh]] [--filter PAT]... [--backend vm|jit] [--max-steps N] [--jobs N] [--jit-verify] [--gpu-oracle]
                  [--fuzz-cases N] [--seed S] [--locked] [--offline] [--json]
                                                 Run tests in VM/JIT, GPU oracle, and `forall` properties
                                                 --sims N requires N additional sibling orders per selected plain VM test
                                                 --plan predicts reuse and runs all requested tests
                                                 --reuse accepts eligible local VM passes
  build <file|pkg> [--target native|web|web-worklet|clap|c|swift|rust|windows-x86_64-msvc] [--lib] [--window]
                   [--release|--dev] [--debug] [--no-strip] [--opt size|speed] [--codegen-units auto|N]
                   [--target-cpu generic|x86-64-v3|apple-m1|native] [--target-triple TRIPLE]
                   [--simd128|--no-simd128 (web|web-worklet)] [--simd128 (native|c|windows-x86_64-msvc with --emit-compute)]
                   [--host-allocator (web)] [--record-runtime] [--fault-inject] [--locked] [--offline] [--emit-iface] [--reuse] [--out DIR]
                   [--emit-llvm] [--emit-shaders [--emit-glsl-es]] [--emit-compute] [--bundle-html] [--budget-bytes N]
                   [--spirv-y-up|--spirv-y-down] [--spirv-combined-samplers]
                   [--gzip-budget-bytes N] [--budget-kib N] [--gzip-budget-kib N] [--json]
                                                 Build native (AppKit/X11), Web, AudioWorklet, CLAP, C/MSVC, Swift, or Rust cartridge
                                                 --emit-glsl-es adds WebGL2 GLSL ES 3.00 and manifest bindings to --emit-shaders
                                                 --host-allocator raw exports take read-only slices as (ptr, len) and mut slices by reference
                                                 See docs/v0.3-wasm-memory.md for the ABI and __slime_trap_code
                                                 --reuse verifies local native, C, Rust or Wasm backend results
                                                 --emit-compute adds WebGPU/Wasm map bindings for --lib --target web
                                                 --emit-compute --simd128 adds native f32 maps for --lib --target native|c|windows-x86_64-msvc
  size <binary> [--ledger] [--diff OLD] [--budget-bytes N] [--gzip-budget-bytes N]
                [--budget-kib N] [--gzip-budget-kib N] [--json]
                                                 Inspect decimal bytes, ledger, or build diff
  size --asset FILE|- [--budget-bytes N] [--gzip-budget-bytes N] [--json]
                                                 Measure complete files using portable level-9 gzip
  size <binary> --why [--source FILE] [--target native|web] [--json]
  inspect layout <file|pkg> --type NAME [--target native|web] [--json]
  query <file|pkg> explain-allocation [--fn NAME] [--offset N] [--json]
  inspect draw <file> [--json]                   Inspect SoA draw bindings & Naga shaders
  query <file> <kind> [--offset N] [--json]      Incremental DB query for IDE/agent tooling
  dev <file> [--fn F] [--once|--watch] [--max-reloads N] [--allow-reset] [--json]
                                                 Live Cranelift hot-swap + Naga shader reload
  replay <file> --tape T [--tick N] [--init F] [--step F] [--params F] [--json]
                                                 Replay a recorded `.tape` and inspect tick N
  branch <orig> --tape T --after N --candidate C [--observe F] [--json]
                                                 Branch from tick N onto edited code & trace diff
  compare <orig> <edited> --tape T [--after N] [--observe F] [--json]
                                                 Diff baseline vs edited outcome over a `.tape`
  keep RUN.slimerun --expect CONTRACT --out TEST.slimecase [--reduce-with BAD]
  open TEST.slimecase [--json]   Inspect recorded order without running code
  keep <orig> --tape T --candidate C --after N --out OUT.slime [--observe F]
                                                 Emit a runnable `.slime` regression test
  keep --replay <token> [--file PATH] [--name NAME] [--out OUT.slime | --stdout]
                                                 Emit a `test \"...\"` snippet from a `forall` replay token
  keep <file.slimerun> [--sims N] --name NAME --source FILE --expect T:V [--original FILE] [--out FILE] [--json]
                                                 Verify a scalar regression test against both revisions
  open <file.slimerun> [--json]                  Inspect a `.slimerun` timeline summary
  query <file.slimerun> <events|tasks|value|last-write> [--at STEP|crash] [--target SPEC] [--json]
  dap [<file.slimerun>]                          Run Content-Length stdio DAP server
  diff BASE CANDIDATE --case FILE [--prefix FILE | --reduce FILE | --keep-baseline FILE] [--json]
                                                 Compare ordered VM observations
  rewind <file.slimerun> [--request ID] [--at EVENT|commit] [--step-back N] [--json]
                                                 Step backward and inspect recorded request state offline
  prove <file.slimerun> [--candidate PKG | --source FILE] [--original FILE] [--expect CONTRACT|T:V] [--emit-test PATH] [--continue sim] [--sims N] [--json]
                                                 Verify a candidate offline against recorded inputs and contract.
                                                 --sims N checks N alternative whole-task orders in the VM.
  gpu cost <file|pkg> [--json]                   Estimate GPU pass costs, bottlenecks & savings
  bind <header.h> --out DIR [--name N] [--lib L] [--json]
                                                 Generate safe Slime FFI bindings from C11 header
  audit [<file|pkg>] [--json]                    Audit `trusted` FFI packages and replay fidelity
  add <source> [--path DIR] [--rev REV] [--registry DIR] [--pubkey HEX] [--cap C]... [--allow-trusted] [--json]
                                                 Add pinned Git or signed registry package + Trust Card
  publish [<pkg_dir>] --dry-run [--baseline OLD] [--json]
                                                 Run pre-publish check, Trust Card & semver diff
  lsp                                            Run Slime LSP 3.17 server over stdio
");

fn parse_gpu(args: &[String]) -> Result<Command, String> {
    if args.first().map(String::as_str) != Some("cost") {
        return Err("usage: slime gpu cost <file|pkg> [--json]".to_owned());
    }
    let mut target = None;
    let mut json = false;
    for a in &args[1..] {
        match a.as_str() {
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime gpu cost`")),
            p => {
                if target.is_some() {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                target = Some(p.to_owned());
            }
        }
    }
    Ok(Command::GpuCost {
        target: target.ok_or_else(|| "missing <file|pkg> for `slime gpu cost`".to_owned())?,
        json,
    })
}

fn parse_bind(args: &[String]) -> Result<Command, String> {
    let mut header = None;
    let mut out_dir = None;
    let mut name = None;
    let mut lib = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" | "-o" => out_dir = Some(next_arg(args, &mut i, "--out")?),
            "--name" => name = Some(next_arg(args, &mut i, "--name")?),
            "--lib" | "--link" => lib = Some(next_arg(args, &mut i, "--link")?),
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime bind`")),
            p => {
                if header.is_some() {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                header = Some(p.to_owned());
            }
        }
        i += 1;
    }
    Ok(Command::Bind {
        header: header.ok_or_else(|| "missing <header.h> for `slime bind`".to_owned())?,
        out_dir: out_dir.ok_or_else(|| "missing `--out <pkg_dir>` for `slime bind`".to_owned())?,
        name,
        lib,
        json,
    })
}

fn parse_audit(args: &[String]) -> Result<Command, String> {
    let mut target = None;
    let mut json = false;
    for a in args {
        match a.as_str() {
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime audit`")),
            p => {
                if target.is_some() {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                target = Some(p.to_owned());
            }
        }
    }
    Ok(Command::Audit { target, json })
}

fn parse_add(args: &[String]) -> Result<Command, String> {
    let mut source = None;
    let mut c_lib = None;
    let mut pkg_name = None;
    let mut client_path = ".".to_owned();
    let mut has_path = false;
    let mut rev = None;
    let mut registry = None;
    let mut pubkey = None;
    let mut caps = Vec::new();
    let mut allow_trusted = false;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--c" => c_lib = Some(next_arg(args, &mut i, "--c")?),
            "--name" => pkg_name = Some(next_arg(args, &mut i, "--name")?),
            "--path" => {
                client_path = next_arg(args, &mut i, "--path")?;
                has_path = true;
            }
            "--rev" => rev = Some(next_arg(args, &mut i, "--rev")?),
            "--registry" => registry = Some(next_arg(args, &mut i, "--registry")?),
            "--pubkey" => pubkey = Some(next_arg(args, &mut i, "--pubkey")?),
            "--cap" => caps.push(next_arg(args, &mut i, "--cap")?),
            "--allow-trusted" => allow_trusted = true,
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime add`")),
            p => {
                if c_lib.is_some() {
                    if has_path {
                        return Err(format!("unexpected extra argument `{p}`"));
                    }
                    client_path = p.to_owned();
                    has_path = true;
                } else {
                    if source.is_some() {
                        return Err(format!("unexpected extra argument `{p}`"));
                    }
                    source = Some(p.to_owned());
                }
            }
        }
        i += 1;
    }
    if let Some(lib_name) = c_lib {
        if rev.is_some() || registry.is_some() || pubkey.is_some() || !caps.is_empty() || allow_trusted {
            return Err("`slime add --c` cannot be combined with `--rev`, `--registry`, `--pubkey`, `--cap`, or `--allow-trusted`".to_owned());
        }
        if let Some(src) = source {
            if has_path {
                return Err(format!("unexpected extra argument `{src}`"));
            }
            client_path = src;
        }
        return Ok(Command::AddC {
            lib_name,
            client_path,
            pkg_name,
            json,
        });
    }
    if pkg_name.is_some() {
        return Err("`--name` is only valid with `slime add --c <lib>`".to_owned());
    }
    Ok(Command::Add {
        source: source.ok_or_else(|| "missing <source> for `slime add`".to_owned())?,
        client_path,
        rev,
        registry,
        pubkey,
        caps,
        allow_trusted,
        json,
    })
}

fn parse_publish(args: &[String]) -> Result<Command, String> {
    let mut pkg_path = ".".to_owned();
    let mut has_path = false;
    let mut dry_run = false;
    let mut baseline = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dry-run" => dry_run = true,
            "--baseline" => baseline = Some(next_arg(args, &mut i, "--baseline")?),
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime publish`")),
            p => {
                if has_path {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                has_path = true;
                pkg_path = p.to_owned();
            }
        }
        i += 1;
    }
    Ok(Command::Publish {
        pkg_path,
        dry_run,
        baseline,
        json,
    })
}

fn parse_open(args: &[String]) -> Result<Command, String> {
    let mut path = None;
    let mut json = false;
    for a in args {
        match a.as_str() {
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime open`")),
            p => {
                if path.is_some() {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                path = Some(p.to_owned());
            }
        }
    }
    Ok(Command::Open {
        path: path.ok_or_else(|| "missing <file.slimerun> for `slime open`".to_owned())?,
        json,
    })
}

fn parse_dap(args: &[String]) -> Result<Command, String> {
    let mut path = None;
    for a in args {
        if a.starts_with('-') {
            return Err(format!("unknown option `{a}` for `slime dap`"));
        }
        if path.is_some() {
            return Err(format!("unexpected extra argument `{a}`"));
        }
        path = Some(a.to_owned());
    }
    Ok(Command::Dap { path })
}

fn parse_rewind(args: &[String]) -> Result<Command, String> {
    let mut path = None;
    let mut request = None;
    let mut at = None;
    let mut step_back = 0usize;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--request" => request = Some(next_arg(args, &mut i, "--request")?),
            "--at" => at = Some(next_arg(args, &mut i, "--at")?),
            "--step-back" => {
                let raw = next_arg(args, &mut i, "--step-back")?;
                step_back = raw
                    .parse::<usize>()
                    .map_err(|_| format!("invalid `--step-back` `{raw}`"))?;
            }
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime rewind`")),
            p => {
                if path.is_some() {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                path = Some(p.to_owned());
            }
        }
        i += 1;
    }
    Ok(Command::Rewind {
        path: path.ok_or_else(|| "missing <file.slimerun> for `slime rewind`".to_owned())?,
        request,
        at,
        step_back,
        json,
    })
}

fn parse_prove(args: &[String]) -> Result<Command, String> {
    let mut path = None;
    let mut source = None;
    let mut original = None;
    let mut expect = None;
    let mut emit_test = None;
    let mut continue_sim = false;
    let mut sims = 0usize;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--original" => original = Some(next_arg(args, &mut i, "--original")?),
            "--expect" => expect = Some(next_arg(args, &mut i, "--expect")?),
            "--source" | "--candidate" => source = Some(next_arg(args, &mut i, "--candidate")?),
            "--emit-test" => emit_test = Some(next_arg(args, &mut i, "--emit-test")?),
            "--continue" => {
                let mode = next_arg(args, &mut i, "--continue")?;
                if mode != "sim" {
                    return Err(format!("unsupported `--continue` mode `{mode}` (expected `sim`)"));
                }
                continue_sim = true;
            }
            "--sims" => sims = parse_sims(args, &mut i)?,
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime prove`")),
            p => {
                if path.is_some() {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                path = Some(p.to_owned());
            }
        }
        i += 1;
    }
    Ok(Command::Prove {
        path: path.ok_or_else(|| "missing <file.slimerun> for `slime prove`".to_owned())?,
        source,
        original,
        expect,
        emit_test,
        continue_sim,
        sims,
        json,
    })
}
