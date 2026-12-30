//! Backend runner and verdict checker for generated programs.
//!
//! The runner drives the real `slime` compiler binary. It checks positive
//! programs on VM, Cranelift JIT, native LLVM, Wasm and the GPU oracle machine;
//! reject mode through `slime check`; and trap mode through runtime exit status.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::extra::{ExtraCheck, ExtraProgram};
use crate::model::{ExpectedDiagnostic, Oracle, Program, ProgramMode};

/// Execution engines the runner can exercise.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Engine {
    /// `slime-vm` MIR interpreter (`slime run --backend vm`).
    Vm,
    /// Cranelift JIT (`slime run --backend jit`).
    Jit,
    /// Native LLVM executable via `slime run --backend native`.
    Native,
    /// Freestanding `wasm32` library executed under Node.
    Wasm,
    /// `slime test --gpu-oracle` shader simulator plus test blocks.
    GpuOracle,
    /// `slime check` diagnostic check (used for reject mode).
    Check,
}

impl Engine {
    /// Short stable name used in reports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vm => "vm",
            Self::Jit => "jit",
            Self::Native => "native",
            Self::Wasm => "wasm",
            Self::GpuOracle => "gpu-oracle",
            Self::Check => "check",
        }
    }

    /// Parses a comma-separated engine list.
    pub fn parse_list(text: &str) -> Result<Vec<Engine>, String> {
        let mut out = Vec::new();
        for part in text.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let engine = match part {
                "vm" => Engine::Vm,
                "jit" => Engine::Jit,
                "native" => Engine::Native,
                "wasm" => Engine::Wasm,
                "gpu" | "gpu-oracle" => Engine::GpuOracle,
                "check" => Engine::Check,
                other => return Err(format!("unknown engine `{other}`")),
            };
            if !out.contains(&engine) {
                out.push(engine);
            }
        }
        if out.is_empty() {
            return Err("expected at least one engine".into());
        }
        Ok(out)
    }
}

/// Configuration for checking generated programs.
#[derive(Clone, Debug)]
pub struct RunnerConfig {
    /// Path to the compiled `slime` CLI.
    pub slime: PathBuf,
    /// Working directory for source and build outputs.
    pub work_dir: PathBuf,
    /// Engines to exercise for positive programs.
    pub engines: Vec<Engine>,
    /// Per-invocation timeout.
    pub timeout: Duration,
    /// Extra environment variables passed to every compiler invocation.
    pub env: Vec<(String, String)>,
}

impl RunnerConfig {
    /// Standard configuration exercising every available engine.
    pub fn full(slime: PathBuf, work_dir: PathBuf) -> Self {
        Self {
            slime,
            work_dir,
            engines: vec![
                Engine::Vm,
                Engine::Jit,
                Engine::Native,
                Engine::Wasm,
                Engine::GpuOracle,
            ],
            timeout: Duration::from_secs(60),
            env: Vec::new(),
        }
    }
}

fn compiler_command(config: &RunnerConfig, args: &[&str]) -> Command {
    let mut cmd = Command::new(&config.slime);
    cmd.args(args);
    for (key, value) in &config.env {
        cmd.env(key, value);
    }
    cmd
}

/// One engine observation.
#[derive(Clone, Debug)]
pub struct Observation {
    /// Engine name.
    pub engine: Engine,
    /// Whether this engine produced exactly the oracle answer.
    pub passed: bool,
    /// Elapsed milliseconds for this observation.
    pub ms: f64,
    /// Diagnostic text on failure.
    pub detail: String,
}

/// Failure classification for a program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Every requested engine agreed with the independent oracle.
    Pass,
    /// An engine disagreed or the compiler failed.
    Fail(String),
}

/// Complete verdict for one program.
#[derive(Clone, Debug)]
pub struct ProgramVerdict {
    /// Program identifier.
    pub program_id: u64,
    /// Mode that was checked.
    pub mode: ProgramMode,
    /// Per-engine observations.
    pub observations: Vec<Observation>,
    /// Overall verdict.
    pub verdict: Verdict,
}

impl ProgramVerdict {
    /// True when the program passed every oracle.
    pub fn is_pass(&self) -> bool {
        matches!(self.verdict, Verdict::Pass)
    }
}

/// Parses command output JSON string fields without external dependencies.
pub fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":");
    let start = json.find(&needle)? + needle.len();
    let rest = json[start..].trim_start();
    if !rest.starts_with('"') {
        return None;
    }
    let mut out = String::new();
    let mut chars = rest[1..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                '/' => out.push('/'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    let code = u32::from_str_radix(&hex, 16).ok()?;
                    out.push(char::from_u32(code)?);
                }
                other => {
                    out.push('\\');
                    out.push(other);
                }
            },
            other => out.push(other),
        }
    }
    None
}

/// Extracts the first JSON field occurrence as a raw boolean/number token.
pub fn extract_json_token(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":");
    let start = json.find(&needle)? + needle.len();
    let rest = json[start..].trim_start();
    let end = rest
        .find(|c: char| c == ',' || c == '}' || c == ']' || c.is_whitespace())
        .unwrap_or(rest.len());
    Some(rest[..end].to_owned())
}

fn run_with_timeout(cmd: &mut Command, timeout: Duration) -> Result<std::process::Output, String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("spawn failed: {e}"))?;
    // Drain both pipes while the child is alive. Waiting first can turn a
    // verbose but correct diagnostic into a spurious timeout.
    let stdout = child.stdout.take().ok_or("missing compiler stdout")?;
    let stderr = child.stderr.take().ok_or("missing compiler stderr")?;
    let drain = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes)
                .map(|_| bytes)
                .map_err(|e| format!("collect failed: {e}"))
        })
    };
    let output = drain(Box::new(stdout));
    let errors = drain(Box::new(stderr));
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return Ok(std::process::Output {
                    status,
                    stdout: output.join().map_err(|_| "stdout reader failed")??,
                    stderr: errors.join().map_err(|_| "stderr reader failed")??,
                })
            }
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(3)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(match result {
                    Err(e) => format!("wait failed: {e}"),
                    _ => format!("timed out after {} ms", timeout.as_millis()),
                });
            }
        }
    }
}

fn fresh_dir(parent: &Path, name: &str) -> Result<PathBuf, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let path = parent.join(format!(
            "{name}_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("fresh directory failed: {e}")),
        }
    }
}

fn write_file(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    fs::write(path, content).map_err(|e| format!("write {}: {e}", path.display()))
}

/// Checks a generated program against its independent oracle on all configured engines.
pub fn check_program(config: &RunnerConfig, program: &Program) -> ProgramVerdict {
    fs::create_dir_all(&config.work_dir).ok();
    let source_path = config
        .work_dir
        .join(format!("program_{}_{}.slime", program.id, program.seed));
    if let Err(err) = write_file(&source_path, &program.source) {
        return fail_verdict(program, "io", &err);
    }
    match &program.oracle {
        Oracle::Output { stdout, probe } => {
            check_positive(config, program, &source_path, stdout, *probe)
        }
        Oracle::Reject {
            diagnostics,
            check_run,
        } => check_reject(config, program, &source_path, diagnostics, *check_run),
        Oracle::Trap { code } => check_trap(config, program, &source_path, code),
    }
}

fn fail_verdict(program: &Program, engine: &str, detail: &str) -> ProgramVerdict {
    ProgramVerdict {
        program_id: program.id,
        mode: program.mode,
        observations: vec![Observation {
            engine: Engine::Check,
            passed: false,
            ms: 0.0,
            detail: format!("{engine}: {detail}"),
        }],
        verdict: Verdict::Fail(detail.to_owned()),
    }
}

fn check_positive(
    config: &RunnerConfig,
    program: &Program,
    source_path: &Path,
    expected_stdout: &str,
    expected_probe: i64,
) -> ProgramVerdict {
    let mut observations = Vec::new();
    for engine in &config.engines {
        let start = Instant::now();
        let result = match engine {
            Engine::Vm | Engine::Jit | Engine::Native => {
                let backend = match engine {
                    Engine::Vm => "vm",
                    Engine::Jit => "jit",
                    _ => "native",
                };
                let mut cmd = compiler_command(config, &[]);
                cmd.args([
                    "run",
                    source_path.to_str().unwrap_or(""),
                    "--no-record",
                    "--backend",
                    backend,
                ]);
                match run_with_timeout(&mut cmd, config.timeout) {
                    Ok(out) => {
                        let stdout = String::from_utf8_lossy(&out.stdout);
                        let stderr = String::from_utf8_lossy(&out.stderr);
                        if !out.status.success() {
                            Err(format!("exit {:?}: {}", out.status.code(), stderr.trim()))
                        } else if stdout.as_ref() != expected_stdout {
                            Err(format!(
                                "stdout mismatch: expected {:?}, got {:?}",
                                expected_stdout, stdout
                            ))
                        } else {
                            Ok(())
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            Engine::GpuOracle => {
                let mut cmd = compiler_command(config, &[]);
                cmd.args([
                    "test",
                    source_path.to_str().unwrap_or(""),
                    "--gpu-oracle",
                    "--backend",
                    "vm",
                    "--json",
                ]);
                let test_result = match run_with_timeout(&mut cmd, config.timeout) {
                    Ok(out) => {
                        let stdout = String::from_utf8_lossy(&out.stdout);
                        let stderr = String::from_utf8_lossy(&out.stderr);
                        if !out.status.success() {
                            Err(format!(
                                "gpu-oracle exit {:?}: {}",
                                out.status.code(),
                                stderr.trim()
                            ))
                        } else if !stdout.contains("\"failed\":0") {
                            Err(format!("gpu-oracle reported failure: {stdout}"))
                        } else if !stdout.contains("\"gpu_oracle\":true") {
                            Err(format!("gpu-oracle did not run shader oracle: {stdout}"))
                        } else {
                            Ok(())
                        }
                    }
                    Err(e) => Err(e),
                };
                match test_result {
                    Err(e) => Err(e),
                    Ok(()) => check_gpu_shaders(config, source_path).map(|_| ()),
                }
            }
            Engine::Wasm => check_wasm(config, source_path, expected_probe),
            Engine::Check => {
                let mut cmd = compiler_command(config, &[]);
                cmd.args(["check", source_path.to_str().unwrap_or(""), "--json"]);
                match run_with_timeout(&mut cmd, config.timeout) {
                    Ok(out) if out.status.success() => {
                        let stdout = String::from_utf8_lossy(&out.stdout);
                        if stdout.trim() == "[]" {
                            Ok(())
                        } else {
                            Err(format!("unexpected diagnostics: {stdout}"))
                        }
                    }
                    Ok(out) => Err(format!(
                        "check failed: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    )),
                    Err(e) => Err(e),
                }
            }
        };
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        observations.push(Observation {
            engine: *engine,
            passed: result.is_ok(),
            ms,
            detail: result.err().unwrap_or_default(),
        });
    }
    if observations.is_empty() {
        return fail_verdict(program, "engines", "no applicable engine");
    }
    let failures: Vec<String> = observations
        .iter()
        .filter(|o| !o.passed)
        .map(|o| format!("{}: {}", o.engine.as_str(), o.detail))
        .collect();
    let verdict = if failures.is_empty() {
        Verdict::Pass
    } else {
        Verdict::Fail(failures.join("; "))
    };
    ProgramVerdict {
        program_id: program.id,
        mode: program.mode,
        observations,
        verdict,
    }
}

pub(crate) fn check_gpu_shaders(
    config: &RunnerConfig,
    source_path: &Path,
) -> Result<Vec<u8>, String> {
    let out_dir = fresh_dir(&config.work_dir, "gpu")?;
    let mut cmd = compiler_command(config, &[]);
    cmd.args([
        "build",
        source_path.to_str().unwrap_or(""),
        "--lib",
        "--target",
        "web",
        "--release",
        "--emit-shaders",
        "--out",
        out_dir.to_str().unwrap_or(""),
    ]);
    let built = run_with_timeout(&mut cmd, config.timeout)?;
    if !built.status.success() {
        return Err(format!(
            "shader build failed: {}",
            String::from_utf8_lossy(&built.stderr).trim()
        ));
    }
    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("p");
    for ext in ["wgsl", "msl", "spv", "hlsl"] {
        let path = out_dir.join(format!("{stem}.{ext}"));
        if !path.is_file() || fs::metadata(&path).map(|m| m.len() == 0).unwrap_or(true) {
            return Err(format!(
                "missing or empty shader artifact {}",
                path.display()
            ));
        }
    }
    fs::read(out_dir.join(format!("{stem}.wgsl"))).map_err(|e| format!("read shader: {e}"))
}

fn check_wasm(
    config: &RunnerConfig,
    source_path: &Path,
    expected_probe: i64,
) -> Result<(), String> {
    let out_dir = fresh_dir(&config.work_dir, "wasm")?;
    let mut cmd = compiler_command(config, &[]);
    cmd.args([
        "build",
        source_path.to_str().unwrap_or(""),
        "--lib",
        "--target",
        "web",
        "--release",
        "--out",
        out_dir.to_str().unwrap_or(""),
    ]);
    let built = run_with_timeout(&mut cmd, config.timeout)?;
    if !built.status.success() {
        return Err(format!(
            "wasm build failed: {}",
            String::from_utf8_lossy(&built.stderr).trim()
        ));
    }
    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("p")
        .replace('-', "_");
    let wasm = out_dir.join(format!("{stem}.wasm"));
    if !wasm.is_file() {
        return Err(format!("missing wasm artifact {}", wasm.display()));
    }
    let script = "const fs=require('fs');const p=process.argv[1];const m=new WebAssembly.Module(fs.readFileSync(p));const i=new WebAssembly.Instance(m);const v=i.exports.probe();console.log(String(v));";
    let mut node = Command::new("node");
    node.args(["-e", script, wasm.to_str().unwrap_or("")]);
    let run = run_with_timeout(&mut node, config.timeout)?;
    if !run.status.success() {
        return Err(format!(
            "wasm execution failed: {}",
            String::from_utf8_lossy(&run.stderr).trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&run.stdout);
    let text = stdout.trim();
    if text != expected_probe.to_string() {
        return Err(format!(
            "wasm probe mismatch: expected {expected_probe}, got {text}"
        ));
    }
    Ok(())
}

fn parse_check_diagnostics(stdout: &str) -> Result<Vec<ExpectedDiagnostic>, String> {
    let text = stdout.trim();
    if !text.starts_with('[') || !text.ends_with(']') {
        return Err(format!("expected JSON diagnostic array, got: {stdout}"));
    }
    let inner = &text[1..text.len() - 1];
    let mut objects = Vec::new();
    let bytes = inner.as_bytes();
    let mut depth = 0usize;
    let mut start = None;
    let mut in_string = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => {
                if depth == 0 {
                    start = Some(i);
                }
                depth += 1;
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    if let Some(s) = start.take() {
                        objects.push(&inner[s..=i]);
                    }
                }
            }
            _ => {}
        }
    }
    if in_string || depth != 0 {
        return Err(format!("unbalanced JSON diagnostic array: {stdout}"));
    }
    let mut out = Vec::new();
    for object in objects {
        let severity = extract_json_string(object, "severity")
            .ok_or_else(|| format!("diagnostic missing severity: {object}"))?;
        if severity != "error" {
            return Err(format!("unexpected non-error diagnostic: {object}"));
        }
        let code = extract_json_string(object, "code")
            .ok_or_else(|| format!("diagnostic missing code: {object}"))?;
        if !code.starts_with('E') && !code.starts_with("E_") {
            return Err(format!("unexpected diagnostic code {code}"));
        }
        let line = extract_json_token(object, "start_line")
            .and_then(|v| v.parse::<u32>().ok())
            .ok_or_else(|| format!("diagnostic missing start_line: {object}"))?;
        out.push(ExpectedDiagnostic { code, line });
    }
    Ok(out)
}

fn check_reject(
    config: &RunnerConfig,
    program: &Program,
    source_path: &Path,
    expected: &[ExpectedDiagnostic],
    check_run: bool,
) -> ProgramVerdict {
    let start = Instant::now();
    let mut cmd = compiler_command(config, &[]);
    cmd.args(["check", source_path.to_str().unwrap_or(""), "--json"]);
    let result = match run_with_timeout(&mut cmd, config.timeout) {
        Err(e) => Err(e),
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            if out.status.success() {
                Err(format!(
                    "expected rejection {expected:?}, but check accepted the program"
                ))
            } else if !stderr.is_empty() {
                Err(format!("unexpected stderr: {}", stderr.trim()))
            } else {
                match parse_check_diagnostics(&stdout) {
                    Err(e) => Err(e),
                    Ok(mut actual) => {
                        let mut wanted = expected.to_vec();
                        wanted.sort();
                        actual.sort();
                        if actual != wanted {
                            Err(format!(
                                "diagnostic mismatch: expected {wanted:?}, got {actual:?}"
                            ))
                        } else if !check_run {
                            Ok(())
                        } else {
                            let mut run_cmd = compiler_command(config, &[]);
                            run_cmd.args([
                                "run",
                                source_path.to_str().unwrap_or(""),
                                "--no-record",
                                "--backend",
                                "vm",
                            ]);
                            match run_with_timeout(&mut run_cmd, config.timeout) {
                                Err(e) => Err(e),
                                Ok(run) => {
                                    let run_stderr = String::from_utf8_lossy(&run.stderr);
                                    if run.status.success() {
                                        Err(format!(
                                            "check rejected program with {wanted:?} but run accepted it"
                                        ))
                                    } else {
                                        for diag in &wanted {
                                            let code_needle = format!("[{}]", diag.code);
                                            let line_needle = format!(":{}:", diag.line);
                                            if !run_stderr.contains(&code_needle)
                                                || !run_stderr.contains(&line_needle)
                                            {
                                                return ProgramVerdict {
                                                    program_id: program.id,
                                                    mode: program.mode,
                                                    observations: vec![Observation {
                                                        engine: Engine::Check,
                                                        passed: false,
                                                        ms: start.elapsed().as_secs_f64() * 1000.0,
                                                        detail: format!(
                                                            "run refused without expected {} at line {}: {}",
                                                            diag.code,
                                                            diag.line,
                                                            run_stderr.trim()
                                                        ),
                                                    }],
                                                    verdict: Verdict::Fail(format!(
                                                        "run diagnostics missing {}:{}",
                                                        diag.code, diag.line
                                                    )),
                                                };
                                            }
                                        }
                                        Ok(())
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    };
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    let detail = result.err().unwrap_or_default();
    let passed = detail.is_empty();
    ProgramVerdict {
        program_id: program.id,
        mode: program.mode,
        observations: vec![Observation {
            engine: Engine::Check,
            passed,
            ms,
            detail: detail.clone(),
        }],
        verdict: if passed {
            Verdict::Pass
        } else {
            Verdict::Fail(detail)
        },
    }
}

fn check_trap(
    config: &RunnerConfig,
    program: &Program,
    source_path: &Path,
    expected_code: &str,
) -> ProgramVerdict {
    let mut observations = Vec::new();
    for engine in &config.engines {
        if !matches!(engine, Engine::Vm | Engine::Jit | Engine::Native) {
            continue;
        }
        let backend = match engine {
            Engine::Vm => "vm",
            Engine::Jit => "jit",
            _ => "native",
        };
        let start = Instant::now();
        let mut cmd = compiler_command(config, &[]);
        cmd.args([
            "run",
            source_path.to_str().unwrap_or(""),
            "--no-record",
            "--backend",
            backend,
        ]);
        let result = match run_with_timeout(&mut cmd, config.timeout) {
            Err(e) => Err(e),
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                if out.status.success() {
                    Err(format!(
                        "expected planned trap {expected_code}, but process succeeded"
                    ))
                } else if !stderr.contains(expected_code) {
                    Err(format!(
                        "expected trap {expected_code}, got stderr: {}",
                        stderr.trim()
                    ))
                } else {
                    Ok(())
                }
            }
        };
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        observations.push(Observation {
            engine: *engine,
            passed: result.is_ok(),
            ms,
            detail: result.err().unwrap_or_default(),
        });
    }
    if observations.is_empty() {
        return fail_verdict(program, "engines", "no applicable engine");
    }
    let failures: Vec<String> = observations
        .iter()
        .filter(|o| !o.passed)
        .map(|o| format!("{}: {}", o.engine.as_str(), o.detail))
        .collect();
    let verdict = if failures.is_empty() {
        Verdict::Pass
    } else {
        Verdict::Fail(failures.join("; "))
    };
    ProgramVerdict {
        program_id: program.id,
        mode: program.mode,
        observations,
        verdict,
    }
}

/// Aggregated summary for a campaign run.
#[derive(Clone, Debug, Default)]
pub struct CampaignSummary {
    /// Number of programs checked.
    pub total: usize,
    /// Number of passing programs.
    pub passed: usize,
    /// Failures by program id.
    pub failures: Vec<(u64, String)>,
    /// Per-engine pass counts.
    pub per_engine: BTreeMap<String, (usize, usize)>,
    /// Total wall milliseconds.
    pub elapsed_ms: f64,
}

fn save_reproducer(
    config: &RunnerConfig,
    program: &Program,
    failure: &ProgramVerdict,
) -> Result<String, String> {
    let mut scratch = config.clone();
    scratch.work_dir = fresh_dir(&config.work_dir, "reduction")?;
    let result = crate::shrink::shrink_failure(&scratch, program, failure);
    if !result.reproduced {
        return Err("did not reproduce".to_owned());
    }
    let name = format!("program_{}_{}.shrunk", program.id, program.seed);
    write_file(
        &config.work_dir.join(format!("{name}.slime")),
        &result.program.source,
    )?;
    write_file(
        &config.work_dir.join(format!("{name}.expected")),
        &format!("{:?}\n", result.program.oracle),
    )?;
    Ok(format!(
        "{name}.slime ({} sections removed)",
        result.removed
    ))
}

/// Check each program, minimizing failures in isolated scratch space.
pub fn run_campaign(config: &RunnerConfig, programs: &[Program]) -> CampaignSummary {
    let start = Instant::now();
    let mut summary = CampaignSummary::default();
    for program in programs {
        let verdict = check_program(config, program);
        summary.total += 1;
        if verdict.is_pass() {
            summary.passed += 1;
        } else if let Verdict::Fail(detail) = &verdict.verdict {
            let reduction = save_reproducer(config, program, &verdict)
                .unwrap_or_else(|error| format!("could not minimize: {error}"));
            summary
                .failures
                .push((program.id, format!("{detail}\n{reduction}")));
        }
        for observation in &verdict.observations {
            let entry = summary
                .per_engine
                .entry(observation.engine.as_str().to_owned())
                .or_insert((0, 0));
            if observation.passed {
                entry.0 += 1;
            } else {
                entry.1 += 1;
            }
        }
    }
    summary.elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    summary
}

/// Convenience: run `slime --version` to record the exact compiler identity.
pub fn compiler_version(slime: &Path) -> Result<String, String> {
    let out = Command::new(slime)
        .arg("--version")
        .output()
        .map_err(|e| format!("spawn {}: {e}", slime.display()))?;
    if !out.status.success() {
        return Err(format!(
            "slime --version failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Writes a log line to stderr safely.
pub fn log_line(message: &str) {
    let _ = writeln!(std::io::stderr(), "{message}");
}

/// Checks one specialized H04 extra feature program.
pub fn check_extra_program(config: &RunnerConfig, extra: &ExtraProgram) -> ProgramVerdict {
    fs::create_dir_all(&config.work_dir).ok();
    let slug = extra.key.replace('.', "_");
    let source_path = config.work_dir.join(format!("extra_{slug}.slime"));
    if let Err(err) = write_file(&source_path, &extra.source) {
        return ProgramVerdict {
            program_id: 0,
            mode: ProgramMode::Positive,
            observations: vec![Observation {
                engine: Engine::Check,
                passed: false,
                ms: 0.0,
                detail: err.clone(),
            }],
            verdict: Verdict::Fail(err),
        };
    }
    let mut observations = Vec::new();
    match &extra.check {
        ExtraCheck::RunStdout {
            stdout,
            engines,
            needs_fs_grant,
        } => {
            for engine_name in engines {
                let start = Instant::now();
                let engine = match Engine::parse_list(engine_name)
                    .ok()
                    .and_then(|v| v.first().copied())
                {
                    Some(engine) => engine,
                    None => {
                        observations.push(Observation {
                            engine: Engine::Check,
                            passed: false,
                            ms: 0.0,
                            detail: format!("unknown extra engine `{engine_name}`"),
                        });
                        continue;
                    }
                };
                let backend = engine.as_str();
                let mut cmd = compiler_command(config, &[]);
                cmd.args([
                    "run",
                    source_path.to_str().unwrap_or(""),
                    "--no-record",
                    "--backend",
                    backend,
                ]);
                if *needs_fs_grant {
                    match fresh_dir(&config.work_dir, &format!("fs_{slug}_{backend}")) {
                        Ok(root) => {
                            cmd.arg("--grant-fs").arg(&root).current_dir(root);
                        }
                        Err(detail) => {
                            observations.push(Observation {
                                engine,
                                passed: false,
                                ms: start.elapsed().as_secs_f64() * 1000.0,
                                detail,
                            });
                            continue;
                        }
                    }
                }
                let result = match run_with_timeout(&mut cmd, config.timeout) {
                    Ok(out) => {
                        let actual = String::from_utf8_lossy(&out.stdout);
                        let stderr = String::from_utf8_lossy(&out.stderr);
                        if !out.status.success() {
                            Err(format!("exit {:?}: {}", out.status.code(), stderr.trim()))
                        } else if actual.as_ref() != stdout {
                            Err(format!(
                                "stdout mismatch: expected {:?}, got {:?}",
                                stdout, actual
                            ))
                        } else {
                            Ok(())
                        }
                    }
                    Err(e) => Err(e),
                };
                observations.push(Observation {
                    engine,
                    passed: result.is_ok(),
                    ms: start.elapsed().as_secs_f64() * 1000.0,
                    detail: result.err().unwrap_or_default(),
                });
            }
        }
        ExtraCheck::TestPass { engines } => {
            for engine_name in engines {
                let start = Instant::now();
                let engine = match Engine::parse_list(engine_name)
                    .ok()
                    .and_then(|v| v.first().copied())
                {
                    Some(engine) => engine,
                    None => {
                        observations.push(Observation {
                            engine: Engine::Check,
                            passed: false,
                            ms: 0.0,
                            detail: format!("unknown extra engine `{engine_name}`"),
                        });
                        continue;
                    }
                };
                let mut cmd = compiler_command(config, &[]);
                cmd.args([
                    "test",
                    source_path.to_str().unwrap_or(""),
                    "--backend",
                    engine.as_str(),
                    "--json",
                ]);
                let result = match run_with_timeout(&mut cmd, config.timeout) {
                    Ok(out) => {
                        let stdout = String::from_utf8_lossy(&out.stdout);
                        let stderr = String::from_utf8_lossy(&out.stderr);
                        if !out.status.success() {
                            Err(format!(
                                "test exit {:?}: {}",
                                out.status.code(),
                                stderr.trim()
                            ))
                        } else if extract_json_token(&stdout, "failed").as_deref() != Some("0") {
                            Err(format!("test reported failure: {stdout}"))
                        } else if extract_json_token(&stdout, "executed")
                            .and_then(|v| v.parse::<u64>().ok())
                            .unwrap_or(0)
                            == 0
                        {
                            Err(format!("test executed no tests: {stdout}"))
                        } else {
                            Ok(())
                        }
                    }
                    Err(e) => Err(e),
                };
                observations.push(Observation {
                    engine,
                    passed: result.is_ok(),
                    ms: start.elapsed().as_secs_f64() * 1000.0,
                    detail: result.err().unwrap_or_default(),
                });
            }
        }
    }
    let failures: Vec<String> = observations
        .iter()
        .filter(|o| !o.passed)
        .map(|o| format!("{}: {}", o.engine.as_str(), o.detail))
        .collect();
    let verdict = if observations.is_empty() {
        Verdict::Fail(format!("extra program `{}` has no engines", extra.key))
    } else if failures.is_empty() {
        Verdict::Pass
    } else {
        Verdict::Fail(failures.join("; "))
    };
    ProgramVerdict {
        program_id: 0,
        mode: ProgramMode::Positive,
        observations,
        verdict,
    }
}
