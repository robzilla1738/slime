//! Offline invocation records. Each input, result and capability reply is
//! explicitly typed. Nothing a record asks for is resolved on the live host.
use slime_mir::{TrapCode, Type};
use slime_replay::mini_json::{parse, Json};
use slime_vm::{CapabilityProvider, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader};
use std::path::Path;

#[derive(Debug)]
pub(super) struct Record {
    pub id: String,
    pub function: String,
    pub args: Vec<Value>,
    pub expect: Value,
    pub wanted: Option<Value>,
    pub stdout: String,
    pub calls: Vec<Call>,
    pub max_steps: Option<u64>,
    pub max_peak: Option<u64>,
}

#[derive(Debug)]
pub(super) struct Call {
    task: u32,
    capability: String,
    method: String,
    args: Vec<Value>,
    result: Value,
}

pub(super) struct Playback<'a> {
    pub calls: &'a [Call],
    pub missing: Option<String>,
}

impl CapabilityProvider for Playback<'_> {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        self.call_in_task(0, cap, method, args)
    }

    fn call_in_task(
        &mut self,
        task: u32,
        cap: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, TrapCode> {
        if let Some((next, rest)) = self.calls.split_first() {
            if next.task == task
                && next.capability == cap
                && next.method == method
                && next.args.len() == args.len()
                && next.args.iter().zip(args).all(|(a, b)| a.bit_eq(b))
            {
                self.calls = rest;
                return Ok(next.result.clone());
            }
        }
        self.missing = Some(format!("{cap}.{method} in task {task}"));
        Err(TrapCode::MissingCapability)
    }
}

fn keys(value: &Json, allowed: &[&str]) -> Result<(), String> {
    for k in value.as_obj().ok_or("expected an object")?.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("unknown recording field {k}"));
        }
    }
    Ok(())
}

fn name(value: &Json, key: &str) -> Result<String, String> {
    value
        .get(key)
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .ok_or_else(|| format!("missing or invalid {key}"))
}

fn scalar(value: &Json) -> Result<Value, String> {
    let s = value.as_str().ok_or("expected typed scalar")?;
    if s == "unit" {
        return Ok(Value::Unit);
    }
    if !s.contains(':') {
        return Err("expected type:value".into());
    }
    crate::commands::parse_typed_arg(s, &Type::I32)
}

fn args(value: &Json) -> Result<Vec<Value>, String> {
    value
        .get("args")
        .and_then(Json::as_arr)
        .ok_or("expected args array")?
        .iter()
        .map(scalar)
        .collect()
}

fn record(value: Json) -> Result<(String, Record), String> {
    keys(
        &value,
        &[
            "id",
            "package",
            "function",
            "args",
            "expect",
            "wanted",
            "stdout",
            "calls",
            "max_steps",
            "max_peak_bytes",
        ],
    )?;
    let mut calls = vec![];
    if let Some(list) = value.get("calls") {
        for call in list.as_arr().ok_or("expected calls array")? {
            keys(call, &["cap", "method", "args", "result", "task"])?;
            calls.push(Call {
                task: call
                    .get("task")
                    .map(|v| {
                        v.as_u64()
                            .and_then(|n| u32::try_from(n).ok())
                            .ok_or("invalid task id")
                    })
                    .transpose()?
                    .unwrap_or(0),
                capability: name(call, "cap")?,
                method: name(call, "method")?,
                args: args(call)?,
                result: scalar(call.get("result").ok_or("missing result")?)?,
            });
        }
    }
    let budget = |key| {
        value
            .get(key)
            .map(|v| v.as_u64().ok_or_else(|| format!("invalid {key}")))
            .transpose()
    };
    Ok((
        name(&value, "package")?,
        Record {
            id: name(&value, "id")?,
            function: name(&value, "function")?,
            args: args(&value)?,
            expect: scalar(value.get("expect").ok_or("missing expected result")?)?,
            wanted: value.get("wanted").map(scalar).transpose()?,
            stdout: value
                .get("stdout")
                .map(|v| v.as_str().ok_or("expected recorded stdout"))
                .transpose()?
                .unwrap_or("")
                .to_owned(),
            calls,
            max_steps: budget("max_steps")?,
            max_peak: budget("max_peak_bytes")?,
        },
    ))
}

pub(super) fn load(path: &Path) -> Result<BTreeMap<String, Vec<Record>>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut ids = BTreeSet::new();
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for (i, line) in BufReader::new(file).lines().enumerate() {
        let (package, case) = line
            .map_err(|e| e.to_string())
            .and_then(|s| parse(&s))
            .and_then(record)
            .map_err(|e| format!("{}:{}: {e}", path.display(), i + 1))?;
        if !ids.insert(case.id.clone()) {
            return Err(format!("duplicate replay id {}", case.id));
        }
        groups.entry(package).or_default().push(case);
    }
    if groups.is_empty() {
        return Err("empty upgrade history".into());
    }
    Ok(groups)
}
