//! In-browser `.slimerun` write-trace recording, backward `last-write` provenance,
//! and differential `slime prove` edit verification (`T26` Phase A).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use slime_diagnostics::{FileId, Span};
use slime_lower::BuildProfile;
use slime_mir::{Module as MirModule, TrapCode, Type as MirType};
use slime_vm::{CapabilityProvider, Value, VecWriteTracer, Vm, VmConfig, VmError};

use crate::engine::{
    compile_verified_mir, diags_payload, error_response, format_value, parse_request, parse_vm_arg,
};
use crate::json::{parse_json, write_json_str, write_opt_str, JsonValue};

const MAX_TRACE_EVENTS: usize = 256;

struct RecordingCaps {
    calls: Vec<(String, String)>,
}

impl RecordingCaps {
    fn new() -> Self {
        Self { calls: Vec::new() }
    }
}

impl CapabilityProvider for RecordingCaps {
    fn call(&mut self, cap: &str, method: &str, _args: &[Value]) -> Result<Value, TrapCode> {
        self.calls.push((cap.to_owned(), method.to_owned()));
        Err(TrapCode::MissingCapability)
    }
}

struct StrictReplayCaps {
    expected: Vec<(String, String)>,
    cursor: usize,
    diverged: Option<String>,
}

impl StrictReplayCaps {
    fn new(expected: Vec<(String, String)>) -> Self {
        Self {
            expected,
            cursor: 0,
            diverged: None,
        }
    }
}

impl CapabilityProvider for StrictReplayCaps {
    fn call(&mut self, cap: &str, method: &str, _args: &[Value]) -> Result<Value, TrapCode> {
        if let Some((ec, em)) = self.expected.get(self.cursor) {
            if ec == cap && em == method {
                self.cursor += 1;
                return Err(TrapCode::MissingCapability);
            }
        }
        self.diverged = Some(format!(
            "unrecorded capability call `{cap}.{method}` at index {}",
            self.cursor
        ));
        Err(TrapCode::MissingCapability)
    }
}

struct TracedEvent {
    step: usize,
    tick: u64,
    func: String,
    line: Option<usize>,
    col: Option<usize>,
    target: String,
    old_value: Option<String>,
    new_value: String,
    state: BTreeMap<String, String>,
}

fn is_compiler_temp(name: &str) -> bool {
    name.starts_with("_t") && name.len() > 2 && name[2..].bytes().all(|b| b.is_ascii_digit())
}

fn format_target(mir: &MirModule, func_idx: usize, local_name: &str, field_path: &str) -> String {
    if field_path.is_empty() {
        return local_name.to_owned();
    }
    let mut cur_ty = mir
        .functions
        .get(func_idx)
        .and_then(|f| f.locals.iter().find(|l| l.name == local_name))
        .map(|l| &l.ty);
    // Unwrap Ref/MutRef if local holds a view.
    while let Some(MirType::Ref { inner, .. }) = cur_ty {
        cur_ty = Some(inner);
    }
    let mut out = local_name.to_owned();
    for seg in field_path.trim_start_matches('.').split('.') {
        if let (Some(MirType::Struct(sid)), Ok(fidx)) = (cur_ty, seg.parse::<usize>()) {
            if let Some(field) = mir.structs.get(sid.index()).and_then(|s| s.fields.get(fidx)) {
                out.push('.');
                out.push_str(&field.name);
                cur_ty = Some(&field.ty);
                continue;
            }
        }
        out.push('.');
        out.push_str(seg);
        cur_ty = None;
    }
    out
}

fn collect_trace_events(
    mir: &MirModule,
    sources: &slime_diagnostics::SourceMap,
    tracer: &VecWriteTracer,
) -> (Vec<TracedEvent>, bool) {
    let mut state = BTreeMap::<String, String>::new();
    let mut events = Vec::new();
    let mut truncated = false;
    for ev in &tracer.events {
        if is_compiler_temp(&ev.local_name) {
            continue;
        }
        if events.len() >= MAX_TRACE_EVENTS {
            truncated = true;
            break;
        }
        let func = mir
            .functions
            .get(ev.func.index())
            .map_or("?", |f| f.name.as_str())
            .to_owned();
        let (line, col) = sources
            .locate(Span::new(FileId(ev.span.file), ev.span.start, ev.span.end))
            .map_or((None, None), |(_, s, _)| (Some(s.line), Some(s.column)));
        let target = format_target(mir, ev.func.index(), &ev.local_name, &ev.field_path);
        let old_value = ev.old_value.as_ref().map(|v| format_value(mir, v));
        let new_value = format_value(mir, &ev.new_value);
        state.insert(target.clone(), new_value.clone());
        events.push(TracedEvent {
            step: events.len() + 1,
            tick: ev.tick,
            func,
            line,
            col,
            target,
            old_value,
            new_value,
            state: state.clone(),
        });
    }
    (events, truncated)
}

fn find_last_write<'a>(events: &'a [TracedEvent], target_filter: Option<&str>) -> Option<&'a TracedEvent> {
    match target_filter.filter(|s| !s.is_empty()) {
        Some(needle) => events
            .iter()
            .rev()
            .find(|e| e.target == needle || e.target.ends_with(needle)),
        None => events.last(),
    }
}

fn write_event_json(out: &mut String, ev: &TracedEvent) {
    let _ = write!(out, "{{\"step\":{},\"tick\":{},\"func\":", ev.step, ev.tick);
    write_json_str(out, &ev.func);
    out.push_str(",\"line\":");
    match ev.line {
        Some(l) => {
            let _ = write!(out, "{l}");
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"col\":");
    match ev.col {
        Some(c) => {
            let _ = write!(out, "{c}");
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"target\":");
    write_json_str(out, &ev.target);
    out.push_str(",\"old_value\":");
    write_opt_str(out, ev.old_value.as_deref());
    out.push_str(",\"new_value\":");
    write_json_str(out, &ev.new_value);
    out.push_str(",\"state\":{");
    for (i, (k, v)) in ev.state.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_json_str(out, k);
        out.push(':');
        write_json_str(out, v);
    }
    out.push_str("}}");
}

fn parse_expected_caps(req_json: &str) -> Vec<(String, String)> {
    let Ok(val) = parse_json(req_json) else {
        return Vec::new();
    };
    let Some(arr) = val
        .as_object()
        .and_then(|o| o.get("recorded_caps"))
        .and_then(JsonValue::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(obj) = item.as_object() {
            if let (Some(c), Some(m)) = (
                obj.get("cap").and_then(JsonValue::as_str),
                obj.get("method").and_then(JsonValue::as_str),
            ) {
                out.push((c.to_owned(), m.to_owned()));
            }
        }
    }
    out
}

fn parse_opt_field(req_json: &str, key: &str) -> Option<String> {
    let val = parse_json(req_json).ok()?;
    val.as_object()?
        .get(key)
        .and_then(JsonValue::as_str)
        .map(str::to_owned)
}

fn locate_trap(
    err: &VmError,
    sources: &slime_diagnostics::SourceMap,
) -> (String, String, Option<usize>, Option<usize>) {
    match err {
        VmError::Trap { code, message, span } => {
            let (l, c) = sources
                .locate(Span::new(FileId(span.file), span.start, span.end))
                .map_or((None, None), |(_, s, _)| (Some(s.line), Some(s.column)));
            (code.as_str().to_owned(), message.clone(), l, c)
        }
        VmError::Runtime(msg) => ("RUNTIME".to_owned(), msg.clone(), None, None),
    }
}

fn build_args(mir: &MirModule, entry: &str, raw_args: &[JsonValue]) -> Result<Vec<Value>, String> {
    let Some(func) = mir.func_by_name(entry) else {
        return Err(format!("function `{entry}` not found"));
    };
    let expected: Vec<MirType> = func
        .locals
        .iter()
        .take(func.param_count)
        .map(|l| l.ty.clone())
        .collect();
    if raw_args.len() != expected.len() {
        return Err(format!(
            "function `{entry}` expects {} arg(s), got {}",
            expected.len(),
            raw_args.len()
        ));
    }
    let mut out = Vec::with_capacity(expected.len());
    for (idx, (raw, ty)) in raw_args.iter().zip(expected.iter()).enumerate() {
        out.push(parse_vm_arg(raw, ty).map_err(|m| format!("arg {idx}: {m}"))?);
    }
    Ok(out)
}

/// Runs `req.entry` under `VecWriteTracer` + `RecordingCaps`, returning a full
/// step-indexed `.slimerun` timeline and backward `last_write` provenance record.
pub fn record_trace_json(req_json: &str) -> (bool, String) {
    let req = match parse_request(req_json) {
        Ok(r) => r,
        Err(msg) => return error_response(&msg),
    };
    let target_filter = parse_opt_field(req_json, "target");
    let (unit, mir) = match compile_verified_mir(&req, BuildProfile::Dev) {
        Ok(ok) => ok,
        Err((sources, diags)) => {
            let (diags_json, human, _, _) = diags_payload(&sources, &diags);
            return (
                false,
                format!(
                    "{{\"ok\":false,\"step_count\":0,\"crash_step\":null,\"last_write\":null,\"caps\":[],\"events\":[],\"trap\":null,\"diagnostics\":{diags_json},\"human\":{}}}",
                    {
                        let mut s = String::new();
                        write_json_str(&mut s, &human);
                        s
                    }
                ),
            );
        }
    };
    let parsed_args = match build_args(&mir, &req.entry, &req.args) {
        Ok(a) => a,
        Err(msg) => return error_response(&msg),
    };
    let mut caps = RecordingCaps::new();
    let mut tracer = VecWriteTracer::default();
    let mut vm = Vm::with_config(
        &mir,
        VmConfig {
            max_steps: req.budget,
            max_call_depth: 256,
        },
    );
    let result = vm.call_by_name_with_caps(&req.entry, parsed_args, &mut caps, Some(&mut tracer));
    let printed = vm.take_stdout();
    let (events, truncated) = collect_trace_events(&mir, &unit.project.sources, &tracer);
    let last_write = find_last_write(&events, target_filter.as_deref());
    let (diags_json, _, _, _) = diags_payload(&unit.project.sources, &unit.diagnostics);

    let (ok, val_str, trap_info, crash_step) = match result {
        Ok(v) => (true, Some(format_value(&mir, &v)), None, None),
        Err(err) => (
            false,
            None,
            Some(locate_trap(&err, &unit.project.sources)),
            Some(events.len()),
        ),
    };

    let mut out = String::from("{\"ok\":");
    out.push_str(if ok { "true" } else { "false" });
    out.push_str(",\"entry\":");
    write_json_str(&mut out, &req.entry);
    out.push_str(",\"value\":");
    write_opt_str(&mut out, val_str.as_deref());
    out.push_str(",\"stdout\":");
    write_json_str(&mut out, &printed);
    let _ = write!(
        out,
        ",\"step_count\":{},\"truncated\":{},\"crash_step\":",
        events.len(),
        if truncated { "true" } else { "false" }
    );
    match crash_step {
        Some(cs) => {
            let _ = write!(out, "{cs}");
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"trap\":");
    match trap_info {
        Some((code, msg, line, col)) => {
            out.push_str("{\"code\":");
            write_json_str(&mut out, &code);
            out.push_str(",\"message\":");
            write_json_str(&mut out, &msg);
            out.push_str(",\"line\":");
            match line {
                Some(l) => {
                    let _ = write!(out, "{l}");
                }
                None => out.push_str("null"),
            }
            out.push_str(",\"col\":");
            match col {
                Some(c) => {
                    let _ = write!(out, "{c}");
                }
                None => out.push_str("null"),
            }
            out.push('}');
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"last_write\":");
    match last_write {
        Some(ev) => write_event_json(&mut out, ev),
        None => out.push_str("null"),
    }
    out.push_str(",\"caps\":[");
    for (i, (c, m)) in caps.calls.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"cap\":");
        write_json_str(&mut out, c);
        out.push_str(",\"method\":");
        write_json_str(&mut out, m);
        out.push('}');
    }
    out.push_str("],\"events\":[");
    for (i, ev) in events.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_event_json(&mut out, ev);
    }
    let _ = write!(out, "],\"diagnostics\":{diags_json}}}");
    (ok, out)
}

/// Re-runs an edited Slime source against recorded capability calls and returns
/// a strict three-valued verdict: `"fixed"` | `"still_broken"` | `"diverged"`.
pub fn prove_edit_json(req_json: &str) -> (bool, String) {
    let req = match parse_request(req_json) {
        Ok(r) => r,
        Err(msg) => return error_response(&msg),
    };
    let expected_caps = parse_expected_caps(req_json);
    let target_filter = parse_opt_field(req_json, "target");
    let expect_value = parse_opt_field(req_json, "expect_value");

    let (unit, mir) = match compile_verified_mir(&req, BuildProfile::Dev) {
        Ok(ok) => ok,
        Err((sources, diags)) => {
            let (diags_json, human, _, _) = diags_payload(&sources, &diags);
            let introduced_cap = diags
                .iter()
                .find(|d| d.code.is_some_and(|c| c.as_str() == "E0315"));
            let (verdict, summary) = if let Some(cap_diag) = introduced_cap {
                (
                    "diverged",
                    format!("Unrecorded capability introduced in edit (E0315): {}", cap_diag.message),
                )
            } else {
                ("still_broken", "Edited code failed to compile.".to_owned())
            };
            let mut out = String::from("{\"ok\":false,\"verdict\":");
            write_json_str(&mut out, verdict);
            out.push_str(",\"summary\":");
            write_json_str(&mut out, &summary);
            let _ = write!(
                out,
                ",\"step_count\":0,\"crash_step\":null,\"last_write\":null,\"events\":[],\"diagnostics\":{diags_json},\"human\":"
            );
            write_json_str(&mut out, &human);
            out.push('}');
            return (false, out);
        }
    };
    let parsed_args = match build_args(&mir, &req.entry, &req.args) {
        Ok(a) => a,
        Err(msg) => return error_response(&msg),
    };
    let mut caps = StrictReplayCaps::new(expected_caps);
    let mut tracer = VecWriteTracer::default();
    let mut vm = Vm::with_config(
        &mir,
        VmConfig {
            max_steps: req.budget,
            max_call_depth: 256,
        },
    );
    let result = vm.call_by_name_with_caps(&req.entry, parsed_args, &mut caps, Some(&mut tracer));
    let (events, _) = collect_trace_events(&mir, &unit.project.sources, &tracer);
    let last_write = find_last_write(&events, target_filter.as_deref());
    let (diags_json, _, _, _) = diags_payload(&unit.project.sources, &unit.diagnostics);

    let (verdict, summary, crash_step, val_str) = if let Some(div) = caps.diverged {
        ("diverged", div, Some(events.len()), None)
    } else if caps.cursor < caps.expected.len() {
        let (ec, em) = &caps.expected[caps.cursor];
        (
            "diverged",
            format!(
                "skipped recorded capability call `{ec}.{em}` at index {}",
                caps.cursor
            ),
            Some(events.len()),
            None,
        )
    } else {
        match result {
            Ok(v) => {
                let formatted = format_value(&mir, &v);
                if let Some(want) = expect_value {
                    if formatted != want {
                        (
                            "still_broken",
                            format!("returned `{formatted}`, expected `{want}`"),
                            Some(events.len()),
                            Some(formatted),
                        )
                    } else {
                        (
                            "fixed",
                            format!("replayed cleanly and returned `{formatted}`"),
                            None,
                            Some(formatted),
                        )
                    }
                } else {
                    (
                        "fixed",
                        format!("replayed {} write steps cleanly (returned `{formatted}`)", events.len()),
                        None,
                        Some(formatted),
                    )
                }
            }
            Err(err) => {
                let (code, msg, line, _) = locate_trap(&err, &unit.project.sources);
                let where_str = line.map_or_else(String::new, |l| format!(" at line {l}"));
                (
                    "still_broken",
                    format!("{code}{where_str}: {msg}"),
                    Some(events.len()),
                    None,
                )
            }
        }
    };

    let mut out = String::from("{\"ok\":");
    out.push_str(if verdict == "fixed" { "true" } else { "false" });
    out.push_str(",\"verdict\":");
    write_json_str(&mut out, verdict);
    out.push_str(",\"summary\":");
    write_json_str(&mut out, &summary);
    out.push_str(",\"value\":");
    write_opt_str(&mut out, val_str.as_deref());
    let _ = write!(out, ",\"step_count\":{},\"crash_step\":", events.len());
    match crash_step {
        Some(cs) => {
            let _ = write!(out, "{cs}");
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"last_write\":");
    match last_write {
        Some(ev) => write_event_json(&mut out, ev),
        None => out.push_str("null"),
    }
    out.push_str(",\"events\":[");
    for (i, ev) in events.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_event_json(&mut out, ev);
    }
    let _ = write!(out, "],\"diagnostics\":{diags_json}}}");
    (verdict == "fixed", out)
}
