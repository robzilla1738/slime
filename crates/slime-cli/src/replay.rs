//! Implementation of `slime replay`, `slime branch`, `slime compare`, and `slime keep`
//! backed by `slime-replay` (`CheckpointStore`, `.tape` binary/JSON codecs, snapshots)
//! and `slime-vm` (`Vm::call_with_mut_first` + `VecWriteTracer` write tracing).

use std::fmt::Write as _;
use std::fs;
use std::io::Read as _;
use std::path::Path;

use slime_mir::{Module as MirModule, StructDef, Type as MirType};
use slime_replay::task_orders::offline::{
    decode_bundle_bin, ReplayDivergence, ReplayMatchMode, MAX_OFFLINE_BUNDLE_BYTES,
    OFFLINE_BUNDLE_MAGIC,
};
use slime_replay::task_orders::por::replay_bundle_on_vm;
use slime_replay::{
    decode_tape_bin, decode_tape_json, CheckpointStore, DeterminismProfile, Tape, TapeHeader,
    EXIT_DIFF_FOR_REVIEW, EXIT_FAIL, EXIT_INCONCLUSIVE, EXIT_PASS,
};
use slime_vm::{
    restore_world, snapshot_world, NullCapabilities, Value, VecWriteTracer, Vm, WriteEvent,
};

use crate::commands::{compile_verified_mir, json_escape, read_source, value_to_json};

/// Parameters for `slime replay`.
pub struct ReplayRequest<'a> {
    /// Source `.slime` program.
    pub file: &'a str,
    /// Path to `.tape` binary or JSON file (or raw JSON input array).
    pub tape: &'a str,
    /// Optional 0-based tick to rewind/inspect (defaults to final tick).
    pub tick: Option<u32>,
    /// Optional initial-world constructor fn name.
    pub init_fn: Option<&'a str>,
    /// Optional step fn name.
    pub step_fn: Option<&'a str>,
    /// Optional `@params` constructor fn name.
    pub params_fn: Option<&'a str>,
    /// Emit RFC 8259 JSON.
    pub json: bool,
}

/// Parameters for `slime branch` and `slime compare`.
pub struct BranchRequest<'a> {
    /// Baseline `.slime` program.
    pub orig: &'a str,
    /// Candidate edited `.slime` program.
    pub candidate: &'a str,
    /// Path to `.tape` file.
    pub tape: &'a str,
    /// 0-based tick after which execution branches (states `0..=after` inherited unchanged).
    pub after_tick: u32,
    /// Optional initial-world constructor fn name.
    pub init_fn: Option<&'a str>,
    /// Optional step fn name.
    pub step_fn: Option<&'a str>,
    /// Optional baseline `@params` constructor fn name.
    pub params_fn: Option<&'a str>,
    /// Optional candidate `@params` constructor fn name.
    pub candidate_params_fn: Option<&'a str>,
    /// Optional `@world` struct field name to observe (defaults to full world state).
    pub observe: Option<&'a str>,
    /// Emit RFC 8259 JSON.
    pub json: bool,
}

/// Parameters for `slime keep`.
pub struct KeepRequest<'a> {
    /// Baseline `.slime` program.
    pub orig: &'a str,
    /// Candidate edited `.slime` program.
    pub candidate: &'a str,
    /// Path to `.tape` file.
    pub tape: &'a str,
    /// 0-based branch tick.
    pub after_tick: u32,
    /// Output `.slime` regression test path.
    pub out: &'a str,
    /// Optional initial-world constructor fn name.
    pub init_fn: Option<&'a str>,
    /// Optional step fn name.
    pub step_fn: Option<&'a str>,
    /// Optional baseline `@params` constructor fn name.
    pub params_fn: Option<&'a str>,
    /// Optional candidate `@params` constructor fn name.
    pub candidate_params_fn: Option<&'a str>,
    /// Optional field to assert on.
    pub observe: Option<&'a str>,
}

struct EntrySpec {
    init_fn: String,
    step_fn: String,
    params_fn: Option<String>,
    is_mut_first: bool,
    input_ty: MirType,
    world_struct: StructDef,
}

fn resolve_entry_spec(
    mir: &MirModule,
    init_opt: Option<&str>,
    step_opt: Option<&str>,
    params_opt: Option<&str>,
    prefer_candidate_params: bool,
) -> Result<EntrySpec, String> {
    let world_sid = mir
        .world_type
        .or_else(|| {
            mir.structs
                .iter()
                .find(|s| s.is_world)
                .map(|s| s.id)
        })
        .ok_or_else(|| "no `@world` struct found in module".to_owned())?;
    let world_struct = mir.structs[world_sid.index()].clone();

    let init_fn = match init_opt {
        Some(n) => n.to_owned(),
        None => {
            if mir.func_by_name("init").is_some() {
                "init".to_owned()
            } else if mir.func_by_name("launch").is_some() {
                "launch".to_owned()
            } else {
                mir.functions
                    .iter()
                    .find(|f| f.param_count == 0 && f.ret_ty == MirType::Struct(world_sid))
                    .map(|f| f.name.clone())
                    .ok_or_else(|| "could not auto-detect 0-arg world initializer (use `--init <fn>`)".to_owned())?
            }
        }
    };

    let step_fn_ref = match step_opt {
        Some(n) => mir
            .func_by_name(n)
            .ok_or_else(|| format!("step function `{n}` not found"))?,
        None => mir
            .functions
            .iter()
            .find(|f| f.is_step)
            .or_else(|| mir.func_by_name("step"))
            .or_else(|| mir.func_by_name("advance"))
            .ok_or_else(|| "could not auto-detect `@step` function (use `--step <fn>`)".to_owned())?,
    };

    if step_fn_ref.param_count < 2 {
        return Err(format!(
            "step function `{}` must take at least `(world, input)`",
            step_fn_ref.name
        ));
    }
    let is_mut_first = matches!(
        step_fn_ref.locals.first().map(|l| &l.ty),
        Some(MirType::Ref { mutable: true, .. })
    );
    let input_ty = step_fn_ref.locals[1].ty.clone();

    let params_fn = if step_fn_ref.param_count >= 3 {
        let p_ty = step_fn_ref.locals[2].ty.clone();
        match params_opt {
            Some(n) => {
                if mir.func_by_name(n).is_none() {
                    return Err(format!("params function `{n}` not found"));
                }
                Some(n.to_owned())
            }
            None => {
                let candidates: &[&str] = if prefer_candidate_params {
                    &["params", "floor_params", "candidate_params", "original_params"]
                } else {
                    &["params", "original_params", "default_params"]
                };
                let found = candidates
                    .iter()
                    .find(|n| {
                        mir.func_by_name(n)
                            .is_some_and(|f| f.param_count == 0 && f.ret_ty == p_ty)
                    })
                    .map(|s| (*s).to_owned())
                    .or_else(|| {
                        mir.functions
                            .iter()
                            .find(|f| f.param_count == 0 && f.ret_ty == p_ty)
                            .map(|f| f.name.clone())
                    });
                Some(found.ok_or_else(|| {
                    "step function expects `@params` argument; specify `--params <fn>`".to_owned()
                })?)
            }
        }
    } else {
        None
    };

    Ok(EntrySpec {
        init_fn,
        step_fn: step_fn_ref.name.clone(),
        params_fn,
        is_mut_first,
        input_ty,
        world_struct,
    })
}

fn call_zero_arg(mir: &MirModule, name: &str) -> Result<Value, String> {
    let mut vm = Vm::new(mir);
    vm.call_by_name(name, Vec::new())
        .map_err(|e| format!("call `{name}()` failed: {e}"))
}

fn run_one_step(
    mir: &MirModule,
    spec: &EntrySpec,
    world: Value,
    input: Value,
    params: Option<&Value>,
    tick: u32,
    tracer: Option<&mut VecWriteTracer>,
) -> Result<Value, String> {
    let mut vm = Vm::new(mir);
    vm.tick = u64::from(tick);
    let mut caps = NullCapabilities;
    let mut rest = vec![input];
    if let Some(p) = params {
        rest.push(p.clone());
    }
    let hook = tracer.map(|t| t as &mut dyn slime_vm::WriteTraceHook);
    if spec.is_mut_first {
        let fid = mir
            .func_by_name(&spec.step_fn)
            .ok_or_else(|| format!("step function `{}` not found", spec.step_fn))?
            .id;
        vm.call_with_mut_first(fid, world, rest, &mut caps, hook)
            .map(|(updated, _ret)| updated)
            .map_err(|e| format!("step `{}` failed at tick {tick}: {e}", spec.step_fn))
    } else {
        let mut args = Vec::with_capacity(1 + rest.len());
        args.push(world);
        args.extend(rest);
        vm.call_by_name_with_caps(&spec.step_fn, args, &mut caps, hook)
            .map_err(|e| format!("step `{}` failed at tick {tick}: {e}", spec.step_fn))
    }
}

fn struct_field_value(world_struct: &StructDef, val: &Value, field_name: &str) -> Option<Value> {
    let Value::Struct { fields, .. } = val else {
        return None;
    };
    let idx = world_struct
        .fields
        .iter()
        .position(|f| f.name == field_name)?;
    fields.get(idx).cloned()
}

fn value_to_pretty_json(mir: &MirModule, val: &Value) -> String {
    match val {
        Value::Struct { id, fields } => {
            if let Some(def) = mir.structs.get(id.index()) {
                let mut out = String::from("{");
                for (i, (fdef, fval)) in def.fields.iter().zip(fields.iter()).enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    let _ = write!(
                        out,
                        "\"{}\":{}",
                        json_escape(&fdef.name),
                        value_to_pretty_json(mir, fval)
                    );
                }
                out.push('}');
                return out;
            }
            value_to_json(val)
        }
        other => value_to_json(other),
    }
}

fn format_world_human(mir: &MirModule, val: &Value) -> String {
    match val {
        Value::Struct { id, fields } => {
            if let Some(def) = mir.structs.get(id.index()) {
                let parts: Vec<String> = def
                    .fields
                    .iter()
                    .zip(fields.iter())
                    .map(|(fdef, fval)| format!("{}={}", fdef.name, format_simple_val(fval)))
                    .collect();
                return format!("{} {{ {} }}", def.name, parts.join(", "));
            }
            format!("{val:?}")
        }
        other => format_simple_val(other),
    }
}

fn format_simple_val(v: &Value) -> String {
    match v {
        Value::Unit => "()".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::I32(n) => n.to_string(),
        Value::I64(n) => n.to_string(),
        Value::U32(n) => n.to_string(),
        Value::U64(n) => n.to_string(),
        Value::F32(f) => format!("{f}"),
        Value::F64(f) => format!("{f}"),
        other => format!("{other:?}"),
    }
}

fn format_slime_literal(mir: &MirModule, val: &Value) -> Option<String> {
    match val {
        Value::Bool(b) => Some(b.to_string()),
        Value::I32(n) => Some(n.to_string()),
        Value::I64(n) => Some(format!("{n}i64")),
        Value::U32(n) => Some(format!("{n}u32")),
        Value::U64(n) => Some(format!("{n}u64")),
        Value::F32(f) if f.is_finite() => {
            let s = format!("{f}");
            Some(if s.contains('.') || s.contains('e') || s.contains('E') {
                s
            } else {
                format!("{s}.0")
            })
        }
        Value::Struct { id, fields } => {
            let def = mir.structs.get(id.index())?;
            let mut parts = Vec::with_capacity(fields.len());
            for (fd, fv) in def.fields.iter().zip(fields.iter()) {
                parts.push(format!("{}: {}", fd.name, format_slime_literal(mir, fv)?));
            }
            Some(format!("{} {{ {} }}", def.name, parts.join(", ")))
        }
        Value::Enum {
            id,
            variant,
            payload,
        } => {
            let def = mir.enums.get(id.index())?;
            let vdef = def.variants.get(*variant as usize)?;
            let prefix = if def.name.starts_with("Option_") || def.name.starts_with("Result_") {
                vdef.name.clone()
            } else {
                format!("{}.{}", def.name, vdef.name)
            };
            if payload.is_empty() {
                Some(prefix)
            } else {
                let mut args = Vec::with_capacity(payload.len());
                for p in payload {
                    args.push(format_slime_literal(mir, p)?);
                }
                Some(format!("{prefix}({})", args.join(", ")))
            }
        }
        _ => None,
    }
}

fn format_writes_json(mir: &MirModule, events: &[WriteEvent]) -> String {
    let mut out = String::from("[");
    for (i, ev) in events.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let old_j = ev
            .old_value
            .as_ref()
            .map(|v| value_to_pretty_json(mir, v))
            .unwrap_or_else(|| "null".to_owned());
        let new_j = value_to_pretty_json(mir, &ev.new_value);
        let _ = write!(
            out,
            "{{\"tick\":{},\"local\":\"{}\",\"field\":\"{}\",\"span\":[{},{}],\"old\":{old_j},\"new\":{new_j}}}",
            ev.tick,
            json_escape(&ev.local_name),
            json_escape(&ev.field_path),
            ev.span.start,
            ev.span.end
        );
    }
    out.push(']');
    out
}

/// Minimal safe RFC 8259 JSON parser (bounded depth) solely for human-friendly
/// JSON input arrays like `[{"braking": false}, {"braking": true}]`.
#[derive(Clone, Debug)]
enum SimpleJson {
    Bool(bool),
    Num(f64),
    Arr(Vec<SimpleJson>),
    Obj(Vec<(String, SimpleJson)>),
}

struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonCursor<'a> {
    fn ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.bytes.get(self.pos).copied()
    }

    fn expect(&mut self, b: u8) -> Result<(), String> {
        self.ws();
        if self.bytes.get(self.pos) == Some(&b) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("expected `{}` at byte {}", b as char, self.pos))
        }
    }

    fn parse_str(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut raw = Vec::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => {
                    return String::from_utf8(raw)
                        .map_err(|e| format!("invalid UTF-8 in JSON string: {e}"));
                }
                b'\\' => {
                    let esc = *self
                        .bytes
                        .get(self.pos)
                        .ok_or_else(|| "truncated escape in JSON string".to_owned())?;
                    self.pos += 1;
                    match esc {
                        b'"' => raw.push(b'"'),
                        b'\\' => raw.push(b'\\'),
                        b'/' => raw.push(b'/'),
                        b'n' => raw.push(b'\n'),
                        b'r' => raw.push(b'\r'),
                        b't' => raw.push(b'\t'),
                        _ => return Err(format!("unsupported escape `\\{}`", esc as char)),
                    }
                }
                c => raw.push(c),
            }
        }
        Err("unterminated JSON string".to_owned())
    }

    fn parse_value(&mut self, depth: u32) -> Result<SimpleJson, String> {
        if depth > 32 {
            return Err("JSON nesting depth exceeded".to_owned());
        }
        match self.peek().ok_or_else(|| "unexpected EOF in JSON".to_owned())? {
            b'{' => {
                self.pos += 1;
                let mut pairs = Vec::new();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(SimpleJson::Obj(pairs));
                }
                loop {
                    let k = self.parse_str()?;
                    self.expect(b':')?;
                    let v = self.parse_value(depth + 1)?;
                    pairs.push((k, v));
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            break;
                        }
                        _ => return Err("expected `,` or `}` in JSON object".to_owned()),
                    }
                }
                Ok(SimpleJson::Obj(pairs))
            }
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(SimpleJson::Arr(items));
                }
                loop {
                    items.push(self.parse_value(depth + 1)?);
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            break;
                        }
                        _ => return Err("expected `,` or `]` in JSON array".to_owned()),
                    }
                }
                Ok(SimpleJson::Arr(items))
            }
            b't' if self.bytes[self.pos..].starts_with(b"true") => {
                self.pos += 4;
                Ok(SimpleJson::Bool(true))
            }
            b'f' if self.bytes[self.pos..].starts_with(b"false") => {
                self.pos += 5;
                Ok(SimpleJson::Bool(false))
            }
            b'-' | b'0'..=b'9' => {
                let start = self.pos;
                while self.pos < self.bytes.len()
                    && matches!(self.bytes[self.pos], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
                {
                    self.pos += 1;
                }
                let raw = std::str::from_utf8(&self.bytes[start..self.pos])
                    .map_err(|_| "invalid utf-8 number".to_owned())?;
                let n: f64 = raw
                    .parse()
                    .map_err(|_| format!("invalid JSON number `{raw}`"))?;
                if !n.is_finite() {
                    return Err(format!("non-finite JSON number `{raw}`"));
                }
                Ok(SimpleJson::Num(n))
            }
            other => Err(format!("unexpected JSON token `{}`", other as char)),
        }
    }
}

fn require_int(n: f64, lo: f64, hi: f64, label: &str) -> Result<f64, String> {
    if !n.is_finite() || n.fract() != 0.0 || n < lo || n > hi {
        return Err(format!("JSON number `{n}` is not a valid `{label}`"));
    }
    Ok(n)
}

fn json_to_mir_value(mir: &MirModule, ty: &MirType, j: &SimpleJson) -> Result<Value, String> {
    match (ty, j) {
        (MirType::Bool, SimpleJson::Bool(b)) => Ok(Value::Bool(*b)),
        (MirType::I32, SimpleJson::Num(n)) => {
            Ok(Value::I32(require_int(*n, f64::from(i32::MIN), f64::from(i32::MAX), "i32")? as i32))
        }
        (MirType::I64, SimpleJson::Num(n)) => {
            Ok(Value::I64(require_int(*n, i64::MIN as f64, (1u64 << 53) as f64, "i64")? as i64))
        }
        (MirType::U32, SimpleJson::Num(n)) => {
            Ok(Value::U32(require_int(*n, 0.0, f64::from(u32::MAX), "u32")? as u32))
        }
        (MirType::U64, SimpleJson::Num(n)) => {
            Ok(Value::U64(require_int(*n, 0.0, (1u64 << 53) as f64, "u64")? as u64))
        }
        (MirType::F32, SimpleJson::Num(n)) if n.is_finite() => Ok(Value::F32(*n as f32)),
        (MirType::F64, SimpleJson::Num(n)) if n.is_finite() => Ok(Value::F64(*n)),
        (MirType::Struct(sid), SimpleJson::Obj(pairs)) => {
            let def = mir
                .structs
                .get(sid.index())
                .ok_or_else(|| format!("unknown struct id {}", sid.0))?;
            let mut fields = Vec::with_capacity(def.fields.len());
            for fd in &def.fields {
                let (_, fv) = pairs
                    .iter()
                    .find(|(k, _)| k == &fd.name)
                    .ok_or_else(|| format!("missing field `{}` for struct `{}`", fd.name, def.name))?;
                fields.push(json_to_mir_value(mir, &fd.ty, fv)?);
            }
            Ok(Value::Struct { id: *sid, fields })
        }
        _ => Err(format!("JSON input `{j:?}` does not match expected type `{ty:?}`")),
    }
}

fn load_tape(path: &str, mir: &MirModule, input_ty: &MirType) -> Result<Tape<Value>, String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read tape `{path}`: {e}"))?;
    if bytes.starts_with(b"SLMTAPE1") {
        return decode_tape_bin(&bytes).map_err(|e| format!("invalid binary tape: {e}"));
    }
    let text = std::str::from_utf8(&bytes).map_err(|e| format!("invalid utf-8 tape `{path}`: {e}"))?;
    if text.contains("\"header\"") && text.contains("\"inputs\"") {
        return decode_tape_json(text).map_err(|e| format!("invalid JSON tape `{path}`: {e}"));
    }
    if let Ok(t) = decode_tape_json(text) {
        return Ok(t);
    }
    // Support human-readable JSON array of typed input structs (`[{"braking": true}, ...]`).
    let mut cur = JsonCursor {
        bytes: text.as_bytes(),
        pos: 0,
    };
    let parsed = cur.parse_value(0)?;
    let arr = match parsed {
        SimpleJson::Arr(a) => a,
        SimpleJson::Obj(pairs) => match pairs.into_iter().find(|(k, _)| k == "inputs") {
            Some((_, SimpleJson::Arr(a))) => a,
            _ => return Err("tape JSON must be a slime-replay tape or an array of input events".to_owned()),
        },
        _ => return Err("tape JSON must be an object or array".to_owned()),
    };
    let mut inputs = Vec::with_capacity(arr.len());
    for item in &arr {
        inputs.push(json_to_mir_value(mir, input_ty, item)?);
    }
    Ok(Tape {
        header: TapeHeader {
            profile: DeterminismProfile::Portable,
            ..TapeHeader::default()
        },
        inputs,
        assertions: Vec::new(),
    })
}

fn run_prefix_with_checkpoints(
    mir: &MirModule,
    spec: &EntrySpec,
    initial: Value,
    params: Option<&Value>,
    tape: &Tape<Value>,
) -> Result<(Vec<Value>, CheckpointStore), String> {
    let mut states = Vec::with_capacity(tape.inputs.len() + 1);
    let mut store = CheckpointStore::new(16 * 1024 * 1024);
    let snap0 = snapshot_world(&initial).map_err(|e| format!("snapshot failed at tick 0: {e:?}"))?;
    store
        .insert(0, snap0, true)
        .map_err(|e| format!("checkpoint insert failed: {e}"))?;
    states.push(initial.clone());

    let mut cur = initial;
    for (t, inp) in tape.inputs.iter().enumerate() {
        cur = run_one_step(mir, spec, cur, inp.clone(), params, t as u32, None)?;
        let next_tick = (t + 1) as u32;
        if next_tick.is_multiple_of(10) || next_tick == tape.len() {
            let snap = snapshot_world(&cur)
                .map_err(|e| format!("snapshot failed at tick {next_tick}: {e:?}"))?;
            store
                .insert(next_tick, snap, false)
                .map_err(|e| format!("checkpoint insert failed at tick {next_tick}: {e}"))?;
        }
        states.push(cur.clone());
    }
    Ok((states, store))
}

struct BranchBundle {
    orig_mir: MirModule,
    orig_spec: EntrySpec,
    cand_mir: MirModule,
    cand_spec: EntrySpec,
    tape: Tape<Value>,
    base_states: Vec<Value>,
    cand_states: Vec<Value>,
    orig_params: Option<Value>,
    cand_params: Option<Value>,
}

fn load_and_branch(req: &BranchRequest<'_>) -> Result<BranchBundle, String> {
    let orig_src = read_source(req.orig)?;
    let cand_src = read_source(req.candidate)?;
    let orig_mir = compile_verified_mir(req.orig, &orig_src)?;
    let cand_mir = compile_verified_mir(req.candidate, &cand_src)?;
    let orig_spec = resolve_entry_spec(&orig_mir, req.init_fn, req.step_fn, req.params_fn, false)?;
    let cand_spec = resolve_entry_spec(
        &cand_mir,
        req.init_fn,
        req.step_fn,
        req.candidate_params_fn.or(req.params_fn),
        true,
    )?;

    let tape = load_tape(req.tape, &orig_mir, &orig_spec.input_ty)?;
    if req.after_tick > tape.len() {
        return Err(format!(
            "--after tick {} exceeds tape length {}",
            req.after_tick,
            tape.len()
        ));
    }

    let initial = call_zero_arg(&orig_mir, &orig_spec.init_fn)?;
    let orig_params = match &orig_spec.params_fn {
        Some(n) => Some(call_zero_arg(&orig_mir, n)?),
        None => None,
    };
    let cand_params = match &cand_spec.params_fn {
        Some(n) => Some(call_zero_arg(&cand_mir, n)?),
        None => None,
    };

    // Execute baseline once, saving snapshot at `after_tick` (zero prefix restart on branch!).
    let (base_states, _store) =
        run_prefix_with_checkpoints(&orig_mir, &orig_spec, initial, orig_params.as_ref(), &tape)?;
    let branch_snap = snapshot_world(&base_states[req.after_tick as usize])
        .map_err(|e| format!("failed to snapshot branch state: {e:?}"))?;

    let mut cand_states = base_states[..=req.after_tick as usize].to_vec();
    let mut cur = restore_world(&branch_snap)
        .map_err(|e| format!("failed to restore branch state into candidate: {e}"))?;
    for t in req.after_tick..tape.len() {
        let inp = tape.inputs[t as usize].clone();
        cur = run_one_step(
            &cand_mir,
            &cand_spec,
            cur,
            inp,
            cand_params.as_ref(),
            t,
            None,
        )?;
        cand_states.push(cur.clone());
    }

    Ok(BranchBundle {
        orig_mir,
        orig_spec,
        cand_mir,
        cand_spec,
        tape,
        base_states,
        cand_states,
        orig_params,
        cand_params,
    })
}

fn hex_sha256(bytes: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn format_divergences_json(divs: &[ReplayDivergence]) -> String {
    let mut out = String::from("[");
    for (i, d) in divs.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        match d {
            ReplayDivergence::ChangedRequest {
                expected_seq,
                expected_task_id,
                got_task_id,
                expected_cap,
                expected_method,
                got_cap,
                got_method,
                reason,
                expected_args_sha256,
                got_args_sha256,
                changed_arg_index,
            } => {
                let idx_json = changed_arg_index
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "null".to_owned());
                let _ = write!(
                    out,
                    "{{\"kind\":\"changed_request\",\"expected_seq\":{expected_seq},\"expected_task_id\":{expected_task_id},\"got_task_id\":{got_task_id},\"expected\":\"{}.{}\",\"got\":\"{}.{}\",\"reason\":\"{}\",\"expected_args_sha256\":\"{}\",\"got_args_sha256\":\"{}\",\"changed_arg_index\":{idx_json}}}",
                    json_escape(expected_cap),
                    json_escape(expected_method),
                    json_escape(got_cap),
                    json_escape(got_method),
                    json_escape(reason),
                    hex_sha256(expected_args_sha256),
                    hex_sha256(got_args_sha256)
                );
            }
            ReplayDivergence::UnrecordedEffect {
                task_id,
                cap,
                method,
                args_sha256,
            } => {
                let _ = write!(
                    out,
                    "{{\"kind\":\"unrecorded_effect\",\"task_id\":{task_id},\"effect\":\"{}.{}\",\"args_sha256\":\"{}\"}}",
                    json_escape(cap),
                    json_escape(method),
                    hex_sha256(args_sha256)
                );
            }
            ReplayDivergence::SkippedEffect {
                seq,
                task_id,
                cap,
                method,
            } => {
                let _ = write!(
                    out,
                    "{{\"kind\":\"skipped_effect\",\"seq\":{seq},\"task_id\":{task_id},\"effect\":\"{}.{}\"}}",
                    json_escape(cap),
                    json_escape(method)
                );
            }
            ReplayDivergence::CausalOrderViolation {
                seq,
                missing_dep,
                cap,
                method,
            } => {
                let _ = write!(
                    out,
                    "{{\"kind\":\"causal_order_violation\",\"seq\":{seq},\"missing_dep\":{missing_dep},\"effect\":\"{}.{}\"}}",
                    json_escape(cap),
                    json_escape(method)
                );
            }
            ReplayDivergence::ForbiddenInternalInjection { cap, method } => {
                let _ = write!(
                    out,
                    "{{\"kind\":\"forbidden_internal_injection\",\"effect\":\"{}.{}\"}}",
                    json_escape(cap),
                    json_escape(method)
                );
            }
            ReplayDivergence::NonPortableArgument {
                task_id,
                cap,
                method,
                reason,
            } => {
                let _ = write!(
                    out,
                    "{{\"kind\":\"non_portable_argument\",\"task_id\":{task_id},\"effect\":\"{}.{}\",\"reason\":\"{}\"}}",
                    json_escape(cap),
                    json_escape(method),
                    json_escape(reason)
                );
            }
        }
    }
    out.push(']');
    out
}

fn read_offline_bundle_if_magic(path: &str) -> Result<Option<Vec<u8>>, String> {
    let Ok(mut file) = fs::File::open(path) else {
        return Ok(None);
    };
    let mut magic = [0u8; 8];
    if file.read_exact(&mut magic).is_err() || &magic != OFFLINE_BUNDLE_MAGIC {
        return Ok(None);
    }
    let meta = file
        .metadata()
        .map_err(|e| format!("failed to stat offline bundle `{path}`: {e}"))?;
    let max = MAX_OFFLINE_BUNDLE_BYTES as u64;
    if meta.len() > max {
        return Err(format!(
            "invalid offline bundle `{path}`: size {} exceeds MAX_OFFLINE_BUNDLE_BYTES ({max})",
            meta.len()
        ));
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(MAX_OFFLINE_BUNDLE_BYTES));
    buf.extend_from_slice(&magic);
    file.take(max - 8 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("failed to read offline bundle `{path}`: {e}"))?;
    if buf.len() > MAX_OFFLINE_BUNDLE_BYTES {
        return Err(format!(
            "invalid offline bundle `{path}`: size exceeds MAX_OFFLINE_BUNDLE_BYTES ({max})"
        ));
    }
    Ok(Some(buf))
}

fn cmd_replay_offline_bundle(req: ReplayRequest<'_>, bytes: &[u8]) -> Result<i32, String> {
    let bundle =
        decode_bundle_bin(bytes).map_err(|e| format!("invalid offline bundle `{}`: {e}", req.tape))?;
    let src = read_source(req.file)?;
    let mir = compile_verified_mir(req.file, &src)?;
    if mir.func_by_name(&bundle.entry_fn).is_none() {
        return Err(format!("entry function `{}` not found in `{}`", bundle.entry_fn, req.file));
    }
    let mut vm = Vm::new(&mir);
    let result = replay_bundle_on_vm(&mut vm, &bundle, ReplayMatchMode::StrictOrder, req.tick)
        .map_err(|e| format!("offline replay failed: {e}"))?;
    let hr = &result.host_report;

    let (verdict, exit_code) = if hr.incomplete_reason.is_some() {
        ("inconclusive", EXIT_INCONCLUSIVE)
    } else if hr.has_divergences() {
        ("changed_request", EXIT_DIFF_FOR_REVIEW)
    } else if result.reproduced_failing_seq {
        ("reproduced_failure", EXIT_FAIL)
    } else if result.trap_message.is_some() {
        ("unexpected_failure", EXIT_FAIL)
    } else if bundle.failing_seq.is_some() {
        ("unexpected_pass", EXIT_DIFF_FOR_REVIEW)
    } else {
        ("ok", EXIT_PASS)
    };

    if req.json {
        let failing_json = bundle
            .failing_seq
            .map(|s| s.to_string())
            .unwrap_or_else(|| "null".to_owned());
        let trap_json = result
            .trap_message
            .as_deref()
            .map(|m| format!("\"{}\"", json_escape(m)))
            .unwrap_or_else(|| "null".to_owned());
        let incomplete_json = hr
            .incomplete_reason
            .as_deref()
            .map(|m| format!("\"{}\"", json_escape(m)))
            .unwrap_or_else(|| "null".to_owned());
        let bound_reason_json = result
            .bound
            .bound_reason
            .as_deref()
            .map(|m| format!("\"{}\"", json_escape(m)))
            .unwrap_or_else(|| "null".to_owned());
        println!(
            "{{\"format\":\"SLMOFF01\",\"scenario\":\"{}\",\"file\":\"{}\",\"bundle\":\"{}\",\"verdict\":\"{verdict}\",\"reproduced_failing_seq\":{},\"expected_failing_seq\":{failing_json},\"trap\":{trap_json},\"incomplete_reason\":{incomplete_json},\"live_writes\":{},\"live_reads\":{},\"denied_calls\":{},\"effects_replayed\":{},\"receipts_replayed\":{},\"checkpoints\":{},\"causal_links\":{},\"concurrent_pairs\":{},\"divergences\":{},\"native_interleavings_missing\":{},\"exhaustive\":{},\"coverage_claim\":\"{}\",\"bound\":{{\"max_executions\":{},\"max_depth\":{},\"max_steps_per_exec\":{},\"explored\":{},\"pruned_independent\":{},\"unfair_skipped\":{},\"hit_bound\":{},\"reason\":{bound_reason_json}}}}}",
            json_escape(&bundle.scenario),
            json_escape(req.file),
            json_escape(req.tape),
            result.reproduced_failing_seq,
            hr.live_writes,
            hr.live_reads,
            hr.denied_calls,
            hr.effects_replayed,
            hr.receipts_replayed,
            bundle.checkpoints.len(),
            result.causal.links.len(),
            result.causal.concurrent_pair_count,
            format_divergences_json(&hr.divergences),
            hr.native_interleavings_missing,
            result.exhaustive,
            json_escape(hr.coverage_claim),
            result.bound.max_executions,
            result.bound.max_depth,
            result.bound.max_steps_per_exec,
            result.bound.explored,
            result.bound.pruned_independent,
            result.bound.unfair_skipped,
            result.bound.hit_bound
        );
    } else {
        println!(
            "offline replay [{}] {}: verdict={verdict} (replayed {} effects, {} receipts, live_writes={}, denied={}, checkpoints={}, coverage={})",
            bundle.scenario,
            req.file,
            hr.effects_replayed,
            hr.receipts_replayed,
            hr.live_writes,
            hr.denied_calls,
            bundle.checkpoints.len(),
            hr.coverage_claim
        );
        if let Some(msg) = &result.trap_message {
            println!("  trap: {msg}");
        }
        if !hr.divergences.is_empty() {
            println!("  divergences: {}", hr.divergences.len());
        }
    }
    Ok(exit_code)
}

/// `slime replay <file> --tape <tape> [--tick N] [--init FN] [--step FN] [--params FN] [--json]`
pub fn cmd_replay(req: ReplayRequest<'_>) -> Result<i32, String> {
    if let Some(raw) = read_offline_bundle_if_magic(req.tape)? {
        return cmd_replay_offline_bundle(req, &raw);
    }
    let src = read_source(req.file)?;
    let mir = compile_verified_mir(req.file, &src)?;
    let spec = resolve_entry_spec(&mir, req.init_fn, req.step_fn, req.params_fn, false)?;
    let tape = load_tape(req.tape, &mir, &spec.input_ty)?;
    let initial = call_zero_arg(&mir, &spec.init_fn)?;
    let params = match &spec.params_fn {
        Some(n) => Some(call_zero_arg(&mir, n)?),
        None => None,
    };

    let (states, store) =
        run_prefix_with_checkpoints(&mir, &spec, initial, params.as_ref(), &tape)?;
    let target_tick = req.tick.unwrap_or(tape.len());
    if target_tick > tape.len() {
        return Err(format!(
            "--tick {target_tick} exceeds tape length {}",
            tape.len()
        ));
    }
    let st = &states[target_tick as usize];

    if req.json {
        println!(
            "{{\"file\":\"{}\",\"tape\":\"{}\",\"total_ticks\":{},\"tick\":{target_tick},\"checkpoints\":{},\"state\":{}}}",
            json_escape(req.file),
            json_escape(req.tape),
            tape.len(),
            store.len(),
            value_to_pretty_json(&mir, st)
        );
    } else {
        println!(
            "replayed {} over {} ({} ticks, {} checkpoints)",
            req.file,
            req.tape,
            tape.len(),
            store.len()
        );
        println!("  state[{target_tick}] = {}", format_world_human(&mir, st));
    }
    Ok(0)
}

/// `slime branch` / `slime compare` shared runner with write-trace divergence pinpointing.
pub fn cmd_branch_or_compare(req: BranchRequest<'_>, cmd_label: &str) -> Result<i32, String> {
    let BranchBundle {
        orig_mir,
        orig_spec,
        cand_mir,
        cand_spec,
        tape,
        base_states,
        cand_states,
        orig_params,
        cand_params,
    } = load_and_branch(&req)?;

    let observe_val = |spec: &EntrySpec, st: &Value| -> Result<Value, String> {
        match req.observe {
            None => Ok(st.clone()),
            Some(field) => struct_field_value(&spec.world_struct, st, field)
                .ok_or_else(|| format!("field `{field}` not found on `@world` struct `{}`", spec.world_struct.name)),
        }
    };

    let mut first_diff: Option<(u32, Value, Value)> = None;
    let mut diff_count = 0u32;
    for t in 0..=tape.len() {
        let lv = observe_val(&orig_spec, &base_states[t as usize])?;
        let rv = observe_val(&cand_spec, &cand_states[t as usize])?;
        if lv != rv {
            diff_count += 1;
            if first_diff.is_none() {
                first_diff = Some((t, lv, rv));
            }
        }
    }

    let mut left_writes = Vec::new();
    let mut right_writes = Vec::new();
    if let Some((dtick, _, _)) = first_diff {
        if dtick > 0 {
            let trans = dtick - 1;
            let inp = tape.inputs[trans as usize].clone();
            let mut lt = VecWriteTracer::default();
            let _ = run_one_step(
                &orig_mir,
                &orig_spec,
                base_states[trans as usize].clone(),
                inp.clone(),
                orig_params.as_ref(),
                trans,
                Some(&mut lt),
            )?;
            let mut rt = VecWriteTracer::default();
            let _ = run_one_step(
                &cand_mir,
                &cand_spec,
                cand_states[trans as usize].clone(),
                inp,
                cand_params.as_ref(),
                trans,
                Some(&mut rt),
            )?;
            left_writes = lt.events;
            right_writes = rt.events;
        }
    }

    let base_final = &base_states[tape.len() as usize];
    let cand_final = &cand_states[tape.len() as usize];
    if req.json {
        let diff_json = match &first_diff {
            Some((t, lv, rv)) => format!(
                "{{\"tick\":{t},\"transition_tick\":{},\"left\":{},\"right\":{},\"left_writes\":{},\"right_writes\":{}}}",
                t.saturating_sub(1),
                value_to_pretty_json(&orig_mir, lv),
                value_to_pretty_json(&cand_mir, rv),
                format_writes_json(&orig_mir, &left_writes),
                format_writes_json(&cand_mir, &right_writes)
            ),
            None => "null".to_owned(),
        };
        let obs_json = req
            .observe
            .map(|f| format!("\"{}\"", json_escape(f)))
            .unwrap_or_else(|| "null".to_owned());
        println!(
            "{{\"command\":\"{cmd_label}\",\"after_tick\":{},\"total_ticks\":{},\"observe\":{obs_json},\"diff_count\":{diff_count},\"first_diff\":{diff_json},\"baseline_final\":{},\"candidate_final\":{}}}",
            req.after_tick,
            tape.len(),
            value_to_pretty_json(&orig_mir, base_final),
            value_to_pretty_json(&cand_mir, cand_final)
        );
    } else {
        println!(
            "{cmd_label}: {} vs {} (after tick {}, {} ticks)",
            req.orig,
            req.candidate,
            req.after_tick,
            tape.len()
        );
        match &first_diff {
            None => println!("  No divergence detected across ticks 0..={}.", tape.len()),
            Some((t, lv, rv)) => {
                println!(
                    "  First divergence at tick {t} (transition {} -> {t}): {} vs {} ({diff_count} diverging ticks)",
                    t.saturating_sub(1),
                    format_simple_val(lv),
                    format_simple_val(rv)
                );
                if let Some(ev) = right_writes.last() {
                    println!(
                        "  Candidate write trace: {}{} = {} (was {:?}) at span {}..{}",
                        ev.local_name,
                        ev.field_path,
                        format_simple_val(&ev.new_value),
                        ev.old_value.as_ref().map(format_simple_val),
                        ev.span.start,
                        ev.span.end
                    );
                }
            }
        }
        println!("  baseline[{end}]  = {}", format_world_human(&orig_mir, base_final), end = tape.len());
        println!("  candidate[{end}] = {}", format_world_human(&cand_mir, cand_final), end = tape.len());
    }
    Ok(0)
}

/// `slime keep <orig> --tape <tape> --candidate <edited> --after <tick> --out <test_out.slime>`
pub fn cmd_keep(req: KeepRequest<'_>) -> Result<i32, String> {
    let breq = BranchRequest {
        orig: req.orig,
        candidate: req.candidate,
        tape: req.tape,
        after_tick: req.after_tick,
        init_fn: req.init_fn,
        step_fn: req.step_fn,
        params_fn: req.params_fn,
        candidate_params_fn: req.candidate_params_fn,
        observe: req.observe,
        json: false,
    };
    let BranchBundle {
        orig_mir,
        orig_spec,
        cand_mir,
        cand_spec,
        tape,
        base_states,
        cand_states,
        orig_params,
        cand_params,
    } = load_and_branch(&breq)?;

    let observe_val = |spec: &EntrySpec, st: &Value| -> Result<Value, String> {
        match req.observe {
            None => Ok(st.clone()),
            Some(field) => struct_field_value(&spec.world_struct, st, field)
                .ok_or_else(|| format!("field `{field}` not found on `@world` struct")),
        }
    };

    if tape.inputs.is_empty() {
        return Err("cannot run `slime keep` on an empty tape (0 input transitions)".to_owned());
    }
    let mut diff_tick = None;
    for t in 0..=tape.len() {
        if observe_val(&orig_spec, &base_states[t as usize])?
            != observe_val(&cand_spec, &cand_states[t as usize])?
        {
            diff_tick = Some(t);
            break;
        }
    }
    let dtick = diff_tick.unwrap_or(tape.len());
    let trans = dtick.saturating_sub(1);

    let branch_state_lit = format_slime_literal(&cand_mir, &cand_states[trans as usize])
        .ok_or_else(|| "cannot format branch state as Slime literal".to_owned())?;
    let input_lit = format_slime_literal(&cand_mir, &tape.inputs[trans as usize])
        .ok_or_else(|| "cannot format input event as Slime literal".to_owned())?;
    let cand_params_lit = match &cand_params {
        Some(p) => Some(
            format_slime_literal(&cand_mir, p)
                .ok_or_else(|| "cannot format candidate `@params` value as Slime literal".to_owned())?,
        ),
        None => None,
    };
    let _ = (&orig_mir, &orig_params);

    let cand_src = read_source(req.candidate)?;
    // Strip existing `test "..." { ... }` blocks from kept copy so only the regression test runs.
    let parsed = slime_syntax::parse(slime_diagnostics::FileId(0), &cand_src);
    let mut base_body = cand_src.clone();
    let mut cuts: Vec<(usize, usize)> = parsed
        .module
        .items
        .iter()
        .filter_map(|it| match &it.kind {
            slime_syntax::ast::ItemKind::Test(_) => Some((it.span.start as usize, it.span.end as usize)),
            _ => None,
        })
        .collect();
    cuts.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (s, e) in cuts {
        if s <= e && e <= base_body.len() {
            base_body.replace_range(s..e, "");
        }
    }

    let step_call = match &cand_params_lit {
        Some(pl) => {
            if cand_spec.is_mut_first {
                format!("{}(mut state, input, {pl})", cand_spec.step_fn)
            } else {
                format!("state = {}(state, input, {pl})", cand_spec.step_fn)
            }
        }
        None => {
            if cand_spec.is_mut_first {
                format!("{}(mut state, input)", cand_spec.step_fn)
            } else {
                format!("state = {}(state, input)", cand_spec.step_fn)
            }
        }
    };

    let assertion_stmt = match req.observe {
        Some(field) => {
            let expected = observe_val(&cand_spec, &cand_states[dtick as usize])?;
            let exp_lit = format_slime_literal(&cand_mir, &expected)
                .ok_or_else(|| "cannot format expected field value".to_owned())?;
            format!("    assert state.{field} == {exp_lit}\n")
        }
        None => {
            let mut lines = String::new();
            if let Value::Struct { fields, .. } = &cand_states[dtick as usize] {
                for (fd, fv) in cand_spec.world_struct.fields.iter().zip(fields.iter()) {
                    if let Some(lit) = format_slime_literal(&cand_mir, fv) {
                        let _ = writeln!(lines, "    assert state.{} == {lit}", fd.name);
                    }
                }
            }
            lines
        }
    };

    let test_file = format!(
        "// Generated by `slime keep` (branch after tick {}, divergence tick {dtick})\n\
         {base_body}\n\
         test \"regression: branch after tick {} matches expected tick {dtick}\" {{\n\
             let mut state = {branch_state_lit}\n\
             let input = {input_lit}\n\
             {step_call}\n\
         {assertion_stmt}}}\n",
        req.after_tick, req.after_tick
    );

    if let Some(parent) = Path::new(req.out).parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
        }
    }
    fs::write(req.out, test_file)
        .map_err(|e| format!("failed to write `{}`: {e}", req.out))?;
    println!("Kept regression test: {} (tick {} -> {dtick})", req.out, trans);
    Ok(0)
}
