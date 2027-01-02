//! Execute independent JIT tests in bounded batches. Only the caller publishes
//! stdout, diagnostics, verdicts and recordings, always in discovery order.
use crate::commands::{format_located_trap, TestCaps};
use slime_cranelift::{
    session::JitImage, ContentCodeCache, CraneliftError, JitOptions, LiveSession,
};
use slime_diagnostics::SourceMap;
use slime_mir::{FuncId, TrapCode};
use slime_replay::{clock::ClockTape, releases::ReleaseGuard};
use slime_vm::VmImage;
use std::{collections::BTreeMap, sync::Arc, time::Instant};

#[derive(Default)]
pub(crate) struct Outcome {
    pub stdout: String,
    pub cap_trace: Vec<crate::cap_providers::RecordedCapCall>,
    pub trap: Option<TrapCode>,
    pub message: Option<String>,
    pub ms: f64,
}

type Test = (String, String, FuncId);

pub(crate) struct Compiled {
    image: JitImage,
    entries: BTreeMap<FuncId, FuncId>,
}

/// Reusable prepared JIT suite keeping a live `LiveSession` and shared
/// `ContentCodeCache` across incremental test runs (e.g., `slime test --watch --backend jit`).
#[derive(Default)]
pub(crate) struct PreparedJitSuite {
    session: Option<LiveSession>,
    entries: BTreeMap<FuncId, FuncId>,
    roots: Vec<FuncId>,
    cache: Arc<ContentCodeCache>,
    opt_level: &'static str,
    verify_memory: bool,
}

impl PreparedJitSuite {
    /// Compiles on first use (or layout/root change), otherwise hot-swaps only
    /// changed reachable functions in place and snapshots an isolated `JitImage`.
    pub(crate) fn prepare_or_update(
        &mut self,
        mir: &slime_mir::Module,
        tests: &[Test],
        opts: JitOptions,
    ) -> Result<(Compiled, Vec<FuncId>), String> {
        let (selected, entries) = selected_module(mir, tests)?;
        let roots: Vec<FuncId> = entries.keys().copied().collect();
        let compatible = self.roots == roots
            && self.opt_level == opts.opt_level
            && self.verify_memory == opts.verify_memory
            && self
                .session
                .as_ref()
                .is_some_and(|s| s.can_swap_module(&selected));
        let rebuilt = if compatible {
            let session = self.session.as_mut().expect("checked session");
            match session.hot_swap_module_report(selected, || true) {
                Ok(Some(report)) => report.rebuilt_funcs,
                Ok(None) => Vec::new(),
                Err(err) => return Err(err.to_string()),
            }
        } else {
            let all_fids: Vec<FuncId> = selected.functions.iter().map(|f| f.id).collect();
            let session = LiveSession::new_with_cache(selected, opts.clone(), Arc::clone(&self.cache))
                .map_err(|e| e.to_string())?;
            self.opt_level = opts.opt_level;
            self.verify_memory = opts.verify_memory;
            self.roots = roots;
            self.entries = entries.clone();
            self.session = Some(session);
            all_fids
        };
        let image = self.session.as_ref().expect("installed session").snapshot_image();
        Ok((Compiled { image, entries }, rebuilt))
    }

    /// Explicitly drops cached session state so the next run compiles clean.
    #[allow(dead_code)]
    pub(crate) fn invalidate(&mut self) {
        self.session = None;
        self.entries.clear();
        self.roots.clear();
        self.cache.clear();
    }
}

// The package has already passed full verification. Keep the original module
// for recording, source locations and VM properties. Only JIT code generation
// uses dense IDs, and the reduced module is verified again by LiveSession.
fn selected_module(
    mir: &slime_mir::Module,
    tests: &[Test],
) -> Result<(slime_mir::Module, BTreeMap<FuncId, FuncId>), String> {
    let mut roots: Vec<_> = tests
        .iter()
        .filter(|(_, name, _)| !mir.forall_tests.contains_key(name))
        .map(|(_, _, id)| *id)
        .collect();
    roots.sort_unstable();
    roots.dedup();
    let (selected, _) = slime_mir::tree_shake(mir, &roots);
    if selected.entry_points.len() != roots.len() {
        return Err("missing JIT test entry after reachability analysis".into());
    }
    let mut entries = BTreeMap::new();
    for (source, &entry) in roots.into_iter().zip(&selected.entry_points) {
        if mir.functions[source.index()].name != selected.functions[entry.index()].name {
            return Err("mismatched JIT test entry after reachability analysis".into());
        }
        entries.insert(source, entry);
    }
    Ok((selected, entries))
}

#[allow(dead_code)]
pub(crate) fn compile(
    mir: &slime_mir::Module,
    tests: &[Test],
    opts: JitOptions,
) -> Result<Compiled, String> {
    let (selected, entries) = selected_module(mir, tests)?;
    let image = LiveSession::new(selected, opts)
        .map_err(|e| e.to_string())?
        .into_image();
    Ok(Compiled { image, entries })
}

pub(crate) fn fixture(mir: &slime_mir::Module, name: &str) -> Result<Option<ClockTape>, String> {
    let Some(text) = mir.provider_tests.get(name) else {
        return Ok(None);
    };
    if !mir.extern_fns.is_empty()
        || mir.contains_secrets
        || mir.functions.iter().any(|f| f.is_fast_math)
    {
        return Err(
            "clock fixture requires a secret-free, deterministic module without foreign calls"
                .into(),
        );
    }
    ClockTape::decode(text).map(Some)
}

fn execute(
    jit: &Result<Compiled, String>,
    vm: &VmImage,
    sources: &SourceMap,
    (_, name, id): &Test,
    allow_clock: bool,
) -> Result<Outcome, String> {
    let start = Instant::now();
    let mir = vm.module();
    let mut result = Outcome::default();
    let guard = match mir
        .release_tests
        .get(name)
        .map(|s| ReleaseGuard::decode(s))
        .transpose()
    {
        Ok(guard) => guard,
        Err(error) => {
            return Ok(Outcome {
                message: Some(error),
                ..result
            })
        }
    };
    let tape = fixture(mir, name)?;
    if tape
        .as_ref()
        .is_some_and(|t| t.task_ids().any(|id| id != 0))
    {
        return Err("JIT cannot replay VM child task identities".into());
    }
    let mut replay = tape.as_ref().map(|t| t.replay());
    let mut sandbox = TestCaps {
        replay: slime_replay::ReplayCapabilityProvider::from_image(vm),
        host: crate::cap_providers::HostCapabilities::test_providers(allow_clock),
    };
    let caps: &mut dyn slime_vm::CapabilityProvider = match &mut replay {
        Some(provider) => provider,
        None => &mut sandbox,
    };
    result.message = match jit.as_ref().map_err(Clone::clone).and_then(|compiled| {
        let entry = *compiled.entries.get(id).ok_or("missing JIT test entry")?;
        let session = compiled.image.instantiate().map_err(|e| e.to_string())?;
        Ok((session, entry))
    }) {
        Ok((mut session, entry)) => {
            if guard.is_some() {
                session.trace_collections();
            }
            let call = session.call(entry, Vec::new(), caps);
            result.stdout = session.take_stdout();
            match call {
                Ok(_) => guard
                    .as_ref()
                    .and_then(|g| g.check(session.collection_releases()).err()),
                Err(CraneliftError::Trap {
                    code,
                    message,
                    span,
                }) => {
                    result.trap = Some(code);
                    Some(format_located_trap(sources, span, code, &message))
                }
                Err(e) => Some(e.to_string()),
            }
        }
        Err(error) => Some(error),
    };
    if let Some(provider) = replay {
        result.message = provider.finish().err().or(result.message);
    }
    if result.message.is_some() {
        result.cap_trace.extend_from_slice(sandbox.host.recorded_calls());
    }
    result.ms = start.elapsed().as_secs_f64() * 1000.0;
    Ok(result)
}

pub(crate) fn batch(
    jit: &Result<Compiled, String>,
    vm: &VmImage,
    sources: &SourceMap,
    tests: &[Test],
    allow_clock: bool,
) -> Result<std::collections::VecDeque<Outcome>, String> {
    if let [test] = tests {
        return execute(jit, vm, sources, test, allow_clock).map(|result| [result].into());
    }
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(tests.len());
        for test in tests {
            let worker = std::thread::Builder::new()
                .stack_size(8 * 1024 * 1024)
                .spawn_scoped(scope, move || execute(jit, vm, sources, test, allow_clock))
                .map_err(|e| format!("cannot create JIT test worker: {e}"))?;
            handles.push(worker);
        }
        handles
            .into_iter()
            .map(|worker| worker.join().map_err(|_| "JIT test worker panicked")?)
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_retains_shared_dependencies_and_remaps_noncontiguous_roots() {
        let mut mir = slime_lower::compile_to_mir(
            "selection",
            r#"
fn unused() -> i32 { 5 }
fn shared(x: i32) -> i32 { x + 1 }
fn first() -> i32 { shared(1) }
fn skipped() -> i32 { unused() }
fn last() -> i32 { shared(2) }
"#,
        )
        .expect("compile reachability fixture");
        slime_lower::verify_mir(&mut mir).expect("verify complete module");
        let roots: Vec<_> = ["last", "first"]
            .into_iter()
            .map(|name| {
                let id = mir
                    .functions
                    .iter()
                    .find(|f| f.name == name)
                    .expect("resolve fixture function")
                    .id;
                (name.to_string(), name.to_string(), id)
            })
            .collect();
        let (mut selected, entries) = selected_module(&mir, &roots).expect("select test roots");
        slime_lower::verify_mir(&mut selected).expect("verify reachable module");
        assert_eq!(selected.functions.len(), 3);
        assert!(selected.functions.iter().any(|f| f.name == "shared"));
        for (_, name, id) in roots {
            assert_eq!(selected.functions[entries[&id].index()].name, name);
        }
    }

    #[test]
    fn prepared_jit_suite_rebuilds_only_changed_private_helper_and_supports_invalidate() {
        let build = |bonus: i32| {
            let mut mir = slime_lower::compile_to_mir(
                "prep_suite",
                &format!(
                    r#"
fn helper(x: i32) -> i32 {{ x + {bonus} }}
test "t1" {{ assert helper(2) == {expected} }}
test "t2" {{ assert 3 + 4 == 7 }}
"#,
                    expected = 2 + bonus
                ),
            )
            .expect("compile");
            slime_lower::verify_mir(&mut mir).expect("verify");
            let tests: Vec<_> = mir
                .functions
                .iter()
                .filter(|f| f.name.starts_with("__test_"))
                .map(|f| (f.name.clone(), f.name.clone(), f.id))
                .collect();
            (mir, tests)
        };
        let mut suite = PreparedJitSuite::default();
        let (m0, t0) = build(10);
        let (_, rebuilt0) = suite
            .prepare_or_update(&m0, &t0, JitOptions::default())
            .expect("cold compile");
        assert!(rebuilt0.len() >= 3);
        let (m1, t1) = build(10);
        let (_, rebuilt1) = suite
            .prepare_or_update(&m1, &t1, JitOptions::default())
            .expect("unchanged update");
        assert!(rebuilt1.is_empty());
        let (m2, t2) = build(25);
        let (_, rebuilt2) = suite
            .prepare_or_update(&m2, &t2, JitOptions::default())
            .expect("edited update");
        assert!(rebuilt2.len() <= 2, "expected only edited funcs rebuilt: {rebuilt2:?}");
        suite.invalidate();
        let (_, rebuilt3) = suite
            .prepare_or_update(&m2, &t2, JitOptions::default())
            .expect("post-invalidate compile");
        assert_eq!(rebuilt3.len(), rebuilt0.len());
    }
}
