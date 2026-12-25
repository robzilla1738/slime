//! Content-Length framed Debug Adapter Protocol (`slime dap`) with `stepBack`,
//! `reverseContinue`, and backward data write watchpoints.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{self, BufRead, Write};

use crate::checkpoint::{hex_bytes, ReplayCursor, SessionTrace, TraceOp};
use crate::json::{parse_json, push_json_str, read_framed, write_framed, JsonValue};
use crate::provenance::{find_last_write, WatchRange};

/// Stateful DAP server session over a recorded [`SessionTrace`].
pub struct DapSession<'a> {
    session: &'a SessionTrace,
    cursor: ReplayCursor<'a>,
    line_breakpoints: BTreeSet<(String, u32)>,
    data_breakpoints: Vec<WatchRange>,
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
                    "{\"supportsConfigurationDoneRequest\":true,\"supportsStepBack\":true,\"supportsDataBreakpoints\":true}",
                ));
                out.push(self.event("initialized", "{}"));
            }
            "launch" | "configurationDone" => {
                out.push(self.response_ok(req_seq, cmd, "{}"));
            }
            "threads" => {
                let mut body = String::from("{\"threads\":[");
                for (i, tid) in self.session.task_ids().into_iter().enumerate() {
                    if i > 0 {
                        body.push(',');
                    }
                    let _ = write!(body, "{{\"id\":{tid},\"name\":\"task-{tid}\"}}");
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
                let (reason, tid) = self.run_forward_until_stop();
                out.push(self.response_ok(req_seq, cmd, "{\"allThreadsContinued\":true}"));
                out.push(self.stopped_event(reason, tid));
            }
            "next" | "stepIn" | "stepOut" => {
                let tid = self
                    .cursor
                    .step_forward()
                    .map_or(1, TraceOp::task_id);
                out.push(self.response_ok(req_seq, cmd, "{}"));
                out.push(self.stopped_event("step", tid));
            }
            "stepBack" => {
                let tid = self
                    .cursor
                    .step_back()
                    .map_or(1, TraceOp::task_id);
                out.push(self.response_ok(req_seq, cmd, "{}"));
                out.push(self.stopped_event("step", tid));
            }
            "reverseContinue" => {
                let (reason, tid) = self.run_reverse_until_stop();
                out.push(self.response_ok(req_seq, cmd, "{}"));
                out.push(self.stopped_event(reason, tid));
            }
            "stackTrace" => {
                let tid = args
                    .and_then(|a| a.get("threadId"))
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(1) as u32;
                let mut body = String::from("{\"stackFrames\":[");
                let frames = self
                    .cursor
                    .tasks()
                    .get(&tid)
                    .map(|tf| tf.call_stack.as_slice())
                    .unwrap_or(&[]);
                let total = frames.len();
                for (i, loc) in frames.iter().enumerate() {
                    if i > 0 {
                        body.push(',');
                    }
                    let _ = write!(body, "{{\"id\":{},\"name\":", ((tid as u64) + 1) * 1000 + i as u64);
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
                    .unwrap_or(1000);
                let tid = (fid / 1000).saturating_sub(1);
                let body = format!(
                    "{{\"scopes\":[{{\"name\":\"Locals\",\"variablesReference\":{tid},\"expensive\":false}}]}}"
                );
                out.push(self.response_ok(req_seq, cmd, &body));
            }
            "variables" => {
                let vref = args
                    .and_then(|a| a.get("variablesReference"))
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(1) as u32;
                let mut body = String::from("{\"variables\":[");
                let mut first = true;
                if let Some(tf) = self.cursor.tasks().get(&vref) {
                    for (k, v) in &tf.locals {
                        if !first {
                            body.push(',');
                        }
                        first = false;
                        body.push_str("{\"name\":");
                        push_json_str(&mut body, k);
                        body.push_str(",\"value\":");
                        push_json_str(&mut body, v);
                        body.push_str(",\"variablesReference\":0}");
                    }
                }
                for w in &self.data_breakpoints {
                    if w.len > 0 {
                        if !first {
                            body.push(',');
                        }
                        first = false;
                        let name = w.field_path.as_deref().unwrap_or("watch");
                        let val = format!("0x{}", hex_bytes(&self.cursor.mem().read_bytes(w.addr, w.len)));
                        body.push_str("{\"name\":");
                        push_json_str(&mut body, name);
                        body.push_str(",\"value\":");
                        push_json_str(&mut body, &val);
                        body.push_str(",\"variablesReference\":0}");
                    }
                }
                body.push_str("]}");
                out.push(self.response_ok(req_seq, cmd, &body));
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

    fn run_forward_until_stop(&mut self) -> (&'static str, u32) {
        while let Some(op) = self.cursor.step_forward() {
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
        ("entry", 1)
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
