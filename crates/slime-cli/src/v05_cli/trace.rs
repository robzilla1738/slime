//! VM observations embedded in the versioned SLMRUN metadata payload.
use std::collections::BTreeMap;
use std::fmt::Write as _;

use slime_debug::checkpoint::{CapEvent, ScalarStore, SessionTrace, SourceLoc, TraceOp, WriteOp};
use slime_diagnostics::{FileId, SourceMap};
use slime_lsp::json::JsonValue;
use slime_mir::{Module, Span};
use slime_replay::vm_trace::{Observation, Scalar, VmTrace, MAX_OBSERVATIONS};
use slime_vm::Vm;

use crate::commands::json_escape;

pub(crate) struct VmRecording<'a> {
    pub trace: VmTrace,
    pub record_clock: bool,
    pub seed: u64,
    pub site: Option<SourceLoc>,
    pub lockfile: Option<&'a slime_pkg::Lockfile>,
    mir: &'a Module,
    sources: &'a SourceMap,
}

impl<'a> VmRecording<'a> {
    pub fn new(mir: &'a Module, sources: &'a SourceMap, seed: u64) -> Self {
        Self {
            trace: VmTrace::new(mir),
            record_clock: false,
            seed,
            site: None,
            lockfile: None,
            mir,
            sources,
        }
    }

    pub fn digest(&self) -> Result<[u8; 32], String> {
        if let Some(lockfile) = self.lockfile {
            return Ok(slime_pkg::sha256(&crate::program_inputs::identity(
                self.mir,
                lockfile.to_toml().as_bytes(),
            )));
        }
        let source = self
            .sources
            .get(FileId(0))
            .ok_or("missing source snapshot")?;
        Ok(slime_pkg::sha256(&crate::program_inputs::identity(
            self.mir,
            source.source().as_bytes(),
        )))
    }

    pub fn clock_recording(
        &self,
        calls: &[crate::cap_providers::RecordedCapCall],
    ) -> Option<slime_replay::clock::ClockTape> {
        if !self.record_clock
            || self.coverage() != "vm_scalar"
            || calls.is_empty()
            || !self.mir.extern_fns.is_empty()
            || self.mir.functions.iter().any(|f| f.is_fast_math)
        {
            return None;
        }
        let rows: Vec<_> = self
            .trace
            .events
            .iter()
            .filter_map(|event| match event {
                Observation::Provider {
                    task_id,
                    cap,
                    method,
                    arguments,
                    outcome,
                } if cap != "Console" => Some((
                    *task_id,
                    cap.clone(),
                    method.clone(),
                    arguments.clone(),
                    outcome.clone(),
                )),
                _ => None,
            })
            .collect();
        if rows.len() != calls.len()
            || rows
                .iter()
                .zip(calls)
                .any(|(row, call)| !call.ok || call.cap != row.1 || call.method != row.2)
        {
            return None;
        }
        slime_replay::clock::ClockTape::from_rows(rows).ok()
    }

    pub fn fidelity(&self) -> slime_replay::slimerun::ReplayFidelity {
        use slime_replay::slimerun::ReplayFidelity;
        if self.coverage() != "vm_scalar"
            || !self.mir.extern_fns.is_empty()
            || self
                .trace
                .events
                .iter()
                .any(|e| matches!(e, Observation::Provider { cap, .. } if cap != "Console"))
        {
            ReplayFidelity::BoundaryTainted
        } else if self.mir.functions.iter().any(|f| f.is_fast_math) {
            ReplayFidelity::LocalFastMath
        } else {
            ReplayFidelity::Exact
        }
    }

    pub fn trap(&mut self, vm: &Vm<'_>, span: Span, fallback: &str) {
        let actor = vm
            .last_trap()
            .and_then(|trap| trap.stack.first())
            .map_or(fallback, |(fid, _)| &self.mir.functions[fid.index()].name);
        self.site = self.location(span, actor);
    }

    fn location(&self, span: Span, actor: &str) -> Option<SourceLoc> {
        let src = self.sources.get(FileId(span.file))?;
        let pos = src.line_col(span.start);
        Some(SourceLoc::new(
            src.name(),
            pos.line as u32,
            pos.column as u32,
            actor,
        ))
    }

    pub fn coverage(&self) -> &'static str {
        if self.trace.redacted {
            "redacted"
        } else if !self.trace.active {
            "unavailable"
        } else if self.trace.truncated {
            "truncated"
        } else {
            "vm_scalar"
        }
    }

    pub fn encode(&self) -> String {
        let mut buf = String::from("[");
        for (i, event) in self.trace.events.iter().enumerate() {
            if i != 0 {
                buf.push(',');
            }
            match event {
                Observation::Store {
                    task_id,
                    frame,
                    object,
                    function,
                    span,
                    before,
                    after,
                    ..
                } => {
                    let actor = &self.mir.functions[function.index()].name;
                    let loc = self
                        .location(*span, actor)
                        .unwrap_or_else(|| SourceLoc::new("<unknown>", 0, 0, actor));
                    let _ = write!(
                        buf,
                        r#"{{"task_id":{task_id},"target":"{}","frame":{frame},"owner":{},"slot":{},"func":"{}","file":"{}","line":{},"col":{},"before":"{}","after":"{}"}}"#,
                        json_escape(&object.name),
                        object.frame,
                        object.slot,
                        json_escape(actor),
                        json_escape(&loc.file),
                        loc.line,
                        loc.col,
                        before.map_or_else(String::new, Scalar::encode),
                        after.encode()
                    );
                }
                Observation::Provider {
                    task_id,
                    cap,
                    method,
                    arguments,
                    outcome,
                } => {
                    let _ = write!(
                        buf,
                        r#"{{"task_id":{task_id},"cap":"{}","method":"{}","args":"{}","outcome":"{}"}}"#,
                        json_escape(cap),
                        json_escape(method),
                        json_escape(arguments),
                        json_escape(outcome)
                    );
                }
            }
        }
        buf.push(']');
        buf
    }
}

fn number(row: &JsonValue, key: &str) -> Result<u64, String> {
    row.get(key)
        .and_then(JsonValue::as_u64)
        .ok_or_else(|| format!("bad VM trace integer: {key}"))
}

fn text<'a>(row: &'a JsonValue, key: &str) -> Result<&'a str, String> {
    row.get(key)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| format!("bad VM trace text: {key}"))
}

/// Each named scalar slot receives an eight-byte virtual location. Never
/// interpret an address supplied by a recorded program as a host pointer.
pub(super) fn restore(rows: &[JsonValue], session: &mut SessionTrace) -> Result<(), String> {
    if rows.len() > MAX_OBSERVATIONS {
        return Err("VM recording exceeds the observation limit".into());
    }
    let mut addresses = BTreeMap::new();
    for (i, row) in rows.iter().enumerate() {
        let step = i as u64 + 1;
        let task_id = match row.get("task_id") {
            Some(_) => u32::try_from(number(row, "task_id")?).map_err(|_| "invalid VM task")?,
            None => 0,
        };
        if row.get("cap").is_some() {
            session.ops.push(TraceOp::Cap(CapEvent {
                step,
                task_id,
                capability: text(row, "cap")?.into(),
                method: text(row, "method")?.into(),
                canonical_args: text(row, "args")?.into(),
                outcome: text(row, "outcome")?.into(),
                is_secret: false,
            }));
            continue;
        }
        let name = text(row, "target")?;
        let store = ScalarStore {
            frame: number(row, "frame")?,
            owner: number(row, "owner")?,
            slot: u32::try_from(number(row, "slot")?).map_err(|_| "invalid VM slot")?,
            before: match text(row, "before")? {
                "" => None,
                value => Some(Scalar::decode(value).ok_or("invalid prior scalar")?),
            },
            after: Scalar::decode(text(row, "after")?).ok_or("invalid stored scalar")?,
        };
        let addr = *addresses
            .entry((store.owner, store.slot, name))
            .or_insert_with(|| {
                let addr = i * 8;
                if let Some(before) = store.before {
                    session.initial_mem.write_bytes(addr, &before.bytes());
                }
                addr
            });
        let loc = SourceLoc::new(
            text(row, "file")?,
            number(row, "line")? as u32,
            number(row, "col")? as u32,
            text(row, "func")?,
        );
        session.ops.push(TraceOp::Write(WriteOp {
            step,
            task_id,
            addr,
            new_bytes: store.after.bytes(),
            field_path: Some(name.into()),
            call_stack: vec![loc.clone()],
            loc,
        }));
        session.scalars.insert(step, store);
    }
    Ok(())
}

/// The typed trace, provider log and binary event index must agree before
/// the original is re-executed. A legacy capability name is never a result.
pub(super) fn restore_clock(
    archive: &super::SlimerunArchive,
    session: &SessionTrace,
    meta: &super::CrashMeta,
) -> Result<super::ClockTape, String> {
    let rows = meta.events.as_deref().ok_or("missing provider trace")?;
    if rows
        .iter()
        .any(|row| row.get("cap").is_some() && row.get("task_id").is_none())
    {
        return Err("missing provider task identity".into());
    }
    let mut calls = Vec::new();
    for op in &session.ops {
        let TraceOp::Cap(call) = op else { continue };
        if call.capability == "Console" && call.method == "write" {
            continue;
        }
        let i = calls.len();
        let logged = meta.caps.get(i).ok_or("missing provider log entry")?;
        if !logged.ok
            || logged.cap != call.capability
            || logged.method != call.method
            || call.is_secret
        {
            return Err(format!("provider history disagrees at call {}", i + 1));
        }
        calls.push((
            call.task_id,
            call.capability.clone(),
            call.method.clone(),
            call.canonical_args.clone(),
            call.outcome.clone(),
        ));
    }
    if calls.len() != meta.caps.len() || calls.len() != archive.events.len() {
        return Err("incomplete provider history".into());
    }
    let tape = super::ClockTape::from_rows(calls)?;
    if let Some(i) = tape
        .events()
        .zip(&archive.events)
        .position(|(expected, actual)| expected != *actual)
    {
        return Err(format!(
            "clock event disagrees with trace at call {}",
            i + 1
        ));
    }
    Ok(tape)
}
