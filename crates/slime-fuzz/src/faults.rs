//! Planted-fault campaign runner.
//!
//! The instrumented compiler binary built by `tools/fault_inject.py` selects one
//! fault at a time through `SLIME_FUZZ_FAULT=<id>`. For each fault the harness
//! runs the generated corpus (positive whole program, ownership rejections and
//! planned trap) through the pass-appropriate engines and counts a fault as
//! caught when the independent oracle disagrees or the compiler fails.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::generate::{
    generate_positive, generate_reject, generate_trap, generate_typed_ops_program,
};
use crate::model::{Oracle, Program, ProgramMode};
use crate::probes;
use crate::runner::check_gpu_shaders;
use crate::runner::{check_program, extract_json_string, extract_json_token, Engine, RunnerConfig};

/// One planted fault from the instrumented catalog.
#[derive(Clone, Debug)]
pub struct FaultSpec {
    /// Runtime selector (`F001`, ...).
    pub id: String,
    /// Compiler pass or crate group.
    pub pass: String,
    /// Relative source file path.
    pub file: String,
    /// 1-based source line of the planted fault.
    pub line: u32,
    /// Human-readable description of the fault.
    pub description: String,
}

/// Campaign configuration.
#[derive(Clone, Debug)]
pub struct FaultCampaignConfig {
    /// Instrumented `slime` binary with all faults selectable by env var.
    pub fault_bin: PathBuf,
    /// Catalog JSON emitted by `fault_inject.py`.
    pub catalog: PathBuf,
    /// Work directory for generated programs and build artifacts.
    pub work_dir: PathBuf,
    /// Generator seed.
    pub seed: u64,
    /// Per-invocation timeout.
    pub timeout: Duration,
    /// Optional single fault id filter.
    pub only: Option<String>,
}

/// One fault result.
#[derive(Clone, Debug)]
pub struct FaultRow {
    /// Fault specification.
    pub fault: FaultSpec,
    /// True when the generator detected the fault.
    pub caught: bool,
    /// Engine or corpus component that detected it.
    pub detector: String,
    /// Detail of the first disagreement.
    pub detail: String,
    /// Elapsed milliseconds.
    pub elapsed_ms: f64,
}

/// Summary of a campaign.
#[derive(Clone, Debug)]
pub struct FaultSummary {
    /// Seed used to generate the corpus.
    pub seed: u64,
    /// Total faults evaluated.
    pub total: usize,
    /// Caught faults.
    pub caught: usize,
    /// Per-row results.
    pub rows: Vec<FaultRow>,
    /// Total elapsed milliseconds.
    pub elapsed_ms: f64,
}

impl FaultSummary {
    /// Keep misses visible per compiler pass, even when the aggregate passes.
    pub fn qualify(&self) -> Result<(), String> {
        let mut errors = Vec::new();
        for pass in [
            "syntax",
            "hir",
            "checker",
            "diagnostics",
            "lower",
            "mir",
            "vm",
            "llvm",
            "cranelift",
            "gpu",
        ] {
            let rows = self.rows.iter().filter(|r| r.fault.pass == pass);
            let total = rows.clone().count();
            let caught = rows.filter(|r| r.caught).count();
            println!("{pass}: {caught}/{total}");
            if total < 200 || 100 * caught < 95 * total {
                errors.push(format!("{pass} {caught}/{total}"));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(format!("insufficient coverage for {}", errors.join(", ")))
        }
    }

    /// Percentage of planted faults caught.
    pub fn percent(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            100.0 * self.caught as f64 / self.total as f64
        }
    }
}

/// Parses the catalog JSON emitted by `fault_inject.py` without external deps.
pub fn load_catalog(path: &Path) -> Result<Vec<FaultSpec>, String> {
    Ok(routed_catalog(path)?
        .into_iter()
        .map(|(fault, _)| fault)
        .collect())
}

fn routed_catalog(path: &Path) -> Result<Vec<(FaultSpec, String)>, String> {
    let mut ids = std::collections::BTreeSet::new();
    let text = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut faults = Vec::new();
    let mut rest = text.as_str();
    while let Some(start) = rest.find("\"id\":") {
        let obj_rest = &rest[start..];
        let Some(end) = obj_rest.find('}') else { break };
        let chunk = &obj_rest[..end];
        let id = extract_json_string(chunk, "id").ok_or("catalog object missing id")?;
        let pass = extract_json_string(chunk, "pass").unwrap_or_default();
        let file = extract_json_string(chunk, "file").unwrap_or_default();
        let line = extract_json_token(chunk, "line")
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(0);
        let description = extract_json_string(chunk, "description").unwrap_or_default();
        if !ids.insert(id.clone()) {
            return Err(format!("duplicate fault {id}"));
        }
        let probe = extract_json_string(chunk, "probe").unwrap_or_default();
        faults.push((
            FaultSpec {
                id,
                pass,
                file,
                line,
                description,
            },
            probe,
        ));
        rest = &obj_rest[end + 1..];
    }
    if faults.is_empty() {
        return Err(format!("no faults parsed from {}", path.display()));
    }
    Ok(faults)
}

fn make_config(
    fault_bin: &Path,
    work_dir: &Path,
    fault_id: &str,
    engines: Vec<Engine>,
    timeout: Duration,
) -> RunnerConfig {
    RunnerConfig {
        slime: fault_bin.to_path_buf(),
        work_dir: work_dir.to_path_buf(),
        engines,
        timeout,
        env: vec![("SLIME_FUZZ_FAULT".to_owned(), fault_id.to_owned())],
    }
}

fn verdict_detail(verdict: &crate::runner::ProgramVerdict) -> String {
    match &verdict.verdict {
        crate::runner::Verdict::Pass => String::new(),
        crate::runner::Verdict::Fail(detail) => detail.clone(),
    }
}

/// Builds the canonical corpus: one whole positive program, every planted
/// ownership refusal template and one planned-trap program.
pub fn build_corpus(seed: u64) -> Result<Vec<Program>, String> {
    let mut programs = Vec::new();
    programs.push(generate_positive(seed, 1)?);
    for kind in 0..crate::generate::reject_template_count() {
        programs.push(generate_reject(
            seed.wrapping_add(kind as u64 * 7919),
            seed.wrapping_add(kind as u64 + 10),
            kind,
        )?);
    }
    programs.push(generate_trap(seed ^ 0x77, seed.wrapping_add(100))?);
    Ok(programs)
}

fn evaluate_fault(
    cfg: &FaultCampaignConfig,
    fault: &FaultSpec,
    corpus: &[Program],
    backend_probe: &Program,
) -> FaultRow {
    let start = Instant::now();
    let positive = &corpus[0];
    let mut caught = false;
    let mut detector = String::new();
    let mut detail = String::new();

    // Route each pass to the engine or oracle path that observes it. Backend
    // numeric faults are hit deterministically by a compact generated whole
    // program that exercises every operator width.
    let primary_engines: Vec<Engine> = match fault.pass.as_str() {
        "cranelift" => vec![Engine::Jit],
        "llvm" => vec![Engine::Native],
        "gpu" => vec![Engine::GpuOracle],
        "vm" => vec![Engine::Vm],
        _ => vec![Engine::Vm],
    };
    let probe_program = if matches!(fault.pass.as_str(), "vm" | "cranelift" | "llvm") {
        backend_probe
    } else {
        positive
    };
    let config = make_config(
        &cfg.fault_bin,
        &cfg.work_dir,
        &fault.id,
        primary_engines.clone(),
        cfg.timeout,
    );
    let verdict = check_program(&config, probe_program);
    if !verdict.is_pass() {
        caught = true;
        detector = format!("positive:{}", primary_engines[0].as_str());
        detail = verdict_detail(&verdict);
    }

    // Rejection checks observe checker/diagnostics faults that accept or
    // mis-report invalid ownership programs.
    if !caught && !matches!(fault.pass.as_str(), "vm" | "cranelift" | "llvm" | "gpu") {
        let reject_config = make_config(
            &cfg.fault_bin,
            &cfg.work_dir,
            &fault.id,
            vec![Engine::Check],
            cfg.timeout,
        );
        for (idx, program) in corpus.iter().enumerate().skip(1) {
            if program.mode != ProgramMode::Reject {
                continue;
            }
            let reject_verdict = check_program(&reject_config, program);
            if !reject_verdict.is_pass() {
                caught = true;
                detector = format!("reject:{}:{}", idx, fault.pass);
                detail = verdict_detail(&reject_verdict);
                break;
            }
        }
    }

    // Planned trap program catches lowerings that break bounds/diagnostics.
    if !caught && !matches!(fault.pass.as_str(), "vm" | "cranelift" | "llvm" | "gpu") {
        if let Some(trap) = corpus.iter().find(|p| p.mode == ProgramMode::Trap) {
            let trap_config = make_config(
                &cfg.fault_bin,
                &cfg.work_dir,
                &fault.id,
                vec![Engine::Vm],
                cfg.timeout,
            );
            let trap_verdict = check_program(&trap_config, trap);
            if !trap_verdict.is_pass() {
                caught = true;
                detector = "trap:vm".to_owned();
                detail = verdict_detail(&trap_verdict);
            }
        }
    }

    // If the pass-specific probe did not catch the fault, give the remaining
    // engines and the full-feature program a chance before recording a miss.
    if !caught {
        let remaining: Vec<Engine> =
            vec![Engine::Vm, Engine::Jit, Engine::Native, Engine::GpuOracle];
        let full_config = make_config(
            &cfg.fault_bin,
            &cfg.work_dir,
            &fault.id,
            remaining.clone(),
            cfg.timeout,
        );
        let full_verdict = check_program(&full_config, positive);
        if !full_verdict.is_pass() {
            caught = true;
            let first_failed = full_verdict
                .observations
                .iter()
                .find(|o| !o.passed)
                .map(|o| o.engine.as_str())
                .unwrap_or("engine");
            detector = format!("fallback:{first_failed}");
            detail = verdict_detail(&full_verdict);
        }
    }

    FaultRow {
        fault: fault.clone(),
        caught,
        detector,
        detail: detail.chars().take(500).collect(),
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
    }
}

struct Matrix {
    operators: Program,
    types: Program,
    literals: Program,
    shader: PathBuf,
    wgsl: Vec<u8>,
}

fn run_config(cfg: &FaultCampaignConfig, id: &str, engines: Vec<Engine>) -> RunnerConfig {
    make_config(&cfg.fault_bin, &cfg.work_dir, id, engines, cfg.timeout)
}

fn baseline(
    cfg: &FaultCampaignConfig,
    program: &Program,
    engines: Vec<Engine>,
) -> Result<(), String> {
    let verdict = check_program(&run_config(cfg, "", engines), program);
    if !verdict.is_pass() {
        return Err(format!(
            "unmutated program {} failed: {}",
            program.id,
            verdict_detail(&verdict)
        ));
    }
    Ok(())
}

impl Matrix {
    fn prepare(cfg: &FaultCampaignConfig) -> Result<Self, String> {
        let operators = probes::operators(cfg.seed)?;
        let types = probes::builtin_types(cfg.seed)?;
        let literals = probes::literals(cfg.seed)?;
        baseline(cfg, &operators, vec![Engine::Vm])?;
        baseline(cfg, &types, vec![Engine::Check])?;
        baseline(
            cfg,
            &literals,
            vec![Engine::Vm, Engine::Jit, Engine::Native],
        )?;
        let shader = cfg.work_dir.join("operators.slime");
        fs::write(&shader, probes::shader(cfg.seed)).map_err(|e| e.to_string())?;
        let config = run_config(cfg, "", vec![]);
        let wgsl = check_gpu_shaders(&config, &shader)?;
        if check_gpu_shaders(&config, &shader)? != wgsl {
            return Err("non-deterministic WGSL baseline".into());
        }
        Ok(Self {
            operators,
            types,
            literals,
            shader,
            wgsl,
        })
    }

    fn evaluate(
        &self,
        cfg: &FaultCampaignConfig,
        fault: &FaultSpec,
        probe: &str,
        corpus: &[Program],
    ) -> Result<FaultRow, String> {
        let started = Instant::now();
        let engine = match fault.pass.as_str() {
            "llvm" => Engine::Native,
            "cranelift" => Engine::Jit,
            "gpu" => Engine::GpuOracle,
            "diagnostics" | "checker" => Engine::Check,
            _ => Engine::Vm,
        };
        let config = run_config(cfg, &fault.id, vec![engine]);
        let detail = if probe == "shader" {
            match check_gpu_shaders(&config, &self.shader) {
                Ok(wgsl) if wgsl != self.wgsl => "operator changed emitted WGSL".to_owned(),
                Ok(_) => String::new(),
                Err(err) => err,
            }
        } else {
            let program = match probe {
                "operators" => &self.operators,
                "builtin" => &self.types,
                "literal" => &self.literals,
                code if code.starts_with('E') => corpus
                    .iter()
                    .find(|p| match &p.oracle {
                        Oracle::Reject { diagnostics, .. } => {
                            diagnostics.iter().any(|d| d.code == code)
                        }
                        _ => false,
                    })
                    .ok_or_else(|| format!("missing refusal probe for {code}"))?,
                other => return Err(format!("unknown probe {other}")),
            };
            verdict_detail(&check_program(&config, program))
        };
        Ok(FaultRow {
            fault: fault.clone(),
            caught: !detail.is_empty(),
            detector: format!("{probe}:{}", engine.as_str()),
            detail: detail.chars().take(500).collect(),
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    }
}

/// Run clean controls before trusting any mismatch from a selected mutation.
pub fn run_fault_campaign(cfg: &FaultCampaignConfig) -> Result<FaultSummary, String> {
    let faults = routed_catalog(&cfg.catalog)?;
    fs::create_dir_all(&cfg.work_dir).map_err(|e| format!("mkdir: {e}"))?;
    let corpus = build_corpus(cfg.seed)?;
    let backend_probe = generate_typed_ops_program(cfg.seed ^ 0xbeef, 900)?;
    let start = Instant::now();
    let matrix = Matrix::prepare(cfg)?;
    baseline(
        cfg,
        &backend_probe,
        vec![Engine::Vm, Engine::Jit, Engine::Native],
    )?;
    for program in &corpus {
        let engines = match program.mode {
            ProgramMode::Positive => {
                vec![Engine::Vm, Engine::Jit, Engine::Native, Engine::GpuOracle]
            }
            ProgramMode::Reject => vec![Engine::Check],
            ProgramMode::Trap => vec![Engine::Vm],
        };
        baseline(cfg, program, engines)?;
    }
    let mut rows = Vec::new();
    for (fault, probe) in &faults {
        if cfg.only.as_ref().is_some_and(|id| id != &fault.id) {
            continue;
        }
        let row = if probe.is_empty() {
            evaluate_fault(cfg, fault, &corpus, &backend_probe)
        } else {
            matrix.evaluate(cfg, fault, probe, &corpus)?
        };
        for error in [
            "spawn failed:",
            "wait failed:",
            "collect failed:",
            "fresh directory failed:",
            "read shader:",
            "mkdir ",
        ] {
            if row.detail.starts_with(error) || row.detail.contains(&format!(": {error}")) {
                return Err(format!(
                    "infrastructure error for {}: {}",
                    fault.id, row.detail
                ));
            }
        }
        if rows.len() % 50 == 0 || !row.caught {
            eprintln!("{} {} caught={}", fault.id, fault.pass, row.caught);
        }
        rows.push(row);
    }
    if rows.is_empty() {
        return Err("no matching fault".into());
    }
    let caught = rows.iter().filter(|r| r.caught).count();
    Ok(FaultSummary {
        seed: cfg.seed,
        total: rows.len(),
        caught,
        rows,
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
    })
}

/// Renders a compact TSV report with one line per fault.
pub fn render_tsv(summary: &FaultSummary) -> String {
    let mut out = String::from("id\tpass\tfile\tline\tcaught\tdetector\tdescription\tdetail\n");
    for row in &summary.rows {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            row.fault.id,
            row.fault.pass,
            row.fault.file,
            row.fault.line,
            if row.caught { "caught" } else { "MISSED" },
            row.detector.replace(['\t', '\n'], " "),
            row.fault.description.replace(['\t', '\n'], " "),
            row.detail.replace(['\t', '\n'], " "),
        ));
    }
    out
}

/// Renders a JSON summary with every row.
pub fn render_json(summary: &FaultSummary) -> String {
    let esc = |s: &str| -> String {
        let mut out = String::with_capacity(s.len());
        for ch in s.chars() {
            match ch {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\n' => out.push_str("\\n"),
                '\t' => out.push_str("\\t"),
                other => out.push(other),
            }
        }
        out
    };
    let mut out = format!(
        "{{\"seed\":{},\"total\":{},\"caught\":{},\"percent\":{:.2},\"elapsed_ms\":{:.1},\"rows\":[",
        summary.seed, summary.total, summary.caught, summary.percent(), summary.elapsed_ms
    );
    for (i, row) in summary.rows.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"id\":\"{}\",\"pass\":\"{}\",\"file\":\"{}\",\"line\":{},\"caught\":{},\"detector\":\"{}\",\"description\":\"{}\",\"detail\":\"{}\",\"elapsed_ms\":{:.1}}}",
            esc(&row.fault.id),
            esc(&row.fault.pass),
            esc(&row.fault.file),
            row.fault.line,
            row.caught,
            esc(&row.detector),
            esc(&row.fault.description),
            esc(&row.detail),
            row.elapsed_ms
        ));
    }
    out.push_str("]}\n");
    out
}
