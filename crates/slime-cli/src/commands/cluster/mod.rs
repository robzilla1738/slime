//! `slime cluster` — distributed compute-graph placement, standalone `SLMCLST2`
//! worker OS process, checkpointed multi-process training, and fault-recovery
//! verification (`M04`).

use std::fs;
use std::path::Path;

use slime_cluster::{
    auth::generate_session_key,
    collectives::f64_to_fixed,
    mir_bridge::{place_mir_compute_graph, ClusterTopology, MirPurityTag},
    sha256::{sha256_f32_le, sha256_hex},
    worker::{
        run_ml_batch_on_live_workers, run_on_live_workers, run_worker_listen_with_ml,
        verify_multi_process_with_faults,
    },
    ClusterNode, DeviceKind, NodeId, SessionKey, TrainClusterConfig,
};
use slime_lower::compute_graph::compile_pipeline_from_source;

use super::shared::{
    compile_gpu_source, compile_package_with_sources, compile_verified_mir, json_escape,
    read_source, resolve_package_dir,
};
use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: "cluster",
    about: "Plan, run, and verify deterministic multi-process cluster execution",
    help: &[HelpBlock {
        order: 27,
        text: r#"  cluster <plan|worker|run|verify|run-ml|verify-ml> [options] [--json]
                                                 Plan MIR graphs, run SLMCLST2 workers, or verify fault/ML recovery"#,
    }],
    options: &[
        OptionSpec { flags: &["--pipeline"], value: Some("FN"), help: "Pipeline function name for `plan` (default: pipeline)" },
        OptionSpec { flags: &["--elems"], value: Some("N"), help: "Bind dynamic buffer length to N elements for `plan`" },
        OptionSpec { flags: &["--topology"], value: Some("JSON|PATH"), help: "Topology JSON string or file path for `plan`" },
        OptionSpec { flags: &["--listen"], value: Some("ADDR"), help: "TCP bind address for `worker` (e.g. 127.0.0.1:0)" },
        OptionSpec { flags: &["--rank"], value: Some("N"), help: "Worker rank for `worker`" },
        OptionSpec { flags: &["--world-size"], value: Some("N"), help: "Cluster world size for `worker` (default: rank + 1)" },
        OptionSpec { flags: &["--ml-source"], value: Some("PATH"), help: "Compile real Slime/packages/ml source or pkg inside `worker`" },
        OptionSpec { flags: &["--gpu-oracle"], value: None, help: "Execute @gpu/@cpu_gpu kernels on the deterministic GPU oracle" },
        OptionSpec { flags: &["--fn"], value: Some("NAME"), help: "Slime/ML kernel function name for `run-ml`/`verify-ml`" },
        OptionSpec { flags: &["--uniforms"], value: Some("CSV"), help: "Comma-separated f32 uniform arguments for `run-ml`/`verify-ml`" },
        OptionSpec { flags: &["--inputs"], value: Some("CSV"), help: "Comma-separated f32 input batch samples for `run-ml`/`verify-ml`" },
        OptionSpec { flags: &["--workers"], value: Some("ADDRS|N"), help: "Comma-separated worker addresses (`run`/`run-ml`) or count (`verify`/`verify-ml`)" },
        OptionSpec { flags: &["--secret"], value: Some("HEX|env:VAR"), help: "64-hex SLMCLST2 master secret or env:VAR" },
        OptionSpec { flags: &["--steps"], value: Some("N"), help: "Training step count for `run`/`verify`" },
        OptionSpec { flags: &["--batch"], value: Some("N"), help: "Global batch size divisible by worker count" },
        OptionSpec { flags: &["--seed"], value: Some("N"), help: "Deterministic seed for `run`/`verify`" },
        OptionSpec { flags: &["--lr"], value: Some("F"), help: "Learning rate for `run`/`verify`" },
        OptionSpec { flags: &["--kill-step"], value: Some("K"), help: "Step at which `verify` SIGKILLs one worker" },
        OptionSpec { flags: &["--checkpoint-dir"], value: Some("DIR"), help: "Checkpoint directory for `run`" },
        OptionSpec { flags: &["--json"], value: None, help: "Emit structured JSON output" },
    ],
    json: JsonSpec::Flag {
        flag: "--json",
        schema: "schema_version,subcommand,inter_machine_bytes,has_side_effect_boundaries,placements,links,transfers,annotations",
    },
    agent: None,
    run,
};

fn next_arg<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, String> {
    *i += 1;
    args.get(*i)
        .map(String::as_str)
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn resolve_secret(spec: &str) -> Result<String, String> {
    if let Some(var) = spec.strip_prefix("env:") {
        if var.is_empty() {
            return Err("empty env var name in --secret env:".to_owned());
        }
        std::env::var(var).map_err(|_| format!("environment variable `{var}` not set for --secret"))
    } else {
        Ok(spec.to_owned())
    }
}

fn default_topology() -> ClusterTopology {
    ClusterTopology {
        nodes: vec![
            ClusterNode {
                id: NodeId(0),
                host: "node-0".to_owned(),
                devices: vec![DeviceKind::Cpu, DeviceKind::Gpu(0)],
                mem_bytes: 64 * 1024 * 1024,
                link_bw_bps: 10_000_000_000,
            },
            ClusterNode {
                id: NodeId(1),
                host: "node-1".to_owned(),
                devices: vec![DeviceKind::Cpu, DeviceKind::Gpu(0)],
                mem_bytes: 64 * 1024 * 1024,
                link_bw_bps: 10_000_000_000,
            },
        ],
    }
}

struct JsonCursor<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> JsonCursor<'a> {
    fn ws(&mut self) {
        while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn expect(&mut self, ch: u8) -> Result<(), String> {
        self.ws();
        if self.b.get(self.i) == Some(&ch) {
            self.i += 1;
            Ok(())
        } else {
            Err(format!("expected `{}` at byte {}", ch as char, self.i))
        }
    }
    fn parse_str(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut out = Vec::new();
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            if c == b'"' {
                return String::from_utf8(out)
                    .map_err(|_| "invalid UTF-8 string in topology JSON".to_owned());
            }
            if c == b'\\' {
                let esc = *self.b.get(self.i).ok_or("truncated string escape")?;
                self.i += 1;
                match esc {
                    b'"' => out.push(b'"'),
                    b'\\' => out.push(b'\\'),
                    _ => return Err("unsupported string escape in topology JSON".to_owned()),
                }
            } else if c < 0x20 {
                return Err("unescaped control character in topology JSON".to_owned());
            } else {
                out.push(c);
            }
        }
        Err("unterminated string in topology JSON".to_owned())
    }
    fn parse_u64(&mut self) -> Result<u64, String> {
        self.ws();
        let start = self.i;
        while self.i < self.b.len() && self.b[self.i].is_ascii_digit() {
            self.i += 1;
        }
        if self.i == start {
            return Err(format!("expected unsigned integer at byte {}", self.i));
        }
        std::str::from_utf8(&self.b[start..self.i])
            .map_err(|e| e.to_string())?
            .parse::<u64>()
            .map_err(|e| format!("invalid integer: {e}"))
    }
    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.b.get(self.i).copied()
    }
}

fn parse_device_tag(tag: &str) -> Result<DeviceKind, String> {
    if tag == "cpu" {
        Ok(DeviceKind::Cpu)
    } else if let Some(rest) = tag.strip_prefix("gpu:") {
        let idx = rest
            .parse::<u32>()
            .map_err(|_| format!("invalid gpu device tag `{tag}`"))?;
        Ok(DeviceKind::Gpu(idx))
    } else {
        Err(format!("unknown device tag `{tag}` (expected `cpu` or `gpu:<id>`)"))
    }
}

fn parse_topology_json(text: &str) -> Result<ClusterTopology, String> {
    let mut c = JsonCursor { b: text.as_bytes(), i: 0 };
    c.expect(b'{')?;
    let mut nodes = Vec::new();
    let mut seen_ids = std::collections::BTreeSet::new();
    let mut saw_nodes = false;
    loop {
        if c.peek() == Some(b'}') {
            c.i += 1;
            break;
        }
        let key = c.parse_str()?;
        c.expect(b':')?;
        if key != "nodes" {
            return Err(format!("unknown topology key `{key}`"));
        }
        if saw_nodes {
            return Err("duplicate topology key `nodes`".to_owned());
        }
        saw_nodes = true;
        c.expect(b'[')?;
        loop {
            if c.peek() == Some(b']') {
                c.i += 1;
                break;
            }
            c.expect(b'{')?;
            let (mut id, mut host, mut devices, mut mem_bytes, mut link_bw_bps) =
                (None, None, None, None, None);
            loop {
                if c.peek() == Some(b'}') {
                    c.i += 1;
                    break;
                }
                let fk = c.parse_str()?;
                c.expect(b':')?;
                match fk.as_str() {
                    "id" => {
                        if id.is_some() { return Err("duplicate node key `id`".to_owned()); }
                        id = Some(u32::try_from(c.parse_u64()?).map_err(|_| "node id overflow")?);
                    }
                    "host" => {
                        if host.is_some() { return Err("duplicate node key `host`".to_owned()); }
                        host = Some(c.parse_str()?);
                    }
                    "mem_bytes" => {
                        if mem_bytes.is_some() { return Err("duplicate node key `mem_bytes`".to_owned()); }
                        mem_bytes = Some(c.parse_u64()?);
                    }
                    "link_bw_bps" => {
                        if link_bw_bps.is_some() { return Err("duplicate node key `link_bw_bps`".to_owned()); }
                        link_bw_bps = Some(c.parse_u64()?);
                    }
                    "devices" => {
                        if devices.is_some() { return Err("duplicate node key `devices`".to_owned()); }
                        c.expect(b'[')?;
                        let mut ds = Vec::new();
                        loop {
                            if c.peek() == Some(b']') {
                                c.i += 1;
                                break;
                            }
                            ds.push(parse_device_tag(&c.parse_str()?)?);
                            match c.peek() {
                                Some(b',') => c.i += 1,
                                Some(b']') => {}
                                _ => return Err("expected `,` or `]` in devices array".to_owned()),
                            }
                        }
                        devices = Some(ds);
                    }
                    other => return Err(format!("unknown node key `{other}`")),
                }
                match c.peek() {
                    Some(b',') => c.i += 1,
                    Some(b'}') => {}
                    _ => return Err("expected `,` or `}` in node object".to_owned()),
                }
            }
            let nid = id.ok_or("node missing `id`")?;
            if !seen_ids.insert(nid) {
                return Err(format!("duplicate node id `{nid}` in topology JSON"));
            }
            nodes.push(ClusterNode {
                id: NodeId(nid),
                host: host.ok_or("node missing `host`")?,
                devices: devices.ok_or("node missing `devices`")?,
                mem_bytes: mem_bytes.ok_or("node missing `mem_bytes`")?,
                link_bw_bps: link_bw_bps.ok_or("node missing `link_bw_bps`")?,
            });
            match c.peek() {
                Some(b',') => c.i += 1,
                Some(b']') => {}
                _ => return Err("expected `,` or `]` in nodes array".to_owned()),
            }
        }
        match c.peek() {
            Some(b',') => c.i += 1,
            Some(b'}') => {}
            _ => return Err("expected `,` or `}` in topology object".to_owned()),
        }
    }
    c.ws();
    if c.i != c.b.len() {
        return Err("trailing tokens in topology JSON".to_owned());
    }
    if !saw_nodes || nodes.is_empty() {
        return Err("topology JSON must contain non-empty `nodes`".to_owned());
    }
    Ok(ClusterTopology { nodes })
}

fn load_topology(spec: Option<&str>) -> Result<ClusterTopology, String> {
    let Some(s) = spec else {
        return Ok(default_topology());
    };
    let raw = if s.trim_start().starts_with('{') {
        s.to_owned()
    } else {
        fs::read_to_string(s).map_err(|e| format!("read topology `{s}`: {e}"))?
    };
    parse_topology_json(&raw)
}

fn device_label(d: DeviceKind) -> String {
    match d {
        DeviceKind::Cpu => "cpu".to_owned(),
        DeviceKind::Gpu(i) => format!("gpu:{i}"),
    }
}

fn cmd_plan(args: &[String]) -> Result<i32, CliError> {
    let mut path: Option<String> = None;
    let mut pipeline_fn = "pipeline".to_owned();
    let mut elems: Option<u64> = None;
    let mut topo_spec: Option<String> = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pipeline" => pipeline_fn = next_arg(args, &mut i, "--pipeline").map_err(CliError::usage)?.to_owned(),
            "--elems" => {
                let raw = next_arg(args, &mut i, "--elems").map_err(CliError::usage)?;
                let n = raw.parse::<u64>().map_err(|_| CliError::usage("invalid --elems"))?;
                if n == 0 { return Err(CliError::usage("--elems must be > 0")); }
                elems = Some(n);
            }
            "--topology" => topo_spec = Some(next_arg(args, &mut i, "--topology").map_err(CliError::usage)?.to_owned()),
            "--json" => json = true,
            f if f.starts_with('-') => return Err(CliError::usage(format!("unknown flag `{f}` for `slime cluster plan`"))),
            p if path.is_none() => path = Some(p.to_owned()),
            extra => return Err(CliError::usage(format!("unexpected argument `{extra}`"))),
        }
        i += 1;
    }
    let path = path.ok_or_else(|| CliError::usage("missing <file.slime> for `slime cluster plan`"))?;
    let src = read_source(&path).map_err(CliError::runtime)?;
    let topo = load_topology(topo_spec.as_deref()).map_err(CliError::runtime)?;
    let mut compiled = compile_pipeline_from_source(&path, &src, &pipeline_fn, &std::collections::BTreeMap::new())
        .map_err(|e| CliError::runtime(format!("pipeline compile failed: {e:?}")))?;
    if let Some(n) = elems {
        for buf in &mut compiled.graph.buffers {
            if matches!(buf.shape, slime_mir::graph::BufferShape::Dynamic1D { max_len: None }) {
                buf.shape = slime_mir::graph::BufferShape::Dynamic1D { max_len: Some(n) };
            }
        }
    }
    let placed = place_mir_compute_graph(&compiled.graph, &topo)
        .map_err(|e| CliError::runtime(e.to_string()))?;

    let inter_bytes = placed.inter_machine_bytes();
    let side_fx = placed.has_side_effect_boundaries();
    if json {
        let p_json: Vec<String> = placed
            .placements
            .iter()
            .map(|p| {
                format!(
                    "{{\"stage\":{},\"node\":{},\"device\":\"{}\"}}",
                    p.stage.0,
                    p.node.0,
                    device_label(p.device)
                )
            })
            .collect();
        let l_json: Vec<String> = placed
            .links
            .iter()
            .map(|l| {
                format!(
                    "{{\"from_node\":{},\"from_device\":\"{}\",\"to_node\":{},\"to_device\":\"{}\",\"bytes\":{},\"inter_machine\":{}}}",
                    l.from_node.0,
                    device_label(l.from_device),
                    l.to_node.0,
                    device_label(l.to_device),
                    l.bytes,
                    l.inter_machine
                )
            })
            .collect();
        let t_json: Vec<String> = placed
            .transfers
            .iter()
            .map(|t| {
                format!(
                    "{{\"from_stage\":{},\"to_stage\":{},\"buffer\":\"{}\",\"bytes\":{},\"inter_machine\":{},\"cross_device\":{}}}",
                    t.from_stage.0,
                    t.to_stage.0,
                    json_escape(&t.buffer_name),
                    t.bytes,
                    t.inter_machine,
                    t.cross_device
                )
            })
            .collect();
        let a_json: Vec<String> = placed
            .annotations
            .iter()
            .map(|a| {
                let purity = match &a.purity {
                    MirPurityTag::Pure => "pure".to_owned(),
                    MirPurityTag::GpuDraw => "gpu_draw".to_owned(),
                    MirPurityTag::ImpureEffect { capability } => format!("impure:{capability}"),
                };
                format!(
                    "{{\"stage\":{},\"name\":\"{}\",\"op\":\"{}\",\"purity\":\"{}\",\"idempotent\":{},\"replay_safe\":{},\"mem_bytes\":{}}}",
                    a.stage.0,
                    json_escape(&a.name),
                    a.op_kind,
                    json_escape(&purity),
                    a.idempotent,
                    a.replay_safe,
                    a.mem_bytes
                )
            })
            .collect();
        println!(
            "{{\"schema_version\":1,\"subcommand\":\"plan\",\"inter_machine_bytes\":{inter_bytes},\"has_side_effect_boundaries\":{side_fx},\"placements\":[{}],\"links\":[{}],\"transfers\":[{}],\"annotations\":[{}]}}",
            p_json.join(","),
            l_json.join(","),
            t_json.join(","),
            a_json.join(","),
        );
    } else {
        println!(
            "cluster plan ok: stages={} transfers={} inter_machine_bytes={inter_bytes} side_effects={side_fx}",
            placed.placements.len(),
            placed.transfers.len()
        );
    }
    Ok(0)
}

struct CompiledMlBackend {
    mir: slime_mir::Module,
    gpu: Option<slime_gpu::GpuModule>,
    use_gpu_oracle: bool,
}

fn load_ml_backend(path: &str, use_gpu_oracle: bool) -> Result<CompiledMlBackend, String> {
    if let Some(pkg_dir) = resolve_package_dir(path) {
        let mut sources = slime_diagnostics::SourceMap::new();
        let pkg = compile_package_with_sources(
            &pkg_dir,
            &slime_pkg::CompilePkgOptions {
                target: slime_pkg::TargetKind::Native,
                profile: slime_lower::BuildProfile::Dev,
                locked: false,
                offline: false,
                ..Default::default()
            },
            &mut sources,
        )
        .map_err(|diags| super::shared::render_mapped_diags(&sources, &diags, false))?;
        Ok(CompiledMlBackend {
            mir: pkg.mir,
            gpu: pkg.gpu,
            use_gpu_oracle,
        })
    } else {
        let source = read_source(path)?;
        let mir = compile_verified_mir(path, &source)?;
        let gpu = if use_gpu_oracle {
            Some(compile_gpu_source(path, &source, false)?)
        } else {
            None
        };
        Ok(CompiledMlBackend {
            mir,
            gpu,
            use_gpu_oracle,
        })
    }
}

fn exec_ml_batch(
    backend: &CompiledMlBackend,
    kernel_name: &str,
    _step: u64,
    uniforms: &[f32],
    samples: &[f32],
) -> Result<(Vec<f32>, i128), String> {
    let outputs = if backend.use_gpu_oracle {
        let gpu_mod = backend
            .gpu
            .as_ref()
            .ok_or_else(|| "E_ML_NO_GPU: no @gpu/@cpu_gpu module in --ml-source".to_owned())?;
        let (fid, func) = gpu_mod
            .functions
            .iter()
            .enumerate()
            .find(|(_, f)| f.name == kernel_name && f.stage == Some(slime_gpu::GpuStage::Compute))
            .ok_or_else(|| format!("E_ML_KERNEL_MISSING: compute kernel `{kernel_name}` not found"))?;
        let pw = gpu_mod
            .pointwise
            .get(&(fid as u32))
            .ok_or_else(|| format!("E_ML_UNSUPPORTED_KERNEL: `{kernel_name}` is not a pointwise @cpu_gpu kernel"))?;
        let width = pw.width.max(1);
        let num_groups = (samples.len() as u32).div_ceil(width).max(1);
        let capacity = (num_groups * width) as usize;
        let find_global = |name: &str| -> Result<u32, String> {
            gpu_mod
                .globals
                .iter()
                .position(|g| g.name == name)
                .map(|i| i as u32)
                .ok_or_else(|| format!("E_ML_BINDING_MISSING: `{name}`"))
        };
        if pw.inputs.len() != 1 + uniforms.len() {
            return Err(format!(
                "E_ML_ARG_COUNT: kernel `{kernel_name}` expects {} input(s) (1 sample + {} uniform(s)), got {}",
                pw.inputs.len(),
                uniforms.len(),
                1 + uniforms.len()
            ));
        }
        let mut globals = std::collections::BTreeMap::new();
        let mut padded_samples = samples.to_vec();
        padded_samples.resize(capacity, 0.0f32);
        globals.insert(find_global(&pw.inputs[0])?, slime_vm::gpu_oracle::buf_f32(&padded_samples));
        for (idx, &u) in uniforms.iter().enumerate() {
            globals.insert(find_global(&pw.inputs[1 + idx])?, slime_vm::gpu_oracle::OracleValue::F32(u));
        }
        let out_id = find_global(&pw.output)?;
        globals.insert(
            out_id,
            slime_vm::gpu_oracle::OracleValue::Array(vec![slime_vm::gpu_oracle::OracleValue::F32(0.0); capacity]),
        );
        globals.insert(
            find_global(&pw.count)?,
            slime_vm::gpu_oracle::OracleValue::U32(samples.len() as u32),
        );
        slime_vm::gpu_oracle::run_compute(gpu_mod, &func.name, [num_groups, 1, 1], &mut globals)
            .map_err(|e| format!("GPU oracle error in `{kernel_name}`: {e}"))?;
        let out_arr = globals
            .get(&out_id)
            .ok_or_else(|| "E_ML_OUTPUT_MISSING: missing output buffer".to_owned())?;
        let mut out_vals = slime_vm::gpu_oracle::extract_f32_buf(out_arr)
            .map_err(|e| format!("GPU oracle readback error: {e}"))?;
        out_vals.truncate(samples.len());
        out_vals
    } else {
        let mut vm = slime_vm::Vm::new(&backend.mir);
        vm.config.max_steps = u64::MAX;
        let mut out_vals = Vec::with_capacity(samples.len());
        for &x in samples {
            let mut args = Vec::with_capacity(1 + uniforms.len());
            args.push(slime_vm::Value::F32(x));
            for &u in uniforms {
                args.push(slime_vm::Value::F32(u));
            }
            let val = vm
                .call_by_name(kernel_name, args)
                .map_err(|e| format!("VM ML error in `{kernel_name}`: {e}"))?;
            let slime_vm::Value::F32(y) = val else {
                return Err(format!("E_ML_RETURN_TYPE: `{kernel_name}` must return f32"));
            };
            out_vals.push(y);
        }
        out_vals
    };
    let mut sum_i128 = 0i128;
    for &y in &outputs {
        let q = f64_to_fixed(f64::from(y))?;
        sum_i128 = sum_i128
            .checked_add(q)
            .ok_or_else(|| "E_FIXED_OVERFLOW: ML shard sum overflow".to_owned())?;
    }
    Ok((outputs, sum_i128))
}

fn parse_f32_csv(raw: &str, flag: &str) -> Result<Vec<f32>, CliError> {
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for seg in raw.split(',') {
        let v = seg
            .trim()
            .parse::<f32>()
            .map_err(|_| CliError::usage(format!("invalid f32 `{seg}` in {flag}")))?;
        if !v.is_finite() {
            return Err(CliError::usage(format!("non-finite f32 `{seg}` in {flag}")));
        }
        out.push(v);
    }
    Ok(out)
}

fn cmd_worker(args: &[String]) -> Result<i32, CliError> {
    let mut listen: Option<String> = None;
    let mut rank: Option<u32> = None;
    let mut world_size: Option<u32> = None;
    let mut secret: Option<String> = None;
    let mut ml_source: Option<String> = None;
    let mut gpu_oracle = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--listen" => listen = Some(next_arg(args, &mut i, "--listen").map_err(CliError::usage)?.to_owned()),
            "--rank" => {
                let raw = next_arg(args, &mut i, "--rank").map_err(CliError::usage)?;
                rank = Some(raw.parse::<u32>().map_err(|_| CliError::usage("invalid --rank"))?);
            }
            "--world-size" => {
                let raw = next_arg(args, &mut i, "--world-size").map_err(CliError::usage)?;
                world_size = Some(raw.parse::<u32>().map_err(|_| CliError::usage("invalid --world-size"))?);
            }
            "--secret" => secret = Some(next_arg(args, &mut i, "--secret").map_err(CliError::usage)?.to_owned()),
            "--ml-source" => ml_source = Some(next_arg(args, &mut i, "--ml-source").map_err(CliError::usage)?.to_owned()),
            "--gpu-oracle" => gpu_oracle = true,
            f => return Err(CliError::usage(format!("unknown flag `{f}` for `slime cluster worker`"))),
        }
        i += 1;
    }
    let listen = listen.ok_or_else(|| CliError::usage("missing --listen for `slime cluster worker`"))?;
    let rank = rank.ok_or_else(|| CliError::usage("missing --rank for `slime cluster worker`"))?;
    let secret = resolve_secret(secret.as_deref().ok_or_else(|| CliError::usage("missing --secret for `slime cluster worker`"))?)
        .map_err(CliError::usage)?;
    let key = SessionKey::from_hex(&secret).map_err(CliError::usage)?;
    let ws = world_size.unwrap_or(rank.saturating_add(1));
    if let Some(src_path) = ml_source {
        let backend = load_ml_backend(&src_path, gpu_oracle).map_err(CliError::runtime)?;
        run_worker_listen_with_ml(
            &listen,
            rank,
            ws,
            &key,
            Some(|kernel: &str, step: u64, uniforms: &[f32], samples: &[f32]| {
                exec_ml_batch(&backend, kernel, step, uniforms, samples)
            }),
        )
        .map_err(CliError::runtime)?;
    } else {
        let none_fn: Option<slime_cluster::worker::MlExecFn> = None;
        run_worker_listen_with_ml(&listen, rank, ws, &key, none_fn).map_err(CliError::runtime)?;
    }
    Ok(0)
}

fn cmd_run(args: &[String]) -> Result<i32, CliError> {
    let mut workers: Vec<String> = Vec::new();
    let mut secret: Option<String> = None;
    let mut steps = 6usize;
    let mut batch: Option<usize> = None;
    let mut seed = 1337u64;
    let mut lr = 0.05f64;
    let mut ckpt_dir: Option<String> = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--workers" => {
                let raw = next_arg(args, &mut i, "--workers").map_err(CliError::usage)?;
                if raw.trim().is_empty() {
                    return Err(CliError::usage("empty --workers value"));
                }
                let mut parsed = Vec::new();
                for seg in raw.split(',') {
                    let addr = seg.trim();
                    if addr.is_empty() {
                        return Err(CliError::usage("empty worker address entry in --workers"));
                    }
                    parsed.push(addr.to_owned());
                }
                workers = parsed;
            }
            "--secret" => secret = Some(next_arg(args, &mut i, "--secret").map_err(CliError::usage)?.to_owned()),
            "--steps" => steps = next_arg(args, &mut i, "--steps").map_err(CliError::usage)?.parse().map_err(|_| CliError::usage("invalid --steps"))?,
            "--batch" => batch = Some(next_arg(args, &mut i, "--batch").map_err(CliError::usage)?.parse().map_err(|_| CliError::usage("invalid --batch"))?),
            "--seed" => seed = next_arg(args, &mut i, "--seed").map_err(CliError::usage)?.parse().map_err(|_| CliError::usage("invalid --seed"))?,
            "--lr" => lr = next_arg(args, &mut i, "--lr").map_err(CliError::usage)?.parse().map_err(|_| CliError::usage("invalid --lr"))?,
            "--checkpoint-dir" => ckpt_dir = Some(next_arg(args, &mut i, "--checkpoint-dir").map_err(CliError::usage)?.to_owned()),
            "--json" => json = true,
            f => return Err(CliError::usage(format!("unknown flag `{f}` for `slime cluster run`"))),
        }
        i += 1;
    }
    if workers.is_empty() {
        return Err(CliError::usage("missing --workers for `slime cluster run`"));
    }
    let secret = resolve_secret(secret.as_deref().ok_or_else(|| CliError::usage("missing --secret for `slime cluster run`"))?)
        .map_err(CliError::usage)?;
    let world_size = workers.len();
    let total_batch = batch.unwrap_or(world_size * 4);
    let snap_path = if let Some(dir) = ckpt_dir {
        let p = Path::new(&dir);
        fs::create_dir_all(p).map_err(|e| CliError::runtime(format!("create checkpoint dir: {e}")))?;
        Some(p.join("checkpoint.slmsnap"))
    } else {
        None
    };
    let cfg = TrainClusterConfig { seed, steps, total_batch, world_size, lr, extra_iters: 1, kill_steps: Vec::new() };
    let res = run_on_live_workers(&workers, &secret, snap_path.as_deref(), &cfg).map_err(CliError::runtime)?;
    if json {
        println!(
            "{{\"schema_version\":1,\"subcommand\":\"run\",\"world_size\":{world_size},\"steps\":{steps},\"initial_loss\":{:.9},\"final_loss\":{:.9},\"weights_sha256\":\"{}\",\"bytes_tx\":{},\"bytes_rx\":{},\"unique_effects_committed\":{},\"effect_executions\":{},\"elapsed_ms\":{:.3}}}",
            res.initial_loss, res.final_loss, res.weights_sha256, res.bytes_tx, res.bytes_rx, res.unique_effects_committed, res.effect_executions, res.elapsed_ms
        );
    } else {
        println!(
            "cluster run ok: world={world_size} steps={steps} loss {:.6}->{:.6} sha256={} tx={} rx={} effects={}/{}",
            res.initial_loss, res.final_loss, res.weights_sha256, res.bytes_tx, res.bytes_rx, res.effect_executions, res.unique_effects_committed
        );
    }
    Ok(0)
}

fn cmd_verify(args: &[String]) -> Result<i32, CliError> {
    let mut world_size = 2usize;
    let mut steps = 6usize;
    let mut batch: Option<usize> = None;
    let mut kill_step = 3usize;
    let mut seed = 1337u64;
    let mut lr = 0.05f64;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--workers" => world_size = next_arg(args, &mut i, "--workers").map_err(CliError::usage)?.parse().map_err(|_| CliError::usage("invalid --workers"))?,
            "--steps" => steps = next_arg(args, &mut i, "--steps").map_err(CliError::usage)?.parse().map_err(|_| CliError::usage("invalid --steps"))?,
            "--batch" => batch = Some(next_arg(args, &mut i, "--batch").map_err(CliError::usage)?.parse().map_err(|_| CliError::usage("invalid --batch"))?),
            "--kill-step" => kill_step = next_arg(args, &mut i, "--kill-step").map_err(CliError::usage)?.parse().map_err(|_| CliError::usage("invalid --kill-step"))?,
            "--seed" => seed = next_arg(args, &mut i, "--seed").map_err(CliError::usage)?.parse().map_err(|_| CliError::usage("invalid --seed"))?,
            "--lr" => lr = next_arg(args, &mut i, "--lr").map_err(CliError::usage)?.parse().map_err(|_| CliError::usage("invalid --lr"))?,
            "--json" => json = true,
            f => return Err(CliError::usage(format!("unknown flag `{f}` for `slime cluster verify`"))),
        }
        i += 1;
    }
    if world_size == 0 {
        return Err(CliError::usage("--workers must be > 0"));
    }
    if steps == 0 {
        return Err(CliError::usage("--steps must be > 0"));
    }
    if kill_step >= steps {
        return Err(CliError::usage(format!(
            "--kill-step ({kill_step}) must be < --steps ({steps})"
        )));
    }
    let slime_bin = std::env::current_exe().map_err(|e| CliError::runtime(e.to_string()))?;
    let secret = sha256_hex(&generate_session_key().map_err(CliError::runtime)?.0);
    let total_batch = batch.unwrap_or(world_size * 4);
    let snap_path = std::env::temp_dir().join(format!("slime-cluster-verify-{}.slmsnap", std::process::id()));
    let cfg = TrainClusterConfig { seed, steps, total_batch, world_size, lr, extra_iters: 1, kill_steps: vec![kill_step] };
    let res = verify_multi_process_with_faults(&slime_bin, &snap_path, &secret, &cfg);
    let _ = fs::remove_file(&snap_path);
    let (out, ref_sha) = res.map_err(CliError::runtime)?;
    if out.recoveries == 0 {
        return Err(CliError::runtime("cluster verify recorded 0 recoveries"));
    }
    if json {
        println!(
            "{{\"schema_version\":1,\"subcommand\":\"verify\",\"world_size\":{world_size},\"steps\":{steps},\"kill_step\":{kill_step},\"recoveries\":{},\"weights_sha256\":\"{}\",\"single_node_sha256\":\"{ref_sha}\",\"parity_exact\":true,\"bytes_tx\":{},\"bytes_rx\":{},\"unique_effects_committed\":{},\"effect_executions\":{},\"initial_loss\":{:.9},\"final_loss\":{:.9},\"elapsed_ms\":{:.3}}}",
            out.recoveries, out.weights_sha256, out.bytes_tx, out.bytes_rx, out.unique_effects_committed, out.effect_executions, out.initial_loss, out.final_loss, out.elapsed_ms
        );
    } else {
        println!(
            "cluster verify ok: world={world_size} steps={steps} kill_step={kill_step} recoveries={} sha256={} parity_exact=true effects={}/{}",
            out.recoveries, out.weights_sha256, out.effect_executions, out.unique_effects_committed
        );
    }
    Ok(0)
}

fn cmd_run_ml(args: &[String]) -> Result<i32, CliError> {
    let mut workers: Vec<String> = Vec::new();
    let mut secret: Option<String> = None;
    let mut fn_name: Option<String> = None;
    let mut uniforms = Vec::new();
    let mut inputs = vec![-2.0f32, -1.0, 0.5, 1.5, 2.0, 3.0, 4.0, 5.0];
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--workers" => {
                let raw = next_arg(args, &mut i, "--workers").map_err(CliError::usage)?;
                let mut parsed = Vec::new();
                for seg in raw.split(',') {
                    let addr = seg.trim();
                    if addr.is_empty() {
                        return Err(CliError::usage("empty worker address entry in --workers"));
                    }
                    parsed.push(addr.to_owned());
                }
                workers = parsed;
            }
            "--secret" => secret = Some(next_arg(args, &mut i, "--secret").map_err(CliError::usage)?.to_owned()),
            "--fn" => fn_name = Some(next_arg(args, &mut i, "--fn").map_err(CliError::usage)?.to_owned()),
            "--uniforms" => uniforms = parse_f32_csv(next_arg(args, &mut i, "--uniforms").map_err(CliError::usage)?, "--uniforms")?,
            "--inputs" => inputs = parse_f32_csv(next_arg(args, &mut i, "--inputs").map_err(CliError::usage)?, "--inputs")?,
            "--json" => json = true,
            f => return Err(CliError::usage(format!("unknown flag `{f}` for `slime cluster run-ml`"))),
        }
        i += 1;
    }
    if workers.is_empty() {
        return Err(CliError::usage("missing --workers for `slime cluster run-ml`"));
    }
    let fn_name = fn_name.ok_or_else(|| CliError::usage("missing --fn for `slime cluster run-ml`"))?;
    let secret = resolve_secret(secret.as_deref().ok_or_else(|| CliError::usage("missing --secret for `slime cluster run-ml`"))?)
        .map_err(CliError::usage)?;
    let res = run_ml_batch_on_live_workers(&workers, &secret, &fn_name, &uniforms, &inputs)
        .map_err(CliError::runtime)?;
    if json {
        let outs: Vec<String> = res.outputs.iter().map(|v| format!("{v:.7}")).collect();
        println!(
            "{{\"schema_version\":1,\"subcommand\":\"run-ml\",\"kernel\":\"{}\",\"world_size\":{},\"outputs\":[{}],\"outputs_sha256\":\"{}\",\"exact_sum_i128\":\"{}\",\"bytes_tx\":{},\"bytes_rx\":{},\"elapsed_ms\":{:.3}}}",
            json_escape(&fn_name),
            workers.len(),
            outs.join(","),
            res.outputs_sha256,
            res.exact_sum_i128,
            res.bytes_tx,
            res.bytes_rx,
            res.elapsed_ms
        );
    } else {
        println!(
            "cluster run-ml ok: kernel={fn_name} world={} n={} sha256={} tx={} rx={}",
            workers.len(),
            res.outputs.len(),
            res.outputs_sha256,
            res.bytes_tx,
            res.bytes_rx
        );
    }
    Ok(0)
}

fn cmd_verify_ml(args: &[String]) -> Result<i32, CliError> {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let mut source: Option<String> = None;
    let mut fn_name: Option<String> = None;
    let mut world_size = 2usize;
    let mut uniforms = vec![1.0f32];
    let mut inputs = vec![-2.0f32, -1.0, 0.5, 1.5, 2.0, 3.0, 4.0, 5.0];
    let mut gpu_oracle = false;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--fn" => fn_name = Some(next_arg(args, &mut i, "--fn").map_err(CliError::usage)?.to_owned()),
            "--workers" => {
                let raw = next_arg(args, &mut i, "--workers").map_err(CliError::usage)?;
                world_size = raw.parse().map_err(|_| CliError::usage("invalid --workers"))?;
            }
            "--uniforms" => uniforms = parse_f32_csv(next_arg(args, &mut i, "--uniforms").map_err(CliError::usage)?, "--uniforms")?,
            "--inputs" => inputs = parse_f32_csv(next_arg(args, &mut i, "--inputs").map_err(CliError::usage)?, "--inputs")?,
            "--gpu-oracle" => gpu_oracle = true,
            "--json" => json = true,
            f if f.starts_with('-') => return Err(CliError::usage(format!("unknown flag `{f}` for `slime cluster verify-ml`"))),
            p if source.is_none() => source = Some(p.to_owned()),
            extra => return Err(CliError::usage(format!("unexpected argument `{extra}`"))),
        }
        i += 1;
    }
    let source = source.ok_or_else(|| CliError::usage("missing <file|pkg> for `slime cluster verify-ml`"))?;
    let fn_name = fn_name.ok_or_else(|| CliError::usage("missing --fn for `slime cluster verify-ml`"))?;
    if world_size == 0 {
        return Err(CliError::usage("--workers must be > 0"));
    }
    let backend = load_ml_backend(&source, gpu_oracle).map_err(CliError::runtime)?;
    let (ref_out, ref_sum) = exec_ml_batch(&backend, &fn_name, 0, &uniforms, &inputs)
        .map_err(CliError::runtime)?;
    let ref_sha = sha256_hex(&sha256_f32_le(&ref_out));

    let slime_bin = std::env::current_exe().map_err(|e| CliError::runtime(e.to_string()))?;
    let secret = sha256_hex(&generate_session_key().map_err(CliError::runtime)?.0);
    struct WorkerGuard(Vec<std::process::Child>);
    impl WorkerGuard {
        fn wait_all(mut self) {
            for mut c in self.0.drain(..) {
                let _ = c.wait();
            }
        }
    }
    impl Drop for WorkerGuard {
        fn drop(&mut self) {
            for mut c in self.0.drain(..) {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
    let mut children = WorkerGuard(Vec::with_capacity(world_size));
    let mut addrs = Vec::with_capacity(world_size);
    for rank in 0..world_size {
        let mut cmd = Command::new(&slime_bin);
        cmd.args([
            "cluster",
            "worker",
            "--listen",
            "127.0.0.1:0",
            "--rank",
            &rank.to_string(),
            "--world-size",
            &world_size.to_string(),
            "--secret",
            "env:SLIME_CLUSTER_SECRET",
            "--ml-source",
            &source,
        ]);
        if gpu_oracle {
            cmd.arg("--gpu-oracle");
        }
        let mut child = cmd
            .env("SLIME_CLUSTER_SECRET", &secret)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| CliError::runtime(format!("spawn ML worker {rank}: {e}")))?;
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(CliError::runtime("missing worker stdout"));
        };
        let mut line = String::new();
        if let Err(e) = BufReader::new(stdout).read_line(&mut line) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(CliError::runtime(format!("read READY from ML worker {rank}: {e}")));
        }
        let Some(addr) = line.trim().strip_prefix("READY ") else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(CliError::runtime(format!("ML worker {rank} failed READY: `{}`", line.trim())));
        };
        addrs.push(addr.to_owned());
        children.0.push(child);
    }
    let dist_res = run_ml_batch_on_live_workers(&addrs, &secret, &fn_name, &uniforms, &inputs);
    if dist_res.is_ok() {
        children.wait_all();
    } else {
        drop(children);
    }
    let dist = dist_res.map_err(CliError::runtime)?;
    let parity_exact = dist.outputs_sha256 == ref_sha && dist.exact_sum_i128 == ref_sum;
    if !parity_exact {
        return Err(CliError::runtime(format!(
            "E_PARITY_MISMATCH: cluster ML sha256={} sum={} != single-node sha256={ref_sha} sum={ref_sum}",
            dist.outputs_sha256, dist.exact_sum_i128
        )));
    }
    if json {
        println!(
            "{{\"schema_version\":1,\"subcommand\":\"verify-ml\",\"kernel\":\"{}\",\"gpu_oracle\":{gpu_oracle},\"world_size\":{world_size},\"outputs_sha256\":\"{}\",\"single_node_sha256\":\"{ref_sha}\",\"exact_sum_i128\":\"{}\",\"parity_exact\":true,\"bytes_tx\":{},\"bytes_rx\":{},\"elapsed_ms\":{:.3}}}",
            json_escape(&fn_name),
            dist.outputs_sha256,
            dist.exact_sum_i128,
            dist.bytes_tx,
            dist.bytes_rx,
            dist.elapsed_ms
        );
    } else {
        println!(
            "cluster verify-ml ok: kernel={fn_name} gpu_oracle={gpu_oracle} world={world_size} sha256={} parity_exact=true tx={} rx={}",
            dist.outputs_sha256, dist.bytes_tx, dist.bytes_rx
        );
    }
    Ok(0)
}

fn run(raw: &[String]) -> Result<i32, CliError> {
    let Some((sub, rest)) = raw.split_first() else {
        return Err(CliError::usage("usage: slime cluster <plan|worker|run|verify|run-ml|verify-ml> [options]"));
    };
    match sub.as_str() {
        "plan" => cmd_plan(rest),
        "worker" => cmd_worker(rest),
        "run" => cmd_run(rest),
        "verify" => cmd_verify(rest),
        "run-ml" => cmd_run_ml(rest),
        "verify-ml" => cmd_verify_ml(rest),
        other => Err(CliError::usage(format!("unknown `slime cluster` subcommand `{other}`"))),
    }
}
