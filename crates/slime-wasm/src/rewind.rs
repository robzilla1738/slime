//! In-browser `.slimerun` write-trace recording, backward `last-write` provenance,
//! and differential `slime prove` edit verification (`T26` Phase A).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use slime_diagnostics::{FileId, Span};
use slime_lower::BuildProfile;
use slime_mir::{Module as MirModule, TrapCode, Type as MirType};
use slime_replay::clock::ClockTape;
use slime_replay::task_orders::{program_trap, completed_cleanup, OrderError, TaskOrders};
use slime_replay::vm_trace::{Observation, Scalar, VmTrace};
use slime_vm::{CapabilityProvider, Value, Vm, VmConfig, VmError};

use crate::engine::{
    compile_verified_mir, diags_payload, error_response, format_value, parse_vm_arg,
    request_fields, request_from_fields, RequestFields,
    Request,
};
use crate::json::{write_json_str, write_opt_str, JsonValue};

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
    task_id: u32,
    tick: u64,
    frame: u64,
    owner: u64,
    slot: u32,
    before: Option<Scalar>,
    after: Scalar,
    func: String,
    line: Option<usize>,
    col: Option<usize>,
    target: String,
    old_value: Option<String>,
    new_value: String,
    state: BTreeMap<String, String>,
}

fn collect_trace_events(
    mir: &MirModule,
    sources: &slime_diagnostics::SourceMap,
    tracer: &VmTrace,
) -> (Vec<TracedEvent>, bool) {
    let mut state = BTreeMap::<String, String>::new();
    let mut events = Vec::new();
    let mut truncated = tracer.truncated;
    for ev in &tracer.events {
        let Observation::Store {
            task_id,
            tick,
            frame,
            object,
            function,
            span,
            before,
            after,
        } = ev
        else {
            continue;
        };
        if events.len() >= MAX_TRACE_EVENTS {
            truncated = true;
            break;
        }
        let func = mir
            .functions
            .get(function.index())
            .map_or("?", |f| f.name.as_str())
            .to_owned();
        let (line, col) = sources
            .locate(Span::new(FileId(span.file), span.start, span.end))
            .map_or((None, None), |(_, s, _)| (Some(s.line), Some(s.column)));
        let target = object.name.clone();
        let old_value = before.map(|v| format_value(mir, &v.value()));
        let new_value = format_value(mir, &after.value());
        state.insert(target.clone(), new_value.clone());
        events.push(TracedEvent {
            step: events.len() + 1,
            task_id: *task_id,
            tick: *tick,
            frame: *frame,
            owner: object.frame,
            slot: object.slot,
            before: *before,
            after: *after,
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

fn find_last_write<'a>(
    events: &'a [TracedEvent],
    target_filter: Option<&str>,
) -> Option<&'a TracedEvent> {
    match target_filter.filter(|s| !s.is_empty()) {
        Some(needle) => events.iter().rev().find(|e| {
            e.target == needle || (needle.starts_with('.') && e.target.ends_with(needle))
        }),
        None => events.last(),
    }
}

fn write_event_json(out: &mut String, ev: &TracedEvent) {
    let _ = write!(out, "{{\"step\":{},\"tick\":{},\"task_id\":{},\"func\":", ev.step, ev.tick, ev.task_id);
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
    let _ = write!(
        out,
        ",\"frame\":{},\"owner_frame\":{},\"slot\":{},\"before\":",
        ev.frame, ev.owner, ev.slot
    );
    write_opt_str(out, ev.before.map(Scalar::encode).as_deref());
    out.push_str(",\"after\":");
    write_json_str(out, &ev.after.encode());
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

fn parse_expected_caps(fields: &RequestFields) -> Option<Vec<(String, String)>> {
    let Some(caps) = fields.get("recorded_caps") else {
        return Some(Vec::new());
    };
    let arr = caps.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let obj = item.as_object()?;
        let cap = obj.get("cap")?.as_str()?;
        let method = obj.get("method")?.as_str()?;
        out.push((cap.to_owned(), method.to_owned()));
    }
    Some(out)
}

fn parse_opt_field(fields: &RequestFields, key: &str) -> Option<String> {
    fields
        .get(key)
        .and_then(JsonValue::as_str)
        .map(str::to_owned)
}

fn locate_trap(
    err: &VmError,
    sources: &slime_diagnostics::SourceMap,
) -> (String, String, Option<usize>, Option<usize>) {
    match err {
        VmError::Trap {
            code,
            message,
            span,
        } => {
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
        out.push(checked_scalar(raw, ty).map_err(|m| format!("arg {idx}: {m}"))?);
    }
    Ok(out)
}

fn checked_scalar(raw: &JsonValue, ty: &MirType) -> Result<Value, String> {
    let value = parse_vm_arg(raw, ty)?;
    match (&value, ty) {
        (Value::Bool(_), MirType::Bool)
        | (Value::I32(_), MirType::I32)
        | (Value::I64(_), MirType::I64)
        | (Value::U32(_), MirType::U32)
        | (Value::U64(_), MirType::U64) => Ok(value),
        (Value::F32(x), MirType::F32) if x.is_finite() => Ok(value),
        (Value::F64(x), MirType::F64) if x.is_finite() => Ok(value),
        _ => Err(format!("expected a finite scalar of type {ty:?}")),
    }
}

/// Runs `req.entry` under `VmTrace` + `RecordingCaps`, returning a full
/// step-indexed `.slimerun` timeline and backward `last_write` provenance record.
pub fn record_trace_json(req_json: &str) -> (bool, String) {
    let fields = match request_fields(req_json) {
        Ok(fields) => fields,
        Err(msg) => return error_response(&msg),
    };
    let req = match request_from_fields(&fields) {
        Ok(r) => r,
        Err(msg) => return error_response(&msg),
    };
    let target_filter = parse_opt_field(&fields, "target");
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
    if mir.contains_secrets {
        return error_response("value recording unavailable for a module containing Secret<T>");
    }
    let mut tracer = VmTrace::new(&mir);
    let mut vm = Vm::with_config(
        &mir,
        VmConfig {
            max_steps: req.budget,
            max_call_depth: 256,
        },
    );
    let result = vm.call_by_name_with_caps(&req.entry, parsed_args, &mut caps, tracer.hook(true));
    let printed = vm.take_stdout();
    let (events, truncated) = collect_trace_events(&mir, &unit.project.sources, &tracer);
    let last_write = if truncated {
        None
    } else {
        find_last_write(&events, target_filter.as_deref())
    };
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

fn unverified(verdict: &str, reason: &str) -> (bool, String) {
    let mut out = String::from("{\"ok\":false,\"verdict\":");
    write_json_str(&mut out, verdict);
    out.push_str(",\"summary\":");
    write_json_str(&mut out, reason);
    out.push_str(",\"step_count\":0,\"last_write\":null,\"events\":[]}");
    (false, out)
}

// A browser request has no authenticated archive. Re-run the original source
// with the same arguments, edition and budget before accepting an edit.
fn reproduce_failure(
    mut req: Request,
    source: String,
    candidate: &Vm<'_>,
    printed: &str,
    clock: Option<&ClockTape>,
) -> Result<(), (&'static str, String)> {
    req.source = source;
    let (_, original) = compile_verified_mir(&req, BuildProfile::Dev)
        .map_err(|_| ("inconclusive", "Original source failed to compile.".into()))?;
    let old = original
        .func_by_name(&req.entry)
        .ok_or(("inconclusive", "Original entrypoint missing.".into()))?;
    let supported = if clock.is_some() {
        old.needs.caps.len() == 1 && old.needs.contains("Clock")
    } else {
        old.needs.is_empty()
    };
    if original.contains_secrets
        || !supported
        || !original.extern_fns.is_empty()
        || original.functions.iter().any(|f| f.is_fast_math)
    {
        return Err((
            "inconclusive",
            "The original requires unsupported inputs or effects.".into(),
        ));
    }
    let new = candidate.module
        .func_by_name(&req.entry)
        .ok_or(("diverged", "Edited entrypoint missing.".into()))?;
    if old.param_count != new.param_count
        || old.ret_ty != new.ret_ty
        || old.needs != new.needs
        || old
            .locals
            .iter()
            .zip(&new.locals)
            .take(old.param_count)
            .any(|(a, b)| a.ty != b.ty)
    {
        return Err(("diverged", "The entrypoint signature or effects changed.".into()));
    }
    let args = build_args(&original, &req.entry, &req.args)
        .map_err(|_| ("inconclusive", "Original arguments unavailable.".into()))?;
    let mut vm = Vm::with_config(
        &original,
        VmConfig {
            max_steps: req.budget,
            max_call_depth: 256,
        },
    );
    vm.trace_collections();
    let mut trace = VmTrace::new(&original);
    let mut caps = RecordingCaps::new();
    let result = match clock {
        Some(tape) => tape.execute(&mut vm, &req.entry, args, trace.hook(true))
            .map_err(|_| ("inconclusive", "Original clock trace did not reproduce.".into()))?,
        None => vm.call_by_name_with_caps(&req.entry, args, &mut caps, trace.hook(true)),
    };
    if trace.truncated
        || trace.events.len() > MAX_TRACE_EVENTS
        || !caps.calls.is_empty()
        || !matches!(result, Err(ref err) if program_trap(err))
    {
        return Err((
            "inconclusive",
            "No reproducible, fully recorded failure in the original.".into(),
        ));
    }
    if vm.take_stdout() != printed {
        return Err(("diverged", "Console output changed.".into()));
    }
    completed_cleanup(&vm, candidate)
        .map_err(|detail| ("inconclusive", detail))
}

fn simulation_count(fields: &RequestFields) -> Option<usize> {
    let resume = match fields.get("continue_sim") {
        Some(value) => value.as_bool()?,
        None => false,
    };
    match fields.get("sims") {
        Some(value) => usize::try_from(value.as_u64()?).ok().map(|n| n.max(usize::from(resume))),
        None => Some(usize::from(resume)),
    }
}

/// Only a reproducible failure and a matching, independent scalar expectation
/// can yield `fixed_for_case`. Capability names alone cannot replay an effect.
pub fn prove_edit_json(req_json: &str) -> (bool, String) {
    let fields = match request_fields(req_json) {
        Ok(fields) => fields,
        Err(msg) => return error_response(&msg),
    };
    let req = match request_from_fields(&fields) {
        Ok(r) => r,
        Err(msg) => return error_response(&msg),
    };
    let Some(count) = simulation_count(&fields) else {
        return unverified("inconclusive", "Invalid simulation options.");
    };
    let mut orders = TaskOrders::new(count, Some(req.budget));
    let Some(expected_caps) = parse_expected_caps(&fields) else {
        return unverified("inconclusive", "Invalid recorded capability list.");
    };
    let target_filter = parse_opt_field(&fields, "target");
    let expect_value = parse_opt_field(&fields, "expect_value");
    let original = parse_opt_field(&fields, "original_source");
    let clock = match fields.get("clock_replay") {
        None => None,
        Some(_) if count != 0 || !expected_caps.is_empty() || original.is_none() => {
            return unverified("inconclusive", "Clock replay requires original source, ordinary dispatch and no separate provider list.");
        }
        Some(value) => match value.as_str().map(ClockTape::decode) {
            Some(Ok(tape)) => Some(tape),
            _ => return unverified("inconclusive", "Invalid clock fixture."),
        },
    };
    drop(fields);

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
                    format!(
                        "Unrecorded capability introduced in edit (E0315): {}",
                        cap_diag.message
                    ),
                )
            } else {
                ("inconclusive", "Edited code failed to compile.".to_owned())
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
    if mir.contains_secrets {
        return unverified(
            "inconclusive",
            "Value recording unavailable for a module containing Secret<T>.",
        );
    }
    if mir.functions.iter().any(|f| f.is_fast_math) {
        return unverified("inconclusive", "Exact replay unavailable with fast math.");
    }
    let Some(edited) = mir.func_by_name(&req.entry) else {
        return unverified("diverged", "Edited entrypoint missing.");
    };
    let parsed_args = match build_args(&mir, &req.entry, &req.args) {
        Ok(a) => a,
        Err(msg) => return unverified("inconclusive", &msg),
    };
    let ret_ty = &edited.ret_ty;
    let mut caps = StrictReplayCaps::new(expected_caps);
    let mut tracer = VmTrace::new(&mir);
    let mut vm = Vm::with_config(
        &mir,
        VmConfig {
            max_steps: req.budget,
            max_call_depth: 256,
        },
    );
    if !mir.extern_fns.is_empty() {
        return unverified("inconclusive", "Foreign calls cannot be replayed.");
    }
    vm.trace_collections();
    let mut provider = clock.as_ref().map(ClockTape::replay);
    let result = match orders.reference() {
        Some(schedule) => vm.call_scheduled_with_caps(
            &req.entry, parsed_args.clone(), schedule, &mut caps, tracer.hook(true),
        ),
        None => {
            let inputs: &mut dyn CapabilityProvider = match &mut provider {
                Some(replay) => replay,
                None => &mut caps,
            };
            vm.call_by_name_with_caps(&req.entry, parsed_args.clone(), inputs, tracer.hook(true))
        }
    };
    let (events, truncated) = collect_trace_events(&mir, &unit.project.sources, &tracer);
    let last_write = if truncated {
        None
    } else {
        find_last_write(&events, target_filter.as_deref())
    };
    let (diags_json, _, _, _) = diags_payload(&unit.project.sources, &unit.diagnostics);

    let stdout = vm.take_stdout();
    let entry = req.entry.clone();
    let baseline = original.map(|source| reproduce_failure(req, source, &vm, &stdout, clock.as_ref()));
    let (verdict, summary, crash_step, val_str) = if truncated {
        (
            "inconclusive",
            "write recording truncated".into(),
            None,
            None,
        )
    } else if let (Some(_), Some(Err((status, reason)))) = (&clock, &baseline) {
        (*status, reason.clone(), None, None)
    } else if let Some(div) = provider.as_ref().and_then(|p| p.finish().err()).or(caps.diverged) {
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
    } else if !caps.expected.is_empty() || !mir.extern_fns.is_empty() {
        (
            "inconclusive",
            "Provider outcomes or foreign calls cannot be replayed.".into(),
            None,
            None,
        )
    } else if let Some(Err((status, reason))) = baseline {
        (status, reason, None, None)
    } else {
        match result {
            Ok(v) => {
                let formatted = format_value(&mir, &v);
                let (status, reason) = if let Some(want) = expect_value {
                    let spec = if want.contains(':') {
                        want.clone()
                    } else {
                        format!("{ret_ty:?}:{want}").to_ascii_lowercase()
                    };
                    match checked_scalar(&JsonValue::Str(spec), ret_ty) {
                        _ if baseline.is_none() => ("inconclusive", "Provide the original failing source.".into()),
                        Err(msg) => ("inconclusive", msg),
                        Ok(expected) if expected != v => ("still_broken", format!("Returned {formatted}, expected {want}.")),
                        Ok(expected) => match orders.check(&vm, &entry, &parsed_args, &expected, &stdout, |_| {}) {
                            Ok(()) => ("fixed_for_case", format!("Reproduced the original failure. The edit returned {want} as expected.{}", orders.summary())),
                            Err(OrderError::Diverged(msg)) => ("diverged", msg),
                            Err(OrderError::Inconclusive(msg)) => ("inconclusive", msg),
                            Err(OrderError::StillBroken(msg)) => ("still_broken", msg),
                        },
                    }
                } else {
                    (
                        "no_longer_traps",
                        format!("Returned {formatted}. No expected result was supplied."),
                    )
                };
                (status, reason, None, Some(formatted))
            }
            Err(err) => {
                let (code, msg, line, _) = locate_trap(&err, &unit.project.sources);
                let where_str = line.map_or_else(String::new, |l| format!(" at line {l}"));
                (
                    if program_trap(&err) {
                        "still_broken"
                    } else {
                        "inconclusive"
                    },
                    format!("{code}{where_str}: {msg}"),
                    Some(events.len()),
                    None,
                )
            }
        }
    };

    let mut out = String::from("{\"ok\":");
    let ok = verdict == "fixed_for_case";
    out.push_str(if ok { "true" } else { "false" });
    out.push_str(",\"verdict\":");
    write_json_str(&mut out, verdict);
    out.push_str(",\"summary\":");
    write_json_str(&mut out, &summary);
    out.push(',');
    out.push_str(&orders.fields());
    orders.append_details(&mut out, None);
    out.push_str(",\"value\":");
    write_opt_str(&mut out, val_str.as_deref());
    let _ = write!(
        out,
        ",\"step_count\":{},\"truncated\":{truncated},\"crash_step\":",
        events.len()
    );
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
    (ok, out)
}
