//! Live source-level Content-Length DAP session over a running `slime-vm` `Vm`,
//! with multi-task wait chains, heap/table & GPU device resource views,
//! honest optimized variable visibility, CPU-copy `@gpu` kernel debugging,
//! snapshot-backed reverse navigation, safe isolated evaluation, and
//! quiescent-point hot-swap with explicit state migration and rollback.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{self, BufRead, Write};
use std::path::Path;

use slime_diagnostics::{FileId, SourceMap};
use slime_gpu::{GpuModule, GpuResourceTracker};
use slime_mir::{FuncId, Module, Span, TrapCode};
use slime_vm::debugger::{DebugStepOutcome, PendingWrite, VmDebugCursor};
use slime_vm::gpu_oracle::{GpuKernelDebugger, KernelStepOutcome, OracleValue};
use slime_vm::{CapabilityProvider, NullCapabilities, Value, Vm, VmExecSnapshot};

use crate::hot_swap::{prepare_hot_swap, HotSwapOutcome, StateMigrator};
use crate::json::{parse_json, push_json_str, read_framed, write_framed, JsonValue};
use crate::opt_visibility::{analyze_mir_frame_visibility, VisibilityReport};
use crate::values::{format_oracle_value, format_value, insert_value, leaf, DapVar, VarArena};

/// Line breakpoint with optional equality/truthiness condition and hit threshold.
#[derive(Clone, Debug)]
struct LineBreakpoint {
    file: String,
    requested_line: u32,
    bound_line: u32,
    condition: Option<String>,
    hit_condition: Option<u64>,
    hits: u64,
    verified: bool,
}

/// Recorded pre-write observation captured right before executing a write instruction.
#[derive(Clone, Debug)]
struct WriteRecord {
    step: u64,
    task_id: u32,
    target_name: String,
    before: Option<Value>,
    file: String,
    line: u32,
    col: u32,
}

/// Callback invoked by `slime/hotSwap` to compile updated source into a new `Module` + `SourceMap`.
pub type PendingHotSwapFn = Box<
    dyn FnMut(&str) -> Result<(Module, SourceMap), String>,
>;

/// Configuration for a [`LiveDapSession`].
#[derive(Clone, Debug)]
pub struct LiveDapConfig {
    /// Entrypoint function name.
    pub entry_fn: String,
    /// Typed entry arguments.
    pub args: Vec<Value>,
    /// Enable snapshot ring buffer for `stepBack` / `reverseContinue`.
    pub capture_reverse: bool,
    /// Maximum number of reverse-navigation snapshots retained.
    pub max_snapshots: usize,
    /// Treat target metadata as optimized when reporting variable visibility.
    pub is_optimized: bool,
    /// Optional explicit visibility report produced from DWARF/LLVM IR.
    pub external_visibility: Option<VisibilityReport>,
    /// Maximum steps executed during `evaluate` safe helper calls.
    pub eval_step_limit: u64,
}

impl Default for LiveDapConfig {
    fn default() -> Self {
        Self {
            entry_fn: "main".to_owned(),
            args: Vec::new(),
            capture_reverse: true,
            max_snapshots: 256,
            is_optimized: false,
            external_visibility: None,
            eval_step_limit: 50_000,
        }
    }
}

/// Stop state emitted by the live debugger.
#[derive(Clone, Debug)]
struct LastTrapState {
    code: TrapCode,
    message: String,
    file: String,
    line: u32,
    col: u32,
    last_write: Option<WriteRecord>,
}

struct GpuDebugTarget {
    module: GpuModule,
    entry: String,
    workgroups: [u32; 3],
    globals: BTreeMap<u32, OracleValue>,
    call_cursor: u64,
    step_cursor: u64,
    workgroup: [u32; 3],
    breakpoints: BTreeSet<u64>,
}

/// Live source-level DAP server owning the active `Module`, `SourceMap`, and optional GPU views.
pub struct LiveDapSession {
    module: Box<Module>,
    sources: SourceMap,
    config: LiveDapConfig,
    caps: Box<dyn CapabilityProvider>,
    device_tracker: Option<GpuResourceTracker>,
    gpu_module: Option<GpuDebugTarget>,
    hot_swap_compiler: Option<PendingHotSwapFn>,
    generation: u64,
    seq: u64,
    terminated: bool,
    paused: bool,
    line_breakpoints: Vec<LineBreakpoint>,
    func_breakpoints: BTreeSet<String>,
    data_breakpoints: BTreeSet<String>,
    frame_map: BTreeMap<u64, (u32, usize)>,
    next_frame_id: u64,
    var_arena: VarArena,
    history: Vec<(u64, VmDebugCursor, VmExecSnapshot)>,
    history_pos: usize,
    write_history: Vec<WriteRecord>,
    pending_write: Option<PendingWrite>,
    last_trap: Option<LastTrapState>,
    last_stop_step: u64,
    last_stop_reason: &'static str,
    last_stop_tid: u32,
    has_stopped_on_instruction: bool,
    /// Snapshot holding the live VM execution state bound to `self.module`.
    current_snap: Option<VmExecSnapshot>,
    current_cursor: VmDebugCursor,
    finished: bool,
    exit_value: Option<Value>,
}

impl LiveDapSession {
    /// Construct a live DAP session over a verified MIR `Module` and matching `SourceMap`.
    pub fn new(
        module: Module,
        sources: SourceMap,
        config: LiveDapConfig,
    ) -> Result<Self, String> {
        let entry_id = module
            .func_by_name(&config.entry_fn)
            .map(|f| f.id)
            .ok_or_else(|| format!("entry function `{}` not found", config.entry_fn))?;
        let mut vm = Vm::new(&module);
        let cursor = vm
            .debug_begin(entry_id, config.args.clone())
            .map_err(|e| e.to_string())?;
        let init_snap = vm.debug_capture_snapshot(cursor)?;
        let pending_write = vm.debug_next_info().and_then(|i| i.next_write);
        let history = if config.capture_reverse {
            vec![(0, cursor, init_snap.clone())]
        } else {
            Vec::new()
        };
        Ok(Self {
            module: Box::new(module),
            sources,
            config,
            caps: Box::new(NullCapabilities),
            device_tracker: None,
            gpu_module: None,
            hot_swap_compiler: None,
            generation: 0,
            seq: 1,
            terminated: false,
            paused: true,
            line_breakpoints: Vec::new(),
            func_breakpoints: BTreeSet::new(),
            data_breakpoints: BTreeSet::new(),
            frame_map: BTreeMap::new(),
            next_frame_id: 1,
            var_arena: VarArena::new(),
            history,
            history_pos: 0,
            write_history: Vec::new(),
            pending_write,
            last_trap: None,
            last_stop_step: 0,
            last_stop_reason: "entry",
            last_stop_tid: 0,
            has_stopped_on_instruction: false,
            current_snap: Some(init_snap),
            current_cursor: cursor,
            finished: false,
            exit_value: None,
        })
    }

    /// Attach a custom capability provider (e.g. scripted or sandboxed providers).
    pub fn with_capabilities(mut self, caps: Box<dyn CapabilityProvider>) -> Self {
        self.caps = caps;
        self
    }

    /// Attach a GPU resource tracker for the `Device Resources` view and `slime/deviceView`.
    pub fn with_device_tracker(mut self, tracker: GpuResourceTracker) -> Self {
        self.device_tracker = Some(tracker);
        self
    }

    /// Attach a lowered `GpuModule` kernel so `slime/inspectKernel` can step the CPU copy.
    pub fn with_gpu_kernel(
        mut self,
        gpu_module: GpuModule,
        entry_name: impl Into<String>,
        num_workgroups: [u32; 3],
        globals: BTreeMap<u32, OracleValue>,
    ) -> Self {
        self.gpu_module = Some(GpuDebugTarget {
            module: gpu_module,
            entry: entry_name.into(),
            workgroups: num_workgroups,
            globals,
            call_cursor: 0,
            step_cursor: 0,
            workgroup: [0, 0, 0],
            breakpoints: BTreeSet::new(),
        });
        self
    }

    /// Register a compiler callback enabling source-level `slime/hotSwap` requests.
    pub fn with_hot_swap_compiler(mut self, compiler: PendingHotSwapFn) -> Self {
        self.hot_swap_compiler = Some(compiler);
        self
    }

    /// True after `disconnect` or `terminate`.
    pub fn is_terminated(&self) -> bool {
        self.terminated
    }

    /// Active hot-swap generation counter.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Return the final return value if execution finished normally.
    pub fn exit_value(&self) -> Option<&Value> {
        self.exit_value.as_ref()
    }

    /// Borrow the active MIR module.
    pub fn module(&self) -> &Module {
        &self.module
    }

    /// Perform an explicit quiescent-point hot swap with a custom state migrator and validator.
    pub fn apply_hot_swap(
        &mut self,
        new_mod: Module,
        new_sources: SourceMap,
        migrator: &StateMigrator<'_>,
        validator: impl FnOnce(&[Value], &Module) -> Result<(), String>,
    ) -> HotSwapOutcome {
        let from_gen = self.generation;
        let to_gen = from_gen + 1;
        let Some(snap) = self.current_snap.clone() else {
            return HotSwapOutcome::RolledBack {
                kept_gen: from_gen,
                attempted_gen: to_gen,
                reason: "no active snapshot to migrate".to_owned(),
            };
        };
        let old_vm = match Vm::restore_exec_snapshot(&self.module, snap) {
            Ok(v) => v,
            Err(reason) => {
                return HotSwapOutcome::RolledBack {
                    kept_gen: from_gen,
                    attempted_gen: to_gen,
                    reason,
                };
            }
        };
        let prep = prepare_hot_swap(&old_vm, self.current_cursor, &new_mod, migrator, validator);
        let (_, migrated_snap, changed_funcs, migrated_frames) = match prep {
            Ok(ok) => ok,
            Err(reason) => {
                return HotSwapOutcome::RolledBack {
                    kept_gen: from_gen,
                    attempted_gen: to_gen,
                    reason,
                };
            }
        };
        let migrated_globals = migrated_snap.globals.len();
        *self.module = new_mod;
        self.sources = new_sources;
        self.current_snap = Some(migrated_snap.clone());
        self.generation = to_gen;
        self.rebind_all_breakpoints();
        self.history.clear();
        self.history_pos = 0;
        self.write_history.clear();
        self.pending_write = self
            .with_vm()
            .and_then(|vm| vm.debug_next_info().and_then(|i| i.next_write));
        if self.config.capture_reverse {
            self.push_history(self.last_stop_step, self.current_cursor, migrated_snap);
        }
        self.reset_stop_handles();
        HotSwapOutcome::Committed {
            from_gen,
            to_gen,
            changed_funcs,
            migrated_globals,
            migrated_frames,
        }
    }

    /// Handle one DAP JSON-RPC request and return 1+ JSON responses/events.
    pub fn handle_raw(&mut self, raw: &str) -> Result<Vec<String>, String> {
        let msg = parse_json(raw)?;
        let req_seq = msg.get("seq").and_then(JsonValue::as_u64).unwrap_or(0);
        let cmd = msg
            .get("command")
            .and_then(JsonValue::as_str)
            .ok_or("DAP request missing `command`")?;
        let args = msg.get("arguments");
        let mut out = Vec::new();

        match cmd {
            "initialize" => {
                let supports_back = self.config.capture_reverse;
                let body = format!(
                    "{{\"supportsConfigurationDoneRequest\":true,\"supportsStepBack\":{supports_back},\"supportsDataBreakpoints\":true,\"supportsFunctionBreakpoints\":true,\"supportsConditionalBreakpoints\":true,\"supportsHitConditionalBreakpoints\":true,\"supportsEvaluateForHovers\":true,\"supportsExceptionInfoRequest\":true,\"supportsLoadedSourcesRequest\":true,\"supportsTerminateRequest\":true}}"
                );
                out.push(self.response_ok(req_seq, cmd, &body));
                out.push(self.event("initialized", "{}"));
            }
            "launch" | "attach" => {
                out.push(self.response_ok(req_seq, cmd, "{}"));
            }
            "configurationDone" => {
                out.push(self.response_ok(req_seq, cmd, "{}"));
                out.push(self.stopped_event(self.last_stop_reason, self.last_stop_tid));
            }
            "setBreakpoints" => {
                let file = args
                    .and_then(|a| a.get("source"))
                    .and_then(|s| s.get("path"))
                    .and_then(JsonValue::as_str)
                    .unwrap_or("");
                let norm = normalize_path(file);
                self.line_breakpoints
                    .retain(|bp| normalize_path(&bp.file) != norm);
                let mut body = String::from("{\"breakpoints\":[");
                if let Some(bps) = args
                    .and_then(|a| a.get("breakpoints"))
                    .and_then(JsonValue::as_array)
                {
                    for (i, bp) in bps.iter().enumerate() {
                        if i > 0 {
                            body.push(',');
                        }
                        let line = bp.get("line").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
                        let condition = bp
                            .get("condition")
                            .and_then(JsonValue::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .map(str::to_owned);
                        let hit_condition = bp
                            .get("hitCondition")
                            .and_then(JsonValue::as_str)
                            .and_then(|s| s.trim().parse::<u64>().ok());
                        let bound = bind_line(&self.module, &self.sources, file, line);
                        let cond_err = condition
                            .as_deref()
                            .and_then(|c| validate_condition(c).err());
                        let verified = bound.is_some() && cond_err.is_none();
                        let bound_line = bound.unwrap_or(line);
                        self.line_breakpoints.push(LineBreakpoint {
                            file: file.to_owned(),
                            requested_line: line,
                            bound_line,
                            condition,
                            hit_condition,
                            hits: 0,
                            verified,
                        });
                        if let Some(err_msg) = cond_err {
                            let _ = write!(body, "{{\"verified\":false,\"line\":{bound_line},\"message\":");
                            push_json_str(&mut body, &err_msg);
                            body.push('}');
                        } else {
                            let _ = write!(body, "{{\"verified\":{verified},\"line\":{bound_line}}}");
                        }
                    }
                }
                body.push_str("]}");
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "setFunctionBreakpoints" => {
                self.func_breakpoints.clear();
                let mut body = String::from("{\"breakpoints\":[");
                if let Some(bps) = args
                    .and_then(|a| a.get("breakpoints"))
                    .and_then(JsonValue::as_array)
                {
                    for (i, bp) in bps.iter().enumerate() {
                        if i > 0 {
                            body.push(',');
                        }
                        let name = bp.get("name").and_then(JsonValue::as_str).unwrap_or("");
                        let verified = self
                            .module
                            .functions
                            .iter()
                            .any(|f| func_name_matches(&f.name, name));
                        if !name.is_empty() {
                            self.func_breakpoints.insert(name.to_owned());
                        }
                        let _ = write!(body, "{{\"verified\":{verified}}}");
                    }
                }
                body.push_str("]}");
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "dataBreakpointInfo" => {
                let name = args
                    .and_then(|a| a.get("name"))
                    .and_then(JsonValue::as_str)
                    .unwrap_or("");
                let mut body = String::from("{\"dataId\":");
                push_json_str(&mut body, name);
                body.push_str(",\"description\":");
                push_json_str(&mut body, &format!("write watchpoint on `{name}`"));
                body.push_str(",\"accessTypes\":[\"write\"]}");
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "setDataBreakpoints" => {
                self.data_breakpoints.clear();
                let mut body = String::from("{\"breakpoints\":[");
                if let Some(bps) = args
                    .and_then(|a| a.get("breakpoints"))
                    .and_then(JsonValue::as_array)
                {
                    for (i, bp) in bps.iter().enumerate() {
                        if i > 0 {
                            body.push(',');
                        }
                        let data_id = bp
                            .get("dataId")
                            .and_then(JsonValue::as_str)
                            .unwrap_or("");
                        if !data_id.is_empty() {
                            self.data_breakpoints.insert(data_id.to_owned());
                        }
                        body.push_str("{\"verified\":true}");
                    }
                }
                body.push_str("]}");
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "continue" => {
                self.reset_stop_handles();
                let (reason, tid) = self.run_until_stop(StopMode::Continue);
                out.push(self.response_ok(req_seq, cmd, "{\"allThreadsContinued\":true}"));
                out.push(self.stopped_event(reason, tid));
            }
            "next" => {
                self.reset_stop_handles();
                let (reason, tid) = self.run_until_stop(StopMode::StepOver);
                out.push(self.response_ok(req_seq, cmd, "{}"));
                out.push(self.stopped_event(reason, tid));
            }
            "stepIn" => {
                self.reset_stop_handles();
                let (reason, tid) = self.run_until_stop(StopMode::StepIn);
                out.push(self.response_ok(req_seq, cmd, "{}"));
                out.push(self.stopped_event(reason, tid));
            }
            "stepOut" => {
                self.reset_stop_handles();
                let (reason, tid) = self.run_until_stop(StopMode::StepOut);
                out.push(self.response_ok(req_seq, cmd, "{}"));
                out.push(self.stopped_event(reason, tid));
            }
            "pause" => {
                self.paused = true;
                out.push(self.response_ok(req_seq, cmd, "{}"));
                out.push(self.stopped_event("pause", self.last_stop_tid));
            }
            "stepBack" => {
                self.reset_stop_handles();
                if !self.config.capture_reverse {
                    out.push(self.response_err(
                        req_seq,
                        cmd,
                        "reverse navigation disabled (launch with capture_reverse / --capture)",
                    ));
                } else if self.history_pos == 0 {
                    out.push(self.response_ok(req_seq, cmd, "{}"));
                    out.push(self.stopped_event("entry", self.last_stop_tid));
                } else {
                    let target_pos = self.history_pos - 1;
                    let (step, cursor, snap) = self.history[target_pos].clone();
                    match Vm::restore_exec_snapshot(&self.module, snap.clone()) {
                        Ok(vm) => {
                            self.history_pos = target_pos;
                            self.current_snap = Some(snap);
                            self.current_cursor = cursor;
                            self.last_stop_step = step;
                            self.last_trap = None;
                            self.finished = false;
                            self.last_stop_reason = "step";
                            self.last_stop_tid = vm.debug_active_task_id();
                            self.pending_write = vm.debug_next_info().and_then(|i| i.next_write);
                            out.push(self.response_ok(req_seq, cmd, "{}"));
                            out.push(self.stopped_event("step", self.last_stop_tid));
                        }
                        Err(err) => {
                            out.push(self.response_err(req_seq, cmd, &format!("stepBack failed: {err}")));
                        }
                    }
                }
            }
            "reverseContinue" => {
                self.reset_stop_handles();
                if !self.config.capture_reverse {
                    out.push(self.response_err(
                        req_seq,
                        cmd,
                        "reverse navigation disabled (launch with capture_reverse / --capture)",
                    ));
                } else {
                    let (reason, tid) = self.reverse_continue();
                    out.push(self.response_ok(req_seq, cmd, "{}"));
                    out.push(self.stopped_event(reason, tid));
                }
            }
            "threads" => {
                let mut body = String::from("{\"threads\":[");
                if let Some(vm) = self.with_vm() {
                    let report = vm.debug_task_wait_chains();
                    for (i, t) in report.tasks.iter().enumerate() {
                        if i > 0 {
                            body.push(',');
                        }
                        let label = if t.wait_kind != "none" {
                            format!("task-{} ({}: {})", t.task_id, t.status, t.wait_kind)
                        } else {
                            format!("task-{} ({})", t.task_id, t.status)
                        };
                        let _ = write!(body, "{{\"id\":{},\"name\":", t.task_id);
                        push_json_str(&mut body, &label);
                        body.push('}');
                    }
                } else {
                    body.push_str("{\"id\":0,\"name\":\"task-0 (exited)\"}");
                }
                body.push_str("]}");
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "stackTrace" => {
                let tid = args
                    .and_then(|a| a.get("threadId"))
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(self.last_stop_tid as u64) as u32;
                let start = args
                    .and_then(|a| a.get("startFrame"))
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(0) as usize;
                let levels = args
                    .and_then(|a| a.get("levels"))
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(0) as usize;
                let mut body = String::from("{\"stackFrames\":[");
                let mut total = 0usize;
                let mut frame_entries = Vec::new();
                if let Some(vm) = self.with_vm() {
                    let frames = vm.debug_frames_for_task(tid);
                    total = frames.len();
                    let end = if levels == 0 {
                        total
                    } else {
                        start.saturating_add(levels).min(total)
                    };
                    for fv in frames.iter().skip(start).take(end.saturating_sub(start)) {
                        let (file, line, col) = span_to_loc(&self.sources, fv.span);
                        frame_entries.push((fv.frame_index, fv.func_name.clone(), file, line, col));
                    }
                }
                for (emitted, (frame_index, func_name, file, line, col)) in frame_entries.into_iter().enumerate() {
                    if emitted > 0 {
                        body.push(',');
                    }
                    let fid = self.next_frame_id;
                    self.next_frame_id += 1;
                    self.frame_map.insert(fid, (tid, frame_index));
                    let _ = write!(body, "{{\"id\":{fid},\"name\":");
                    push_json_str(&mut body, &func_name);
                    body.push_str(",\"source\":{\"path\":");
                    push_json_str(&mut body, &file);
                    let _ = write!(body, "}},\"line\":{line},\"column\":{col}}}");
                }
                let _ = write!(body, "],\"totalFrames\":{total}}}");
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "scopes" => {
                let fid = args
                    .and_then(|a| a.get("frameId"))
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(0);
                let (tid, frame_idx) = self
                    .frame_map
                    .get(&fid)
                    .copied()
                    .unwrap_or((self.last_stop_tid, 0));
                let body = self.build_scopes_json(tid, frame_idx);
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "variables" => {
                let vref = args
                    .and_then(|a| a.get("variablesReference"))
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(0);
                let start = args
                    .and_then(|a| a.get("start"))
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(0) as usize;
                let count = args
                    .and_then(|a| a.get("count"))
                    .and_then(JsonValue::as_u64)
                    .map(|n| n as usize);
                let items = self.var_arena.get(vref);
                let slice = match count {
                    Some(n) => items.get(start..start.saturating_add(n).min(items.len())).unwrap_or(&[]),
                    None => items.get(start..).unwrap_or(&[]),
                };
                let mut body = String::from("{\"variables\":[");
                for (i, var) in slice.iter().enumerate() {
                    if i > 0 {
                        body.push(',');
                    }
                    push_dap_var(&mut body, var);
                }
                body.push_str("]}");
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "evaluate" => {
                let expr = args
                    .and_then(|a| a.get("expression"))
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .trim();
                let fid = args.and_then(|a| a.get("frameId")).and_then(JsonValue::as_u64);
                let (tid, frame_idx) = fid
                    .and_then(|f| self.frame_map.get(&f).copied())
                    .unwrap_or_else(|| {
                        let depth = self.with_vm().map_or(0, |v| v.debug_call_depth(self.last_stop_tid));
                        (self.last_stop_tid, depth.saturating_sub(1))
                    });
                match self.evaluate_expr(tid, frame_idx, expr) {
                    Ok(var) => {
                        let mut body = String::from("{\"result\":");
                        push_json_str(&mut body, &var.value);
                        body.push_str(",\"type\":");
                        push_json_str(&mut body, &var.type_name);
                        let _ = write!(body, ",\"variablesReference\":{}}}", var.variables_reference);
                        out.push(self.response_ok(req_seq, cmd, &body));
                    }
                    Err(msg) => out.push(self.response_err(req_seq, cmd, &msg)),
                }
            }
            "exceptionInfo" => {
                if let Some(trap) = &self.last_trap {
                    let mut body = String::from("{\"exceptionId\":");
                    push_json_str(&mut body, &format!("{:?}", trap.code));
                    body.push_str(",\"description\":");
                    push_json_str(&mut body, &trap.message);
                    body.push_str(",\"breakMode\":\"always\",\"details\":{\"message\":");
                    push_json_str(&mut body, &trap.message);
                    body.push_str(",\"source\":{\"path\":");
                    push_json_str(&mut body, &trap.file);
                    let _ = write!(body, "}},\"line\":{},\"column\":{}", trap.line, trap.col);
                    if let Some(lw) = &trap.last_write {
                        body.push_str(",\"beforeWriteTarget\":");
                        push_json_str(&mut body, &lw.target_name);
                        body.push_str(",\"beforeWriteValue\":");
                        let bstr = lw
                            .before
                            .as_ref()
                            .map_or_else(|| "<uninitialized>".to_owned(), |v| format_value(&self.module, v));
                        push_json_str(&mut body, &bstr);
                    }
                    body.push_str("}}");
                    out.push(self.response_ok(req_seq, cmd, &body));
                } else {
                    out.push(self.response_ok(
                        req_seq,
                        cmd,
                        "{\"exceptionId\":\"none\",\"description\":\"no active trap\",\"breakMode\":\"never\"}",
                    ));
                }
            }
            "loadedSources" => {
                let mut body = String::from("{\"sources\":[");
                for (i, sf) in self.sources.files().enumerate() {
                    if i > 0 {
                        body.push(',');
                    }
                    body.push_str("{\"name\":");
                    push_json_str(&mut body, sf.name());
                    body.push_str(",\"path\":");
                    push_json_str(&mut body, sf.name());
                    let _ = write!(body, ",\"sourceReference\":{}}}", sf.id().0 + 1);
                }
                body.push_str("]}");
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "source" => {
                let sref = args
                    .and_then(|a| a.get("sourceReference"))
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(0);
                let path = args
                    .and_then(|a| a.get("source"))
                    .and_then(|s| s.get("path"))
                    .and_then(JsonValue::as_str);
                let found = if sref > 0 {
                    self.sources.get(FileId((sref - 1) as u32))
                } else if let Some(p) = path {
                    let norm = normalize_path(p);
                    self.sources.files().find(|sf| normalize_path(sf.name()) == norm)
                } else {
                    None
                };
                match found {
                    Some(sf) => {
                        let mut body = String::from("{\"content\":");
                        push_json_str(&mut body, sf.source());
                        body.push('}');
                        out.push(self.response_ok(req_seq, cmd, &body));
                    }
                    None => out.push(self.response_err(req_seq, cmd, "source not loaded")),
                }
            }
            "slime/taskWaitChain" => {
                let body = self.task_wait_chain_json();
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "slime/heapView" => {
                let body = self.heap_view_json();
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "slime/deviceView" => {
                let body = self.device_view_json();
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "slime/optVisibility" => {
                let body = self.opt_visibility_json();
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "slime/inspectKernel" => {
                let bp_step = args
                    .and_then(|a| a.get("breakAtStep"))
                    .and_then(JsonValue::as_u64);
                let single_step = args
                    .and_then(|a| a.get("step"))
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false);
                let reset = args
                    .and_then(|a| a.get("reset"))
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false);
                let wg = args
                    .and_then(|a| a.get("workgroup"))
                    .and_then(JsonValue::as_array)
                    .and_then(|arr| {
                        Some([
                            arr.first()?.as_u64()? as u32,
                            arr.get(1)?.as_u64()? as u32,
                            arr.get(2)?.as_u64()? as u32,
                        ])
                    });
                match self.inspect_gpu_kernel_json(bp_step, single_step, reset, wg) {
                    Ok(body) => out.push(self.response_ok(req_seq, cmd, &body)),
                    Err(msg) => out.push(self.response_err(req_seq, cmd, &msg)),
                }
            }
            "slime/hotSwap" => {
                let Some(source_text) = args.and_then(|a| a.get("source")).and_then(JsonValue::as_str) else {
                    out.push(self.response_err(req_seq, cmd, "slime/hotSwap requires `arguments.source`"));
                    return Ok(out);
                };
                let Some(mut compiler) = self.hot_swap_compiler.take() else {
                    out.push(self.response_err(req_seq, cmd, "hot-swap compiler not configured"));
                    return Ok(out);
                };
                let compiled = compiler(source_text);
                self.hot_swap_compiler = Some(compiler);
                let (new_mod, new_sources) = match compiled {
                    Ok(pair) => pair,
                    Err(msg) => {
                        let mut body = String::from("{\"status\":\"rolled_back\",\"kept_gen\":");
                        let _ = write!(body, "{},\"reason\":", self.generation);
                        push_json_str(&mut body, &msg);
                        body.push('}');
                        out.push(self.response_ok(req_seq, cmd, &body));
                        return Ok(out);
                    }
                };
                match self.apply_hot_swap(new_mod, new_sources, &StateMigrator::Identity, |_, _| Ok(())) {
                    HotSwapOutcome::Committed {
                        from_gen,
                        to_gen,
                        changed_funcs,
                        migrated_globals,
                        migrated_frames,
                    } => {
                        let mut body = format!(
                            "{{\"status\":\"committed\",\"from_gen\":{from_gen},\"to_gen\":{to_gen},\"migrated_globals\":{migrated_globals},\"migrated_frames\":{migrated_frames},\"changed_funcs\":["
                        );
                        for (i, f) in changed_funcs.iter().enumerate() {
                            if i > 0 {
                                body.push(',');
                            }
                            push_json_str(&mut body, f);
                        }
                        body.push_str("]}");
                        out.push(self.response_ok(req_seq, cmd, &body));
                    }
                    HotSwapOutcome::RolledBack {
                        kept_gen,
                        attempted_gen,
                        reason,
                    } => {
                        let mut body = format!(
                            "{{\"status\":\"rolled_back\",\"kept_gen\":{kept_gen},\"attempted_gen\":{attempted_gen},\"reason\":"
                        );
                        push_json_str(&mut body, &reason);
                        body.push('}');
                        out.push(self.response_ok(req_seq, cmd, &body));
                    }
                }
            }
            "disconnect" | "terminate" => {
                self.terminated = true;
                out.push(self.response_ok(req_seq, cmd, "{}"));
                out.push(self.event("terminated", "{}"));
            }
            _ => {
                out.push(self.response_err(req_seq, cmd, &format!("unsupported command `{cmd}`")));
            }
        }
        Ok(out)
    }

    fn with_vm(&self) -> Option<Vm<'_>> {
        let snap = self.current_snap.clone()?;
        Vm::restore_exec_snapshot(&self.module, snap).ok()
    }

    fn run_until_stop(&mut self, mode: StopMode) -> (&'static str, u32) {
        if self.finished {
            return ("exit", self.last_stop_tid);
        }
        let Some(snap) = self.current_snap.take() else {
            return ("exit", self.last_stop_tid);
        };
        let module = self.module.as_ref();
        let mut vm = match Vm::restore_exec_snapshot(module, snap) {
            Ok(v) => v,
            Err(msg) => {
                self.finished = true;
                self.last_trap = Some(LastTrapState {
                    code: TrapCode::Panic,
                    message: msg,
                    file: "<vm>".to_owned(),
                    line: 0,
                    col: 0,
                    last_write: None,
                });
                return ("exception", self.last_stop_tid);
            }
        };
        let start_depth = vm.debug_call_depth(vm.debug_active_task_id());
        let start_tid = vm.debug_active_task_id();
        let start_loc = vm
            .debug_next_info()
            .map(|i| span_to_loc(&self.sources, i.span));
        let mut left_start_line = !matches!(mode, StopMode::Continue) || !self.has_stopped_on_instruction;
        self.has_stopped_on_instruction = true;
        let mut cursor = self.current_cursor;
        let mut steps_taken = 0u64;
        const MAX_CONTINUE_STEPS: u64 = 10_000_000;

        // Before stepping from initial entry, check whether the entry instruction itself hits a breakpoint.
        if matches!(mode, StopMode::Continue) && self.last_stop_step == 0 {
            if let Some(info) = vm.debug_next_info() {
                let (file, line, _) = span_to_loc(&self.sources, info.span);
                if check_line_breakpoint(
                    &mut self.line_breakpoints,
                    module,
                    &self.sources,
                    &vm,
                    info.task_id,
                    &file,
                    line,
                    true,
                ) {
                    self.current_snap = vm.debug_capture_snapshot(cursor).ok();
                    self.current_cursor = cursor;
                    self.last_stop_reason = "breakpoint";
                    self.last_stop_tid = info.task_id;
                    return ("breakpoint", info.task_id);
                }
            }
        }

        loop {
            steps_taken += 1;
            if steps_taken > MAX_CONTINUE_STEPS {
                self.current_snap = vm.debug_capture_snapshot(cursor).ok();
                self.current_cursor = cursor;
                self.last_stop_reason = "pause";
                self.last_stop_tid = vm.debug_active_task_id();
                return ("pause", self.last_stop_tid);
            }

            // Record the exact pre-write value BEFORE executing the statement.
            let pre_info = vm.debug_next_info();
            // Record only user-visible writes (skip compiler temporaries) so
            // exceptionInfo / Write History always show the true source variable before a failing write.
            let pre_write = pre_info.as_ref().and_then(|info| {
                info.next_write.as_ref().filter(|pw| !pw.is_temporary).map(|pw| {
                    let (file, line, col) = span_to_loc(&self.sources, pw.span);
                    WriteRecord {
                        step: self.last_stop_step + 1,
                        task_id: info.task_id,
                        target_name: pw.target_name.clone(),
                        before: pw.before.clone(),
                        file,
                        line,
                        col,
                    }
                })
            });
            let mut tracer: Option<&mut dyn slime_vm::WriteTraceHook> = None;
            let outcome = vm.debug_step_one(&mut cursor, self.caps.as_mut(), &mut tracer);
            self.last_stop_step += 1;

            if let Some(ref wr) = pre_write {
                self.write_history.push(wr.clone());
                if self.write_history.len() > 256 {
                    self.write_history.remove(0);
                }
            }

            match outcome {
                Ok(DebugStepOutcome::Returned(val)) => {
                    self.finished = true;
                    self.exit_value = Some(val);
                    self.current_snap = vm.debug_capture_snapshot(cursor).ok();
                    self.current_cursor = cursor;
                    self.pending_write = None;
                    self.last_stop_reason = "exit";
                    return ("exit", self.last_stop_tid);
                }
                Ok(DebugStepOutcome::Trapped {
                    code,
                    message,
                    span,
                    ..
                }) => {
                    let (file, line, col) = span_to_loc(&self.sources, span);
                    self.last_trap = Some(LastTrapState {
                        code,
                        message,
                        file,
                        line,
                        col,
                        last_write: pre_write.or_else(|| self.write_history.last().cloned()),
                    });
                    self.current_snap = vm.debug_capture_snapshot(cursor).ok();
                    self.current_cursor = cursor;
                    self.finished = true;
                    self.last_stop_reason = "exception";
                    self.last_stop_tid = vm.debug_active_task_id();
                    return ("exception", self.last_stop_tid);
                }
                Ok(DebugStepOutcome::Paused {
                    task_id,
                    span,
                    call_depth,
                    next_is_call,
                    next_write,
                    ..
                }) => {
                    self.last_stop_tid = task_id;
                    self.pending_write = next_write;
                    if self.config.capture_reverse {
                        if let Ok(snap) = vm.debug_capture_snapshot(cursor) {
                            push_history_ring(
                                &mut self.history,
                                &mut self.history_pos,
                                self.config.max_snapshots,
                                self.last_stop_step,
                                cursor,
                                snap,
                            );
                        }
                    }

                    // 1. Data watchpoint check on the just-executed write.
                    if let Some(ref wr) = pre_write {
                        if self.data_breakpoints.iter().any(|db| matches_data_breakpoint(&wr.target_name, db)) {
                            self.current_snap = vm.debug_capture_snapshot(cursor).ok();
                            self.current_cursor = cursor;
                            self.last_stop_reason = "data breakpoint";
                            return ("data breakpoint", task_id);
                        }
                    }

                    // 2. Function breakpoint check when poised at a call terminator.
                    if let Some(callee_id) = next_is_call {
                        if let Some(f) = self.module.functions.get(callee_id.index()) {
                            if self.func_breakpoints.iter().any(|bp| func_name_matches(&f.name, bp)) {
                                self.current_snap = vm.debug_capture_snapshot(cursor).ok();
                                self.current_cursor = cursor;
                                self.last_stop_reason = "function breakpoint";
                                return ("function breakpoint", task_id);
                            }
                        }
                    }

                    // 3. Line breakpoint check (avoid immediately re-triggering the start line on Continue).
                    let (file, line, _) = span_to_loc(&self.sources, span);
                    let on_start_line = start_loc
                        .as_ref()
                        .is_some_and(|(sf, sl, _)| paths_match(&self.sources, sf, &file) && *sl == line);
                    if !on_start_line {
                        left_start_line = true;
                    }
                    if left_start_line
                        && check_line_breakpoint(
                            &mut self.line_breakpoints,
                            module,
                            &self.sources,
                            &vm,
                            task_id,
                            &file,
                            line,
                            true,
                        )
                    {
                        self.current_snap = vm.debug_capture_snapshot(cursor).ok();
                        self.current_cursor = cursor;
                        self.last_stop_reason = "breakpoint";
                        return ("breakpoint", task_id);
                    }

                    // 4. Stepping mode stop checks.
                    let cur_loc = (file, line);
                    let moved_line = start_loc
                        .as_ref()
                        .map_or(true, |(sf, sl, _)| !paths_match(&self.sources, sf, &cur_loc.0) || *sl != cur_loc.1);
                    let stop = match mode {
                        StopMode::Continue => false,
                        StopMode::StepIn => moved_line || call_depth != start_depth,
                        StopMode::StepOver => {
                            task_id == start_tid && call_depth <= start_depth && (moved_line || call_depth < start_depth)
                        }
                        StopMode::StepOut => task_id == start_tid && call_depth < start_depth,
                    };
                    if stop {
                        self.current_snap = vm.debug_capture_snapshot(cursor).ok();
                        self.current_cursor = cursor;
                        self.last_stop_reason = "step";
                        return ("step", task_id);
                    }
                }
                Err(err) => {
                    self.finished = true;
                    self.last_trap = Some(LastTrapState {
                        code: TrapCode::Panic,
                        message: err.to_string(),
                        file: "<vm>".to_owned(),
                        line: 0,
                        col: 0,
                        last_write: pre_write,
                    });
                    self.last_stop_reason = "exception";
                    return ("exception", self.last_stop_tid);
                }
            }
        }
    }

    fn reverse_continue(&mut self) -> (&'static str, u32) {
        let module = self.module.as_ref();
        while self.history_pos > 0 {
            self.history_pos -= 1;
            let (step, cursor, snap) = self.history[self.history_pos].clone();
            if let Ok(vm) = Vm::restore_exec_snapshot(module, snap.clone()) {
                if let Some(info) = vm.debug_next_info() {
                    let (file, line, _) = span_to_loc(&self.sources, info.span);
                    if check_line_breakpoint(
                        &mut self.line_breakpoints,
                        module,
                        &self.sources,
                        &vm,
                        info.task_id,
                        &file,
                        line,
                        false,
                    ) {
                        self.current_snap = Some(snap);
                        self.current_cursor = cursor;
                        self.last_stop_step = step;
                        self.last_stop_tid = info.task_id;
                        self.pending_write = info.next_write;
                        self.last_stop_reason = "breakpoint";
                        self.finished = false;
                        return ("breakpoint", info.task_id);
                    }
                    if let Some(callee_id) = info.next_is_call {
                        if let Some(f) = self.module.functions.get(callee_id.index()) {
                            if self.func_breakpoints.iter().any(|bp| func_name_matches(&f.name, bp)) {
                                self.current_snap = Some(snap);
                                self.current_cursor = cursor;
                                self.last_stop_step = step;
                                self.last_stop_tid = info.task_id;
                                self.pending_write = info.next_write;
                                self.last_stop_reason = "function breakpoint";
                                self.finished = false;
                                return ("function breakpoint", info.task_id);
                            }
                        }
                    }
                    if let Some(ref pw) = info.next_write {
                        if self.data_breakpoints.iter().any(|db| matches_data_breakpoint(&pw.target_name, db)) {
                            self.current_snap = Some(snap);
                            self.current_cursor = cursor;
                            self.last_stop_step = step;
                            self.last_stop_tid = info.task_id;
                            self.pending_write = info.next_write;
                            self.last_stop_reason = "data breakpoint";
                            self.finished = false;
                            return ("data breakpoint", info.task_id);
                        }
                    }
                }
            }
        }
        if let Some((step, cursor, snap)) = self.history.first().cloned() {
            self.current_snap = Some(snap);
            self.current_cursor = cursor;
            self.last_stop_step = step;
            self.finished = false;
        }
        self.last_stop_reason = "entry";
        ("entry", self.last_stop_tid)
    }

    fn rebind_all_breakpoints(&mut self) {
        for bp in &mut self.line_breakpoints {
            match bind_line(&self.module, &self.sources, &bp.file, bp.requested_line) {
                Some(line) => {
                    bp.bound_line = line;
                    bp.verified = true;
                }
                None => bp.verified = false,
            }
        }
    }

    fn push_history(&mut self, step: u64, cursor: VmDebugCursor, snap: VmExecSnapshot) {
        push_history_ring(
            &mut self.history,
            &mut self.history_pos,
            self.config.max_snapshots,
            step,
            cursor,
            snap,
        );
    }

    fn build_scopes_json(&mut self, tid: u32, frame_idx: usize) -> String {
        let Some(snap) = self.current_snap.clone() else {
            return "{\"scopes\":[]}".to_owned();
        };
        let Ok(vm) = Vm::restore_exec_snapshot(&self.module, snap) else {
            return "{\"scopes\":[]}".to_owned();
        };
        let module = &self.module;
        let sources = &self.sources;
        let arena = &mut self.var_arena;
        let frames = vm.debug_frames_for_task(tid);
        let fv_opt = frames
            .iter()
            .find(|f| f.frame_index == frame_idx)
            .or_else(|| frames.first());
        let mut params = Vec::new();
        let mut locals = Vec::new();
        let mut opt_vis = Vec::new();

        if let Some(fv) = fv_opt {
            if let Some(func) = module.functions.get(fv.func_id.index()) {
                let init_flags: Vec<bool> = fv.locals.iter().map(|(_, _, _, v)| v.is_some()).collect();
                let vis_entries = analyze_mir_frame_visibility(
                    func,
                    fv.block,
                    fv.stmt_idx,
                    &init_flags,
                    Some(sources),
                    self.config.is_optimized,
                );
                let mut vis_by_name = BTreeMap::new();
                for ve in vis_entries {
                    opt_vis.push(leaf(ve.var_name.clone(), ve.visibility.describe(), ve.visibility.kind_str()));
                    vis_by_name.insert(ve.var_name, ve.visibility);
                }
                for (lid, name, is_temp, val_opt) in &fv.locals {
                    if *is_temp {
                        continue;
                    }
                    let var = match val_opt {
                        Some(val) => insert_value(arena, Some(&vm), module, name.clone(), val, 0),
                        None => {
                            let msg = vis_by_name
                                .get(name)
                                .map_or_else(|| "<optimized out: uninitialized>".to_owned(), |v| v.describe());
                            leaf(name.clone(), msg, "optimized_out")
                        }
                    };
                    if (*lid as usize) < func.param_count {
                        params.push(var);
                    } else {
                        locals.push(var);
                    }
                }
            }
        }
        let locals_ref = arena.alloc(locals);
        let params_ref = arena.alloc(params);

        let globals: Vec<DapVar> = module
            .globals
            .iter()
            .zip(&vm.globals)
            .map(|(gd, gv)| insert_value(arena, Some(&vm), module, gd.name.clone(), gv, 0))
            .collect();
        let globals_ref = arena.alloc(globals);

        let report = vm.debug_task_wait_chains();
        let mut task_vars = Vec::new();
        for t in &report.tasks {
            let desc = format!(
                "status={}, wait={}, parent={:?}, frames={}",
                t.status, t.wait_kind, t.parent, t.frames.len()
            );
            task_vars.push(leaf(format!("task-{}", t.task_id), desc, "task"));
        }
        for e in &report.wait_edges {
            task_vars.push(leaf(format!("edge t{}->{:?}", e.from_task, e.to_task), e.reason.clone(), e.kind.clone()));
        }
        if !report.cycles.is_empty() {
            task_vars.push(leaf("cycles", format!("{:?}", report.cycles), "deadlock"));
        }
        let tasks_ref = arena.alloc(task_vars);

        let heap = vm.debug_heap_resources();
        let mut heap_vars = vec![
            leaf("alloc_count", heap.alloc_count.to_string(), "u64"),
            leaf("free_count", heap.free_count.to_string(), "u64"),
            leaf("drop_count", heap.drop_count.to_string(), "u64"),
            leaf("reserved_bytes", heap.reserved_bytes.to_string(), "u64"),
            leaf("heap_cells", heap.heap_cells.len().to_string(), "usize"),
            leaf("tables", heap.tables.len().to_string(), "usize"),
        ];
        for tbl in &heap.tables {
            heap_vars.push(leaf(
                format!("table#{} (arena {})", tbl.table_id, tbl.arena_id),
                format!(
                    "live={} cap={} alive={} exhausted={} free={}",
                    tbl.live_rows, tbl.capacity, tbl.alive_slots, tbl.exhausted_slots, tbl.free_slots
                ),
                tbl.struct_name.clone().unwrap_or_else(|| "table".to_owned()),
            ));
        }
        let heap_ref = arena.alloc(heap_vars);

        let mut dev_vars = Vec::new();
        if let Some(tracker) = &self.device_tracker {
            let st = tracker.stats();
            dev_vars.push(leaf("epoch", st.epoch.0.to_string(), "u64"));
            dev_vars.push(leaf("device_lost", st.device_lost.to_string(), "bool"));
            dev_vars.push(leaf("live_buffers", st.live_buffers.to_string(), "usize"));
            dev_vars.push(leaf("active_bytes", st.active_bytes.to_string(), "u64"));
            dev_vars.push(leaf("pending_release_bytes", st.pending_release_bytes.to_string(), "u64"));
            dev_vars.push(leaf("retiring_abandoned_bytes", st.retiring_abandoned_bytes.to_string(), "u64"));
            dev_vars.push(leaf("active_submissions", st.active_submissions.to_string(), "usize"));
            dev_vars.push(leaf("active_maps", st.active_maps.to_string(), "usize"));
            dev_vars.push(leaf("active_readbacks", st.active_readbacks.to_string(), "usize"));
        } else {
            dev_vars.push(leaf("status", "no GPU device tracker attached", "info"));
        }
        let dev_ref = arena.alloc(dev_vars);
        let vis_ref = arena.alloc(opt_vis);

        let writes: Vec<DapVar> = self
            .write_history
            .iter()
            .rev()
            .take(32)
            .map(|wr| {
                let bval = wr
                    .before
                    .as_ref()
                    .map_or_else(|| "<uninitialized>".to_owned(), |v| format_value(module, v));
                leaf(
                    format!("#{} t{} {} ({}:{}:{})", wr.step, wr.task_id, wr.target_name, wr.file, wr.line, wr.col),
                    format!("before={bval}"),
                    "write",
                )
            })
            .collect();
        let writes_ref = arena.alloc(writes);

        format!(
            "{{\"scopes\":[\
            {{\"name\":\"Locals\",\"variablesReference\":{locals_ref},\"expensive\":false}},\
            {{\"name\":\"Parameters\",\"variablesReference\":{params_ref},\"expensive\":false}},\
            {{\"name\":\"Globals\",\"variablesReference\":{globals_ref},\"expensive\":false}},\
            {{\"name\":\"Task Wait Chain\",\"variablesReference\":{tasks_ref},\"expensive\":false}},\
            {{\"name\":\"Heap Resources\",\"variablesReference\":{heap_ref},\"expensive\":false}},\
            {{\"name\":\"Device Resources\",\"variablesReference\":{dev_ref},\"expensive\":false}},\
            {{\"name\":\"Optimized Visibility\",\"variablesReference\":{vis_ref},\"expensive\":false}},\
            {{\"name\":\"Write History\",\"variablesReference\":{writes_ref},\"expensive\":false}}\
            ]}}"
        )
    }

    fn evaluate_expr(&mut self, tid: u32, frame_idx: usize, expr: &str) -> Result<DapVar, String> {
        if expr.is_empty() {
            return Err("empty evaluate expression".to_owned());
        }
        let snap = self.current_snap.clone().ok_or("no active VM state")?;
        let vm = Vm::restore_exec_snapshot(&self.module, snap)?;
        let module = &self.module;
        let arena = &mut self.var_arena;
        // 1. Safe pure function call syntax: `fn_name()` or `fn_name(arg1, arg2)`.
        if let Some(open) = expr.find('(') {
            if expr.ends_with(')') {
                let fn_name = expr[..open].trim();
                let args_raw = expr[open + 1..expr.len() - 1].trim();
                let func = module
                    .functions
                    .iter()
                    .find(|f| func_name_matches(&f.name, fn_name))
                    .ok_or_else(|| format!("function `{fn_name}` not found"))?;
                let mut call_args = Vec::new();
                if !args_raw.is_empty() {
                    for part in args_raw.split(',') {
                        call_args.push(parse_eval_arg(part.trim(), &vm, tid, frame_idx)?);
                    }
                }
                let result = vm.debug_eval_safe_call(
                    self.current_cursor,
                    func.id,
                    call_args,
                    self.config.eval_step_limit,
                )?;
                return Ok(insert_value(arena, Some(&vm), module, expr, &result, 0));
            }
        }
        // 2. Variable / dotted field / global lookup.
        let mut parts = expr.split('.');
        let root_name = parts.next().unwrap_or(expr).trim();
        let frames = vm.debug_frames_for_task(tid);
        let fv = frames
            .iter()
            .find(|f| f.frame_index == frame_idx)
            .or_else(|| frames.first());
        let mut cur_val = fv
            .and_then(|f| {
                f.locals
                    .iter()
                    .find(|(_, name, is_temp, _)| !is_temp && name == root_name)
                    .and_then(|(_, _, _, val)| val.clone())
            })
            .or_else(|| {
                module
                    .globals
                    .iter()
                    .position(|g| g.name == root_name)
                    .and_then(|idx| vm.globals.get(idx).cloned())
            })
            .ok_or_else(|| format!("variable `{root_name}` is not live or was optimized out"))?;
        for field in parts {
            cur_val = project_field(module, &vm, cur_val, field.trim())?;
        }
        Ok(insert_value(arena, Some(&vm), module, expr, &cur_val, 0))
    }

    fn task_wait_chain_json(&self) -> String {
        let Some(vm) = self.with_vm() else {
            return "{\"active_task\":0,\"tasks\":[],\"wait_edges\":[],\"cycles\":[]}".to_owned();
        };
        let rep = vm.debug_task_wait_chains();
        let mut out = format!("{{\"active_task\":{},\"tasks\":[", rep.active_task);
        for (i, t) in rep.tasks.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "{{\"task_id\":{},\"parent\":", t.task_id);
            match t.parent {
                Some(p) => {
                    let _ = write!(out, "{p}");
                }
                None => out.push_str("null"),
            }
            out.push_str(",\"status\":");
            push_json_str(&mut out, &t.status);
            out.push_str(",\"wait_kind\":");
            push_json_str(&mut out, &t.wait_kind);
            out.push_str(",\"wait_target\":");
            match t.wait_target {
                Some(w) => {
                    let _ = write!(out, "{w}");
                }
                None => out.push_str("null"),
            }
            out.push_str(",\"deadline_ns\":");
            match t.deadline_ns {
                Some(d) => {
                    let _ = write!(out, "{d}");
                }
                None => out.push_str("null"),
            }
            let _ = write!(out, ",\"cancelled\":{},\"frame_count\":{}}}", t.cancelled, t.frames.len());
        }
        out.push_str("],\"wait_edges\":[");
        for (i, e) in rep.wait_edges.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "{{\"from\":{},\"to\":", e.from_task);
            match e.to_task {
                Some(to) => {
                    let _ = write!(out, "{to}");
                }
                None => out.push_str("null"),
            }
            out.push_str(",\"kind\":");
            push_json_str(&mut out, &e.kind);
            out.push_str(",\"reason\":");
            push_json_str(&mut out, &e.reason);
            out.push('}');
        }
        out.push_str("],\"cycles\":[");
        for (i, cyc) in rep.cycles.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push('[');
            for (j, tid) in cyc.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                let _ = write!(out, "{tid}");
            }
            out.push(']');
        }
        out.push_str("]}");
        out
    }

    fn heap_view_json(&self) -> String {
        let Some(vm) = self.with_vm() else {
            return "{\"alloc_count\":0,\"tables\":[],\"heap_cells\":0}".to_owned();
        };
        let h = vm.debug_heap_resources();
        let mut out = format!(
            "{{\"alloc_count\":{},\"free_count\":{},\"drop_count\":{},\"reserved_bytes\":{},\"heap_cells\":{},\"temp_cells\":{},\"shared_cells\":{},\"chans\":{},\"locks\":{},\"tables\":[",
            h.alloc_count,
            h.free_count,
            h.drop_count,
            h.reserved_bytes,
            h.heap_cells.len(),
            h.temp_cells.len(),
            h.shared_cells.len(),
            h.chans.len(),
            h.locks.len()
        );
        for (i, t) in h.tables.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "{{\"table_id\":{},\"arena_id\":{},\"live_rows\":{},\"capacity\":{},\"alive_slots\":{},\"exhausted_slots\":{},\"free_slots\":{}}}",
                t.table_id, t.arena_id, t.live_rows, t.capacity, t.alive_slots, t.exhausted_slots, t.free_slots
            );
        }
        out.push_str("]}");
        out
    }

    fn device_view_json(&self) -> String {
        let Some(tracker) = &self.device_tracker else {
            return "{\"attached\":false}".to_owned();
        };
        let s = tracker.stats();
        format!(
            "{{\"attached\":true,\"epoch\":{},\"device_lost\":{},\"live_buffers\":{},\"pending_release_buffers\":{},\"active_bytes\":{},\"pending_release_bytes\":{},\"retiring_abandoned_bytes\":{},\"peak_bytes\":{},\"budget_bytes\":{},\"active_submissions\":{},\"retiring_submissions\":{},\"active_maps\":{},\"active_readbacks\":{},\"active_encoders\":{}}}",
            s.epoch.0,
            s.device_lost,
            s.live_buffers,
            s.pending_release_buffers,
            s.active_bytes,
            s.pending_release_bytes,
            s.retiring_abandoned_bytes,
            s.peak_bytes,
            s.budget_bytes,
            s.active_submissions,
            s.retiring_submissions,
            s.active_maps,
            s.active_readbacks,
            s.active_encoders
        )
    }

    fn opt_visibility_json(&self) -> String {
        if let Some(ext) = &self.config.external_visibility {
            return ext.to_json();
        }
        crate::opt_visibility::audit_module_visibility(
            &self.module,
            &self.sources,
            if self.config.is_optimized { "release" } else { "dev" },
            self.config.is_optimized,
        )
        .to_json()
    }

    fn inspect_gpu_kernel_json(
        &mut self,
        break_at_step: Option<u64>,
        single_step: bool,
        reset: bool,
        workgroup: Option<[u32; 3]>,
    ) -> Result<String, String> {
        let Some(target) = self.gpu_module.as_mut() else {
            return Err("no @gpu kernel attached to this debug session".to_owned());
        };
        if reset || workgroup.is_some_and(|wg| wg != target.workgroup) {
            target.call_cursor = 0;
            target.step_cursor = 0;
            if let Some(wg) = workgroup {
                target.workgroup = wg;
            }
            target.breakpoints.clear();
        }
        if let Some(step) = break_at_step {
            target.breakpoints.insert(step);
        }
        let mut kdbg = GpuKernelDebugger::new(
            &target.module,
            &target.entry,
            target.workgroup,
            target.workgroups,
            target.globals.clone(),
            500_000,
        )
        .map_err(|e| e.to_string())?;
        // Replay deterministically by exact `step_one()` call count so stepping past barriers advances.
        let mut replayed_stmt = 0u64;
        for _ in 0..target.call_cursor {
            match kdbg.step_one().map_err(|e| e.to_string())? {
                KernelStepOutcome::Stepped { stmt_index, .. } => replayed_stmt = stmt_index,
                KernelStepOutcome::Barrier { .. } => {}
                KernelStepOutcome::Completed { .. } => {
                    target.call_cursor = u64::MAX;
                    target.step_cursor = u64::MAX;
                    break;
                }
            }
        }
        kdbg.set_step_breakpoints(target.breakpoints.iter().copied().filter(|&b| b > replayed_stmt));
        let outcome = if target.step_cursor == u64::MAX {
            kdbg.step_one().map_err(|e| e.to_string())?
        } else if single_step {
            let out = kdbg.step_one().map_err(|e| e.to_string())?;
            target.call_cursor = target.call_cursor.saturating_add(1);
            match out {
                KernelStepOutcome::Stepped { stmt_index, .. } => target.step_cursor = stmt_index,
                KernelStepOutcome::Completed { .. } => {
                    target.call_cursor = u64::MAX;
                    target.step_cursor = u64::MAX;
                }
                KernelStepOutcome::Barrier { .. } => {}
            }
            out
        } else {
            loop {
                let out = kdbg.step_one().map_err(|e| e.to_string())?;
                target.call_cursor = target.call_cursor.saturating_add(1);
                match out {
                    KernelStepOutcome::Stepped {
                        stmt_index,
                        hit_breakpoint: true,
                        ..
                    } => {
                        target.step_cursor = stmt_index;
                        break out;
                    }
                    KernelStepOutcome::Completed { .. } => {
                        target.call_cursor = u64::MAX;
                        target.step_cursor = u64::MAX;
                        break out;
                    }
                    KernelStepOutcome::Stepped { stmt_index, .. } => {
                        target.step_cursor = stmt_index;
                    }
                    KernelStepOutcome::Barrier { .. } => {}
                }
            }
        };
        let mut out = String::from("{\"entry\":");
        push_json_str(&mut out, &target.entry);
        out.push_str(",\"outcome\":");
        let desc = match outcome {
            KernelStepOutcome::Stepped {
                inv_id,
                stmt_index,
                stmt_desc,
                ..
            } => format!("paused inv={inv_id} step={stmt_index} stmt={stmt_desc}"),
            KernelStepOutcome::Barrier { inv_id, barrier } => {
                format!("barrier inv={inv_id} kind={barrier:?}")
            }
            KernelStepOutcome::Completed { steps, barriers } => {
                format!("completed steps={steps} barriers={barriers}")
            }
        };
        push_json_str(&mut out, &desc);
        out.push_str(",\"invocations\":[");
        for (i, inv) in kdbg.invocations().iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "{{\"inv_id\":{},\"done\":{},\"locals\":[", inv.inv_id, inv.done);
            for (j, (lname, lval)) in inv.locals.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                out.push_str("{\"name\":");
                push_json_str(&mut out, lname);
                out.push_str(",\"value\":");
                push_json_str(&mut out, &format_oracle_value(&target.module, lval));
                out.push('}');
            }
            out.push_str("]}");
        }
        out.push_str("],\"globals\":{");
        for (i, (gname, gval)) in kdbg.globals().iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            push_json_str(&mut out, gname);
            out.push(':');
            push_json_str(&mut out, &format_oracle_value(&target.module, gval));
        }
        out.push_str("}}");
        Ok(out)
    }

    fn reset_stop_handles(&mut self) {
        self.frame_map.clear();
        self.var_arena.clear();
    }

    fn next_seq(&mut self) -> u64 {
        let s = self.seq;
        self.seq += 1;
        s
    }

    fn response_ok(&mut self, req_seq: u64, cmd: &str, body_json: &str) -> String {
        let seq = self.next_seq();
        let mut out = format!("{{\"seq\":{seq},\"type\":\"response\",\"request_seq\":{req_seq},\"success\":true,\"command\":");
        push_json_str(&mut out, cmd);
        let _ = write!(out, ",\"body\":{body_json}}}");
        out
    }

    fn response_err(&mut self, req_seq: u64, cmd: &str, msg: &str) -> String {
        let seq = self.next_seq();
        let mut out = format!("{{\"seq\":{seq},\"type\":\"response\",\"request_seq\":{req_seq},\"success\":false,\"command\":");
        push_json_str(&mut out, cmd);
        out.push_str(",\"message\":");
        push_json_str(&mut out, msg);
        out.push('}');
        out
    }

    fn event(&mut self, name: &str, body_json: &str) -> String {
        let seq = self.next_seq();
        let mut out = format!("{{\"seq\":{seq},\"type\":\"event\",\"event\":");
        push_json_str(&mut out, name);
        let _ = write!(out, ",\"body\":{body_json}}}");
        out
    }

    fn stopped_event(&mut self, reason: &str, thread_id: u32) -> String {
        let mut body = String::from("{\"reason\":");
        push_json_str(&mut body, reason);
        let _ = write!(
            body,
            ",\"threadId\":{thread_id},\"allThreadsStopped\":true,\"step\":{},\"generation\":{}}}",
            self.last_stop_step, self.generation
        );
        self.event("stopped", &body)
    }
}

#[derive(Clone, Copy)]
enum StopMode {
    Continue,
    StepIn,
    StepOver,
    StepOut,
}

fn push_history_ring(
    history: &mut Vec<(u64, VmDebugCursor, VmExecSnapshot)>,
    history_pos: &mut usize,
    max_snapshots: usize,
    step: u64,
    cursor: VmDebugCursor,
    snap: VmExecSnapshot,
) {
    if *history_pos + 1 < history.len() {
        history.truncate(*history_pos + 1);
    }
    history.push((step, cursor, snap));
    if history.len() > max_snapshots.max(2) {
        history.remove(0);
    }
    *history_pos = history.len() - 1;
}

fn matches_data_breakpoint(target_name: &str, data_id: &str) -> bool {
    target_name == data_id
        || target_name.strip_prefix(data_id).is_some_and(|rest| {
            rest.starts_with('.') || rest.starts_with('[') || rest.starts_with("::")
        })
}

#[allow(clippy::too_many_arguments)]
fn check_line_breakpoint(
    breakpoints: &mut [LineBreakpoint],
    module: &Module,
    sources: &SourceMap,
    vm: &Vm<'_>,
    task_id: u32,
    file: &str,
    line: u32,
    bump_hits: bool,
) -> bool {
    for bp in breakpoints {
        if !bp.verified || !paths_match(sources, &bp.file, file) || bp.bound_line != line {
            continue;
        }
        if let Some(ref cond) = bp.condition {
            if !eval_simple_condition(module, vm, task_id, cond) {
                continue;
            }
        }
        if bump_hits {
            bp.hits += 1;
        }
        if let Some(target) = bp.hit_condition {
            if bp.hits < target {
                continue;
            }
        }
        return true;
    }
    false
}

fn normalize_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let replaced = path.replace('\\', "/");
    let is_abs = replaced.starts_with('/');
    for seg in replaced.split('/') {
        match seg {
            "" | "." => {}
            ".." if !parts.is_empty() && parts.last() != Some(&"..") => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    if is_abs {
        format!("/{}", parts.join("/"))
    } else {
        parts.join("/")
    }
}

fn paths_match(sources: &SourceMap, a: &str, b: &str) -> bool {
    let na = normalize_path(a);
    let nb = normalize_path(b);
    if na == nb {
        return true;
    }
    // Only allow basename fallback when one side has no directory component AND
    // the basename matches a unique loaded source file (never colliding pkg_a/main vs pkg_b/main).
    let (bare, full) = if !na.contains('/') && nb.contains('/') {
        (&na, &nb)
    } else if !nb.contains('/') && na.contains('/') {
        (&nb, &na)
    } else {
        return false;
    };
    if Path::new(full).file_name().and_then(|n| n.to_str()) != Some(bare.as_str()) {
        return false;
    }
    let matches = sources
        .files()
        .filter(|sf| {
            let ns = normalize_path(sf.name());
            Path::new(&ns).file_name().and_then(|n| n.to_str()) == Some(bare.as_str())
        })
        .count();
    matches == 1
}

fn span_to_loc(sources: &SourceMap, span: Span) -> (String, u32, u32) {
    if span.is_synthetic() {
        return ("<synthetic>".to_owned(), 0, 0);
    }
    match sources.get(FileId(span.file)) {
        Some(sf) => {
            let lc = sf.line_col(span.start);
            (sf.name().to_owned(), lc.line as u32, lc.column as u32)
        }
        None => ("<unknown>".to_owned(), 0, 0),
    }
}

fn bind_line(module: &Module, sources: &SourceMap, file: &str, target_line: u32) -> Option<u32> {
    let mut best: Option<u32> = None;
    for func in &module.functions {
        for bb in &func.blocks {
            for stmt in &bb.stmts {
                let sp = stmt.span();
                if sp.is_synthetic() {
                    continue;
                }
                let (sf, line, _) = span_to_loc(sources, sp);
                if paths_match(sources, &sf, file) && line >= target_line {
                    best = Some(best.map_or(line, |b| b.min(line)));
                }
            }
            let sp = bb.terminator.span();
            if !sp.is_synthetic() {
                let (sf, line, _) = span_to_loc(sources, sp);
                if paths_match(sources, &sf, file) && line >= target_line {
                    best = Some(best.map_or(line, |b| b.min(line)));
                }
            }
        }
    }
    best
}

fn func_name_matches(actual: &str, requested: &str) -> bool {
    if actual == requested
        || actual.ends_with(&format!("__{requested}"))
        || actual.starts_with(&format!("{requested}__"))
        || actual.contains(&format!("__{requested}__"))
    {
        return true;
    }
    let mono_tag = format!("__{requested}_mono_");
    if let Some(pos) = actual.find(&mono_tag) {
        let rest = &actual[pos + mono_tag.len()..];
        if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    false
}

#[derive(Clone, Copy)]
enum CondOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

fn parse_condition(cond: &str) -> Result<(&str, CondOp, &str), String> {
    let cond = cond.trim();
    for (sym, op) in [
        ("==", CondOp::Eq),
        ("!=", CondOp::Ne),
        ("<=", CondOp::Le),
        (">=", CondOp::Ge),
        ("<", CondOp::Lt),
        (">", CondOp::Gt),
    ] {
        if let Some((lhs, rhs)) = cond.split_once(sym) {
            let l = lhs.trim();
            let r = rhs.trim();
            if l.is_empty() || r.is_empty() || !l.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.') {
                return Err(format!("unsupported breakpoint condition `{cond}`"));
            }
            let quoted = r.starts_with('"') && r.ends_with('"');
            if !quoted
                && (r.contains(' ')
                    || ["==", "!=", "<=", ">=", "<", ">", "&&", "||"]
                        .iter()
                        .any(|extra| r.contains(extra)))
            {
                return Err(format!("unsupported breakpoint condition `{cond}`"));
            }
            return Ok((l, op, r));
        }
    }
    Err(format!("unsupported breakpoint condition `{cond}` (supported: ==, !=, <, <=, >, >=)"))
}

fn validate_condition(cond: &str) -> Result<(), String> {
    let _ = parse_condition(cond)?;
    Ok(())
}

fn eval_simple_condition(module: &Module, vm: &Vm<'_>, tid: u32, cond: &str) -> bool {
    let Ok((lhs, op, rhs)) = parse_condition(cond) else {
        return false;
    };
    let frames = vm.debug_frames_for_task(tid);
    let Some(fv) = frames.first() else {
        return false;
    };
    let lhs_val = fv
        .locals
        .iter()
        .find(|(_, n, t, _)| !t && n == lhs)
        .and_then(|(_, _, _, v)| v.as_ref());
    let Some(lv) = lhs_val else {
        return false;
    };
    if let Some(cmp) = compare_value_literal(lv, rhs) {
        return match op {
            CondOp::Eq => cmp == std::cmp::Ordering::Equal,
            CondOp::Ne => cmp != std::cmp::Ordering::Equal,
            CondOp::Lt => cmp == std::cmp::Ordering::Less,
            CondOp::Le => cmp != std::cmp::Ordering::Greater,
            CondOp::Gt => cmp == std::cmp::Ordering::Greater,
            CondOp::Ge => cmp != std::cmp::Ordering::Less,
        };
    }
    let rendered = format_value(module, lv);
    let eq = rendered == rhs;
    match op {
        CondOp::Eq => eq,
        CondOp::Ne => !eq,
        _ => false,
    }
}

fn compare_value_literal(lv: &Value, rhs: &str) -> Option<std::cmp::Ordering> {
    let clean = rhs
        .strip_suffix("i64")
        .or_else(|| rhs.strip_suffix("i32"))
        .or_else(|| rhs.strip_suffix("u64"))
        .or_else(|| rhs.strip_suffix("u32"))
        .or_else(|| rhs.strip_suffix("f64"))
        .or_else(|| rhs.strip_suffix("f32"))
        .unwrap_or(rhs);
    match lv {
        Value::Bool(b) => rhs.parse::<bool>().ok().map(|r| b.cmp(&r)),
        Value::I32(v) => clean.parse::<i64>().ok().map(|r| (*v as i64).cmp(&r)),
        Value::I64(v) => clean.parse::<i64>().ok().map(|r| v.cmp(&r)),
        Value::U32(v) => clean.parse::<u64>().ok().map(|r| (*v as u64).cmp(&r)),
        Value::U64(v) => clean.parse::<u64>().ok().map(|r| v.cmp(&r)),
        Value::F32(v) => clean.parse::<f64>().ok().and_then(|r| (*v as f64).partial_cmp(&r)),
        Value::F64(v) => clean.parse::<f64>().ok().and_then(|r| v.partial_cmp(&r)),
        _ => None,
    }
}

fn parse_eval_arg(raw: &str, vm: &Vm<'_>, tid: u32, frame_idx: usize) -> Result<Value, String> {
    if raw == "true" {
        return Ok(Value::Bool(true));
    }
    if raw == "false" {
        return Ok(Value::Bool(false));
    }
    if let Some(s) = raw.strip_suffix("i64") {
        return s.parse::<i64>().map(Value::I64).map_err(|_| format!("invalid i64 `{raw}`"));
    }
    if let Some(s) = raw.strip_suffix("u64") {
        return s.parse::<u64>().map(Value::U64).map_err(|_| format!("invalid u64 `{raw}`"));
    }
    if let Some(s) = raw.strip_suffix("u32") {
        return s.parse::<u32>().map(Value::U32).map_err(|_| format!("invalid u32 `{raw}`"));
    }
    if let Ok(v) = raw.parse::<i32>() {
        return Ok(Value::I32(v));
    }
    if let Ok(v) = raw.parse::<f64>() {
        return Ok(Value::F64(v));
    }
    let frames = vm.debug_frames_for_task(tid);
    let fv = frames
        .iter()
        .find(|f| f.frame_index == frame_idx)
        .or_else(|| frames.first());
    if let Some(v) = fv.and_then(|f| {
        f.locals
            .iter()
            .find(|(_, n, t, _)| !t && n == raw)
            .and_then(|(_, _, _, v)| v.clone())
    }) {
        return Ok(v);
    }
    Err(format!("unsupported eval argument `{raw}`"))
}

fn project_field(module: &Module, vm: &Vm<'_>, val: Value, field: &str) -> Result<Value, String> {
    match val {
        Value::Struct { id, fields } => {
            let sdef = module
                .structs
                .get(id.index())
                .ok_or_else(|| format!("unknown struct {id:?}"))?;
            let idx = sdef
                .fields
                .iter()
                .position(|f| f.name == field)
                .ok_or_else(|| format!("struct `{}` has no field `{field}`", sdef.name))?;
            fields
                .get(idx)
                .cloned()
                .ok_or_else(|| format!("missing field `{field}`"))
        }
        Value::Array(elems) | Value::Tuple(elems) => {
            let idx = field
                .parse::<usize>()
                .map_err(|_| format!("expected numeric index, got `{field}`"))?;
            elems
                .get(idx)
                .cloned()
                .ok_or_else(|| format!("index {idx} out of range (len {})", elems.len()))
        }
        Value::Ref(target) => {
            let deref = vm
                .debug_resolve_ref(&target)
                .ok_or_else(|| "cannot dereference live ref".to_owned())?;
            project_field(module, vm, deref, field)
        }
        other => Err(format!(
            "cannot project field `{field}` on {}",
            format_value(module, &other)
        )),
    }
}

fn push_dap_var(out: &mut String, v: &DapVar) {
    out.push_str("{\"name\":");
    push_json_str(out, &v.name);
    out.push_str(",\"value\":");
    push_json_str(out, &v.value);
    out.push_str(",\"type\":");
    push_json_str(out, &v.type_name);
    let _ = write!(out, ",\"variablesReference\":{}", v.variables_reference);
    if let Some(n) = v.indexed_variables {
        let _ = write!(out, ",\"indexedVariables\":{n}");
    }
    if let Some(n) = v.named_variables {
        let _ = write!(out, ",\"namedVariables\":{n}");
    }
    out.push('}');
}

/// Serve a live Content-Length framed DAP session over any `BufRead` / `Write` pair.
pub fn serve_live_stdio(
    session: &mut LiveDapSession,
    mut input: impl BufRead,
    mut output: impl Write,
) -> io::Result<()> {
    while let Some(raw) = read_framed(&mut input)? {
        let responses = session
            .handle_raw(&raw)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        for resp in responses {
            write_framed(&mut output, &resp)?;
        }
        if session.is_terminated() {
            break;
        }
    }
    Ok(())
}

// Keep unused FuncId import clean if MIR APIs change.
const _: Option<FuncId> = None;
