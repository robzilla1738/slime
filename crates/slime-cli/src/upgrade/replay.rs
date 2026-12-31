//! Compare isolated executions of the exact verified graphs used for the diff.
use super::history::{self, Playback, Record};
use slime_mir::Type;
use slime_pkg::{CompiledPackage, ContractChange};
use slime_replay::mini_json::Json;
use slime_vm::{Value, VmImage};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Default)]
pub(super) struct Checks {
    history: BTreeMap<String, Vec<Record>>,
    covered: BTreeSet<String>,
    groups: Vec<Json>,
    recordings: usize,
    tests: usize,
}

struct Observation {
    value: Value,
    stdout: String,
    peak: u64,
    steps: u64,
}

fn accepts(ty: &Type, value: &Value) -> bool {
    matches!(
        (ty, value),
        (Type::Unit, Value::Unit)
            | (Type::Bool, Value::Bool(_))
            | (Type::I32, Value::I32(_))
            | (Type::I64, Value::I64(_))
            | (Type::U32, Value::U32(_))
            | (Type::U64, Value::U64(_))
            | (Type::F32, Value::F32(_))
            | (Type::F64, Value::F64(_))
    )
}

fn run(image: &VmImage<'_>, case: &Record) -> Result<Observation, String> {
    let f = image
        .module()
        .func_by_name(&case.function)
        .ok_or("missing function")?;
    if f.param_count != case.args.len()
        || !f
            .param_locals()
            .iter()
            .zip(&case.args)
            .all(|(p, v)| accepts(&p.ty, v))
        || !accepts(&f.ret_ty, &case.expect)
        || case.wanted.as_ref().is_some_and(|v| !accepts(&f.ret_ty, v))
    {
        return Err("recorded signature mismatch".into());
    }
    let mut vm = image.instantiate();
    vm.set_max_memory_bytes(256 * 1024 * 1024);
    let mut caps = Playback {
        calls: &case.calls,
        missing: None,
    };
    let releases = image
        .module()
        .release_tests
        .get(&case.function)
        .map(|text| slime_replay::releases::ReleaseGuard::decode(text))
        .transpose()?;
    if releases.is_some() {
        vm.trace_collections();
    }
    let result = if let Some(clock) = crate::jit_tests::fixture(image.module(), &case.function)? {
        let mut provider = clock.replay();
        let result = vm.call(f.id, case.args.clone(), &mut provider, None);
        provider.finish()?;
        result
    } else {
        vm.call(f.id, case.args.clone(), &mut caps, None)
    };
    if let Some(call) = caps.missing {
        return Err(format!("unrecorded input {call}"));
    }
    let value = result.map_err(|e| match e {
        slime_vm::VmError::Trap { code, .. } => format!("trap {code:?}"),
        slime_vm::VmError::Runtime(_) => "runtime error".to_owned(),
    })?;
    if !caps.calls.is_empty() {
        return Err("unused recorded inputs".into());
    }
    if let Some(guard) = releases {
        guard.check(vm.collection_releases())?;
    }
    Ok(Observation {
        value,
        stdout: vm.take_stdout(),
        peak: vm.memory_budget_stats().peak_bytes,
        steps: vm.steps,
    })
}

#[derive(Default)]
struct Group {
    count: usize,
    first: String,
}

type Groups = BTreeMap<(String, String, bool), Group>;

fn compare(
    old: &VmImage<'_>,
    new: &VmImage<'_>,
    cases: &[Record],
    is_test: bool,
) -> Result<Groups, String> {
    let mut groups = Groups::new();
    for case in cases {
        let a = run(old, case).map_err(|e| format!("baseline {}: {e}", case.id))?;
        if !a.value.bit_eq(&case.expect)
            || (!is_test && a.stdout != case.stdout)
            || case.max_peak.is_some_and(|n| a.peak > n)
            || case.max_steps.is_some_and(|n| a.steps > n)
        {
            return Err(format!("baseline disagrees with recording {}", case.id));
        }
        let mut note = |reason: String, wanted: bool| {
            let group = groups
                .entry((case.function.clone(), reason, wanted))
                .or_default();
            if group.count == 0 {
                group.first.clone_from(&case.id);
            }
            group.count += 1;
        };
        let b = match run(new, case) {
            Ok(b) => b,
            Err(msg) => {
                note(msg, false);
                continue;
            }
        };
        if !a.value.bit_eq(&b.value) || case.wanted.as_ref().is_some_and(|v| !b.value.bit_eq(v)) {
            note(
                "result".into(),
                case.wanted.as_ref().is_some_and(|v| v.bit_eq(&b.value)),
            );
        }
        if a.stdout != b.stdout {
            note("stdout".into(), false);
        }
        if b.peak > a.peak {
            note(format!("peak memory {} -> {} bytes", a.peak, b.peak), false);
        }
        if case.max_steps.is_some_and(|n| b.steps > n) {
            note(format!("step budget exceeded ({})", b.steps), false);
        }
    }
    Ok(groups)
}

impl Checks {
    pub fn new(file: Option<&Path>) -> Result<Self, String> {
        Ok(Self {
            history: file.map(history::load).transpose()?.unwrap_or_default(),
            ..Self::default()
        })
    }

    pub fn check(
        &mut self,
        old: &CompiledPackage,
        new: &CompiledPackage,
        dependency: &str,
        applying: bool,
    ) -> Result<Vec<ContractChange>, String> {
        let name = &old.graph.root_name;
        let target = old.graph.target;
        // A platform-specific body or target dependency may change only one
        // graph. Recheck each common target, counting unique saved runs once.
        let records = self.history.get(name).map_or(&[][..], Vec::as_slice);
        if self.covered.insert(name.clone()) {
            self.recordings += records.len();
        }
        let mut tests = vec![];
        if name != dependency {
            for f in old
                .mir
                .functions
                .iter()
                .filter(|f| f.name.starts_with("__test_"))
            {
                // Concrete invocations in the history run below with the recorded
                // arguments and inputs, including for quantified tests.
                if records.iter().any(|r| r.function == f.name) {
                    continue;
                }
                if old.mir.forall_tests.contains_key(&f.name) {
                    return Err(format!(
                        "{name}: property test {} requires a concrete recording",
                        f.name
                    ));
                }
                tests.push(Record {
                    id: f.name.clone(),
                    function: f.name.clone(),
                    args: vec![],
                    expect: Value::Unit,
                    wanted: None,
                    stdout: String::new(),
                    calls: vec![],
                    max_steps: None,
                    max_peak: None,
                });
            }
            if applying && records.is_empty() && tests.is_empty() {
                return Err(format!(
                    "{name}: supply a downstream test or recording before applying"
                ));
            }
        }
        if records.is_empty() && tests.is_empty() {
            return Ok(vec![]);
        }
        for m in [&old.mir, &new.mir] {
            if m.contains_secrets
                || !m.extern_fns.is_empty()
                || m.functions.iter().any(|f| f.is_fast_math)
            {
                return Err(format!("{name}: offline upgrade replay requires deterministic modules without secrets or foreign calls"));
            }
        }
        let old = VmImage::new(&old.mir);
        let new = VmImage::new(&new.mir);
        let mut groups = compare(&old, &new, &tests, true)?;
        let jobs = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(8);
        let chunk = records.len().div_ceil(jobs).max(1);
        std::thread::scope(|scope| -> Result<(), String> {
            let mut workers = Vec::new();
            for cases in records.chunks(chunk) {
                let task = || compare(&old, &new, cases, false);
                workers.push(
                    std::thread::Builder::new()
                        .spawn_scoped(scope, task)
                        .map_err(|e| e.to_string())?,
                );
            }
            for worker in workers {
                for (key, group) in worker.join().map_err(|_| "history worker failed")?? {
                    groups
                        .entry(key)
                        .and_modify(|g| g.count += group.count)
                        .or_insert(group);
                }
            }
            Ok(())
        })?;
        self.tests += tests.len();
        let mut changes = Vec::new();
        for ((function, reason, wanted), group) in groups {
            let item = format!("{name}.{function}");
            self.groups.push(Json::obj([
                ("function", Json::s(&item)),
                ("target", Json::s(target.as_str())),
                ("cause", Json::s(&reason)),
                ("wanted", Json::Bool(wanted)),
                ("count", Json::Uint(group.count as u64)),
                ("first_id", Json::s(&group.first)),
            ]));
            changes.push(ContractChange {
                target,
                item,
                aspect: "replay",
                breaking: !wanted,
                before: Some("recorded".into()),
                after: Some(format!(
                    "{reason} ({} cases, first {})",
                    group.count, group.first
                )),
            });
        }
        Ok(changes)
    }

    pub fn finish(self) -> Result<Json, String> {
        if let Some(package) = self
            .history
            .keys()
            .find(|name| !self.covered.contains(*name))
        {
            return Err(format!("unmatched recordings for {package}"));
        }
        Ok(Json::obj([
            ("tests", Json::Uint(self.tests as u64)),
            ("recordings", Json::Uint(self.recordings as u64)),
            ("groups", Json::Arr(self.groups)),
        ]))
    }
}
