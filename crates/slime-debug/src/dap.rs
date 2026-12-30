//! Content-Length framed Debug Adapter Protocol (`slime dap`) with `stepBack`,
//! `reverseContinue`, and backward data write watchpoints.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{self, BufRead, Write};

use crate::checkpoint::{hex_bytes, ReplayCursor, SessionTrace, TraceOp};
use crate::json::{parse_json, push_json_str, read_framed, write_framed, JsonValue};
use crate::provenance::{find_last_write, WatchRange};
use crate::values::{leaf, DapVar, VarArena};

/// Stateful DAP server session over a recorded [`SessionTrace`].
pub struct DapSession<'a> {
    session: &'a SessionTrace,
    cursor: ReplayCursor<'a>,
    line_breakpoints: BTreeSet<(String, u32)>,
    data_breakpoints: Vec<WatchRange>,
    frame_map: BTreeMap<u64, (u32, usize)>,
    next_frame_id: u64,
    var_arena: VarArena,
    seq: u64,
    terminated: bool,
}

impl<'a> DapSession<'a> {
    /// Create a new DAP session positioned at step 0.
    pub fn new(session: &'a SessionTrace) -> Self {
        Self {
            session,
            cursor: ReplayCursor::new(session),
            line_breakpoints: BTreeSet::new(),
            data_breakpoints: Vec::new(),
            frame_map: BTreeMap::new(),
            next_frame_id: 1,
            var_arena: VarArena::new(),
            seq: 1,
            terminated: false,
        }
    }

    /// True if `disconnect` has been handled.
    pub fn is_terminated(&self) -> bool {
        self.terminated
    }

    /// Borrow the underlying replay cursor.
    pub fn cursor(&self) -> &ReplayCursor<'a> {
        &self.cursor
    }

    fn next_seq(&mut self) -> u64 {
        let s = self.seq;
        self.seq += 1;
        s
    }

    /// Handle one JSON-RPC DAP request and return 1+ outbound DAP JSON payloads (response + events).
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
                out.push(self.response_ok(
                    req_seq,
                    cmd,
                    "{\"supportsConfigurationDoneRequest\":true,\"supportsStepBack\":true,\"supportsDataBreakpoints\":true,\"supportsExceptionInfoRequest\":true,\"supportsEvaluateForHovers\":true}",
                ));
                out.push(self.event("initialized", "{}"));
            }
            "launch" | "attach" | "configurationDone" => {
                out.push(self.response_ok(req_seq, cmd, "{}"));
            }
            "threads" => {
                let mut body = String::from("{\"threads\":[");
                for (i, tid) in self.session.task_ids().into_iter().enumerate() {
                    if i > 0 {
                        body.push(',');
                    }
                    let state = self
                        .cursor
                        .tasks()
                        .get(&tid)
                        .map_or("idle", |tf| if tf.call_stack.is_empty() { "idle" } else { "active" });
                    let _ = write!(body, "{{\"id\":{tid},\"name\":\"task-{tid} ({state})\"}}");
                }
                body.push_str("]}");
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "setBreakpoints" => {
                let file = args
                    .and_then(|a| a.get("source"))
                    .and_then(|s| s.get("path"))
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_string();
                self.line_breakpoints.retain(|(f, _)| f != &file);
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
                        self.line_breakpoints.insert((file.clone(), line));
                        let _ = write!(body, "{{\"verified\":true,\"line\":{line}}}");
                    }
                }
                body.push_str("]}");
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "dataBreakpointInfo" => {
                let name = args
                    .and_then(|a| a.get("name"))
                    .and_then(JsonValue::as_str)
                    .unwrap_or("mem");
                let mut body = String::from("{\"dataId\":");
                push_json_str(&mut body, name);
                body.push_str(",\"description\":");
                push_json_str(&mut body, name);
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
                        let watch = parse_watch_id(data_id);
                        self.data_breakpoints.push(watch);
                        body.push_str("{\"verified\":true}");
                    }
                }
                body.push_str("]}");
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "continue" => {
                self.reset_stop_handles();
                let (reason, tid) = self.run_forward_until_stop();
                out.push(self.response_ok(req_seq, cmd, "{\"allThreadsContinued\":true}"));
                out.push(self.stopped_event(reason, tid));
            }
            "next" => {
                self.reset_stop_handles();
                let (reason, tid) = self.step_over();
                out.push(self.response_ok(req_seq, cmd, "{}"));
                out.push(self.stopped_event(reason, tid));
            }
            "stepIn" => {
                self.reset_stop_handles();
                let (reason, tid) = match self.cursor.step_forward() {
                    Some(op) => ("step", op.task_id()),
                    None => ("exit", self.cursor.current_op().map_or(1, TraceOp::task_id)),
                };
                out.push(self.response_ok(req_seq, cmd, "{}"));
                out.push(self.stopped_event(reason, tid));
            }
            "stepOut" => {
                self.reset_stop_handles();
                let (reason, tid) = self.step_out();
                out.push(self.response_ok(req_seq, cmd, "{}"));
                out.push(self.stopped_event(reason, tid));
            }
            "stepBack" => {
                self.reset_stop_handles();
                let tid = self.cursor.step_back().map_or(1, TraceOp::task_id);
                out.push(self.response_ok(req_seq, cmd, "{}"));
                out.push(self.stopped_event("step", tid));
            }
            "reverseContinue" => {
                self.reset_stop_handles();
                let (reason, tid) = self.run_reverse_until_stop();
                out.push(self.response_ok(req_seq, cmd, "{}"));
                out.push(self.stopped_event(reason, tid));
            }
            "stackTrace" => {
                let tid = args
                    .and_then(|a| a.get("threadId"))
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(1) as u32;
                let start = args
                    .and_then(|a| a.get("startFrame"))
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(0) as usize;
                let levels = args
                    .and_then(|a| a.get("levels"))
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(0) as usize;
                let frames = self
                    .cursor
                    .tasks()
                    .get(&tid)
                    .map(|tf| tf.call_stack.as_slice())
                    .unwrap_or(&[]);
                let total = frames.len();
                let end = if levels == 0 {
                    total
                } else {
                    start.saturating_add(levels).min(total)
                };
                let mut body = String::from("{\"stackFrames\":[");
                for (emitted, (i, loc)) in frames.iter().enumerate().skip(start).take(end.saturating_sub(start)).enumerate() {
                    if emitted > 0 {
                        body.push(',');
                    }
                    let fid = self.next_frame_id;
                    self.next_frame_id += 1;
                    self.frame_map.insert(fid, (tid, i));
                    let _ = write!(body, "{{\"id\":{fid},\"name\":");
                    push_json_str(&mut body, &loc.func);
                    body.push_str(",\"source\":{\"path\":");
                    push_json_str(&mut body, &loc.file);
                    let _ = write!(body, "}},\"line\":{},\"column\":{}}}", loc.line, loc.col);
                }
                let _ = write!(body, "],\"totalFrames\":{total}}}");
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "scopes" => {
                let fid = args
                    .and_then(|a| a.get("frameId"))
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(0);
                let tid = self.frame_map.get(&fid).map_or(1, |(t, _)| *t);
                let mut locals = Vec::new();
                if let Some(tf) = self.cursor.tasks().get(&tid) {
                    for (k, v) in &tf.locals {
                        locals.push(leaf(k.clone(), v.clone(), "bytes"));
                    }
                }
                let locals_ref = self.var_arena.alloc(locals);
                let mut body = format!(
                    "{{\"scopes\":[{{\"name\":\"Locals\",\"variablesReference\":{locals_ref},\"expensive\":false}}"
                );
                if !self.data_breakpoints.is_empty() {
                    let watches: Vec<DapVar> = self
                        .data_breakpoints
                        .iter()
                        .filter(|w| w.len > 0)
                        .map(|w| {
                            let name = w.field_path.as_deref().unwrap_or("watch");
                            let val = format!(
                                "0x{}",
                                hex_bytes(&self.cursor.mem().read_bytes(w.addr, w.len))
                            );
                            leaf(name, val, "bytes")
                        })
                        .collect();
                    let watch_ref = self.var_arena.alloc(watches);
                    let _ = write!(
                        body,
                        ",{{\"name\":\"Watchpoints\",\"variablesReference\":{watch_ref},\"expensive\":false}}"
                    );
                }
                body.push_str("]}");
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
            "exceptionInfo" => {
                if let Some(trap) = self.cursor.last_trap() {
                    let mut body = String::from("{\"exceptionId\":");
                    push_json_str(&mut body, trap.kind.as_str());
                    body.push_str(",\"description\":");
                    push_json_str(&mut body, &trap.message);
                    body.push_str(",\"breakMode\":\"always\"}");
                    out.push(self.response_ok(req_seq, cmd, &body));
                } else {
                    out.push(self.response_ok(
                        req_seq,
                        cmd,
                        "{\"exceptionId\":\"none\",\"description\":\"no active trap\",\"breakMode\":\"never\"}",
                    ));
                }
            }
            "evaluate" => {
                let expr = args
                    .and_then(|a| a.get("expression"))
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .trim();
                let fid = args.and_then(|a| a.get("frameId")).and_then(JsonValue::as_u64);
                let target_tid = match fid {
                    Some(id) => match self.frame_map.get(&id) {
                        Some(&(t, _)) => Some(t),
                        None => None,
                    },
                    None => self.cursor.current_op().map(TraceOp::task_id),
                };
                let found = target_tid.and_then(|tid| {
                    self.cursor.tasks().get(&tid).and_then(|tf| {
                        tf.locals.iter().find(|(k, _)| k == expr).map(|(_, v)| v.clone())
                    })
                });
                if let Some(val) = found {
                    let mut body = String::from("{\"result\":");
                    push_json_str(&mut body, &val);
                    body.push_str(",\"variablesReference\":0}");
                    out.push(self.response_ok(req_seq, cmd, &body));
                } else {
                    out.push(self.response_err(
                        req_seq,
                        cmd,
                        &format!("`{expr}` not found in frame locals (use --live for live evaluation)"),
                    ));
                }
            }
            "disconnect" => {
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

    fn reset_stop_handles(&mut self) {
        self.frame_map.clear();
        self.var_arena.clear();
    }

    fn current_depth(&self, tid: u32) -> usize {
        self.cursor
            .tasks()
            .get(&tid)
            .map_or(0, |tf| tf.call_stack.len())
    }

    fn step_over(&mut self) -> (&'static str, u32) {
        let Some(cur_tid) = self.cursor.current_op().map(TraceOp::task_id) else {
            return match self.cursor.step_forward() {
                Some(op) => ("step", op.task_id()),
                None => ("exit", 1),
            };
        };
        let start_depth = self.current_depth(cur_tid);
        while let Some(op) = self.cursor.step_forward() {
            let tid = op.task_id();
            if matches!(op, TraceOp::Trap(_)) {
                return ("exception", tid);
            }
            if tid == cur_tid && self.current_depth(tid) <= start_depth {
                return ("step", tid);
            }
        }
        ("exit", cur_tid)
    }

    fn step_out(&mut self) -> (&'static str, u32) {
        let Some(cur_tid) = self.cursor.current_op().map(TraceOp::task_id) else {
            return match self.cursor.step_forward() {
                Some(op) => ("step", op.task_id()),
                None => ("exit", 1),
            };
        };
        let start_depth = self.current_depth(cur_tid);
        if start_depth <= 1 {
            return match self.cursor.step_forward() {
                Some(op) => ("step", op.task_id()),
                None => ("exit", cur_tid),
            };
        }
        while let Some(op) = self.cursor.step_forward() {
            let tid = op.task_id();
            if matches!(op, TraceOp::Trap(_)) {
                return ("exception", tid);
            }
            if tid == cur_tid && self.current_depth(tid) < start_depth {
                return ("step", tid);
            }
        }
        ("exit", cur_tid)
    }

    fn run_forward_until_stop(&mut self) -> (&'static str, u32) {
        let mut last_tid = self.cursor.current_op().map_or(1, TraceOp::task_id);
        while let Some(op) = self.cursor.step_forward() {
            last_tid = op.task_id();
            if let TraceOp::Trap(t) = op {
                return ("exception", t.task_id);
            }
            if let Some(loc) = op.loc() {
                if self.line_breakpoints.contains(&(loc.file.clone(), loc.line)) {
                    return ("breakpoint", op.task_id());
                }
            }
            if let TraceOp::Write(w) = op {
                if self
                    .data_breakpoints
                    .iter()
                    .any(|db| db.matches(w.addr, w.new_bytes.len(), w.field_path.as_deref()))
                {
                    return ("data breakpoint", w.task_id);
                }
            }
        }
        ("exit", last_tid)
    }

    fn run_reverse_until_stop(&mut self) -> (&'static str, u32) {
        let cur_step = self.cursor.step();
        if cur_step == 0 {
            return ("entry", 1);
        }
        let search_until = cur_step.saturating_sub(1);
        let mut best_watch: Option<(u64, u32)> = None;
        for w in &self.data_breakpoints {
            if let Some(hit) = find_last_write(self.session, w, search_until) {
                if best_watch.map_or(true, |(s, _)| hit.step > s) {
                    best_watch = Some((hit.step, hit.task_id));
                }
            }
        }
        let mut best_bp: Option<(u64, u32)> = None;
        for op in self.session.ops.iter().rev() {
            if op.step() > search_until {
                continue;
            }
            if let Some(loc) = op.loc() {
                if self.line_breakpoints.contains(&(loc.file.clone(), loc.line)) {
                    best_bp = Some((op.step(), op.task_id()));
                    break;
                }
            }
        }
        match (best_watch, best_bp) {
            (Some((ws, wt)), Some((bs, bt))) => {
                if ws >= bs {
                    self.cursor.seek_to_step(ws);
                    ("data breakpoint", wt)
                } else {
                    self.cursor.seek_to_step(bs);
                    ("breakpoint", bt)
                }
            }
            (Some((ws, wt)), None) => {
                self.cursor.seek_to_step(ws);
                ("data breakpoint", wt)
            }
            (None, Some((bs, bt))) => {
                self.cursor.seek_to_step(bs);
                ("breakpoint", bt)
            }
            (None, None) => {
                self.cursor.seek_to_step(0);
                ("entry", 1)
            }
        }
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
            ",\"threadId\":{thread_id},\"allThreadsStopped\":true,\"step\":{}}}",
            self.cursor.step()
        );
        self.event("stopped", &body)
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

fn parse_watch_id(data_id: &str) -> WatchRange {
    if let Some((addr_s, len_s)) = data_id.split_once(':') {
        if let (Ok(addr), Ok(len)) = (addr_s.parse::<usize>(), len_s.parse::<usize>()) {
            return WatchRange::bytes(addr, len);
        }
    }
    WatchRange::field(data_id, 0, 0)
}

/// Serve a Content-Length framed DAP session over any `BufRead` / `Write` pair.
pub fn serve_stdio(
    session: &SessionTrace,
    mut input: impl BufRead,
    mut output: impl Write,
) -> io::Result<()> {
    let mut dap = DapSession::new(session);
    while let Some(raw) = read_framed(&mut input)? {
        let responses = dap
            .handle_raw(&raw)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        for resp in responses {
            write_framed(&mut output, &resp)?;
        }
        if dap.is_terminated() {
            break;
        }
    }
    Ok(())
}
