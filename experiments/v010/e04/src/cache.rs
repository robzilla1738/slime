//! Prototype per-function check cache for the E04 experiment.
//!
//! The prototype deliberately uses only the public front-end crates
//! (`slime-syntax`, `slime-hir`, `slime-check`). It keeps one resident parse,
//! HIR, checked result and signature cache for a single file. On a body edit
//! it reparses the edited declaration range, incrementally relowers it, and
//! asks `check_module_same_bindings_owned` to recheck only the changed
//! definitions while reusing the cached result of every other function. A
//! signature edit additionally rechecks transitive callers using a call graph
//! captured when the cache was built. Any shape the incremental path cannot
//! prove falls back to a full parse/lower/check.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::time::Instant;

use slime_check::{
    build_sig_cache, check_module_for_target, check_module_same_bindings_owned,
    check_module_tracking_calls, CheckResult, CheckSigCache, DirectCalls, OwnedCheckOutcome,
    PointerWidth,
};
use slime_diagnostics::FileId;
use slime_hir::{lower_module_for_target, relower_module, DefId, HirBlock, HirModule, ModuleId};
use slime_syntax::{ast, parse_with_edition, reparse_module_range, Edition};

/// Timings for one incremental update, in microseconds.
#[derive(Clone, Copy, Debug, Default)]
pub struct EditTimings {
    /// Time spent in the incremental parser.
    pub reparse_us: u64,
    /// Time spent in incremental HIR lowering.
    pub relower_us: u64,
    /// Time spent in the incremental checker and its merge.
    pub check_us: u64,
    /// Whole `Cache::apply` call.
    pub total_us: u64,
}

/// Result of applying one edit to a resident cache.
#[derive(Clone, Debug)]
pub struct ApplyOutcome {
    /// Stage and total timings.
    pub timings: EditTimings,
    /// `None` for the incremental path, otherwise why the prototype fell back.
    pub fallback: Option<&'static str>,
    /// Number of definitions re-lowered in this edit.
    pub changed_defs: usize,
    /// Number of definitions rechecked in this edit.
    pub rechecked_defs: usize,
    /// Number of definitions whose cached results were retained.
    pub reused_defs: usize,
    /// Number of diagnostics in the resulting answer.
    pub diagnostics: usize,
}

/// Cold build timings, in microseconds.
#[derive(Clone, Copy, Debug, Default)]
pub struct ColdTimings {
    /// Cold parse.
    pub parse_us: u64,
    /// Cold HIR lowering.
    pub lower_us: u64,
    /// Cold type/ownership check.
    pub check_us: u64,
    /// Building the signature cache used by the incremental checker.
    pub sig_cache_us: u64,
    /// Building the cold call graph from tracked direct calls.
    pub call_graph_us: u64,
    /// Whole cold build.
    pub total_us: u64,
}

/// Resident checked-file cache.
pub struct EditCache {
    file: FileId,
    edition: Edition,
    width: PointerWidth,
    simulate_cached_facts: bool,
    state: Option<State>,
}

struct State {
    text: String,
    syntax: ast::Module,
    hir: HirModule,
    check: CheckResult,
    sig_cache: Option<CheckSigCache>,
    sig_fps: HashMap<DefId, u64>,
    callers: HashMap<DefId, BTreeSet<DefId>>,
    needs_full_rebuild: bool,
}

struct OwnerSpans {
    spans: Vec<(u32, u32, DefId)>,
}

impl OwnerSpans {
    fn new(hir: &HirModule) -> Self {
        let mut spans: Vec<(u32, u32, DefId)> = Vec::with_capacity(hir.fns.len() + hir.tests.len());
        for f in hir.fns.values() {
            spans.push((f.span.start, f.span.end, f.def_id));
        }
        for t in &hir.tests {
            spans.push((t.span.start, t.span.end, t.def_id));
        }
        spans.sort_unstable_by_key(|&(start, _, _)| start);
        Self { spans }
    }

    fn owner_of(&self, span: slime_diagnostics::Span) -> Option<DefId> {
        let pos = self
            .spans
            .partition_point(|&(start, _, _)| start <= span.start);
        let (start, end, id) = *self.spans.get(pos.checked_sub(1)?)?;
        (span.start >= start && span.end <= end).then_some(id)
    }
}

fn fn_signature_fp(f: &slime_hir::HirFn) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    format!(
        "{:?}",
        (
            &f.name,
            f.vis,
            &f.attrs,
            &f.generics,
            f.impl_generics_count,
            &f.params,
            &f.ret,
            &f.return_from,
            &f.needs,
            f.owner,
            f.trait_id,
            f.builtin_owner,
        )
    )
    .hash(&mut hasher);
    hasher.finish()
}

fn test_signature_fp(t: &slime_hir::HirTest) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    format!("{:?}", (&t.name, &t.params, &t.needs, &t.replay)).hash(&mut hasher);
    hasher.finish()
}

fn def_signature_fp(hir: &HirModule, id: DefId) -> Option<u64> {
    if let Some(f) = hir.fns.get(&id) {
        return Some(fn_signature_fp(f));
    }
    hir.tests
        .iter()
        .find(|t| t.def_id == id)
        .map(test_signature_fp)
}

fn collect_sig_fps(hir: &HirModule) -> HashMap<DefId, u64> {
    let mut fps = HashMap::with_capacity(hir.fns.len() + hir.tests.len());
    for f in hir.fns.values() {
        fps.insert(f.def_id, fn_signature_fp(f));
    }
    for t in &hir.tests {
        fps.insert(t.def_id, test_signature_fp(t));
    }
    fps
}

fn cold_build(
    file: FileId,
    edition: Edition,
    width: PointerWidth,
    text: String,
) -> Result<(State, ColdTimings), String> {
    let start = Instant::now();
    let parse_start = Instant::now();
    let parsed = parse_with_edition(file, &text, edition);
    let parse_us = parse_start.elapsed().as_micros() as u64;
    if parsed.diagnostics.has_errors() {
        return Err(format!(
            "cold parse failed: {} diagnostic(s)",
            parsed.diagnostics.len()
        ));
    }
    let lower_start = Instant::now();
    let hir = lower_module_for_target(ModuleId(file.0), &parsed.module, width);
    let lower_us = lower_start.elapsed().as_micros() as u64;
    if hir.diagnostics.has_errors() {
        return Err(format!(
            "cold lowering failed: {} diagnostic(s)",
            hir.diagnostics.len()
        ));
    }
    let check_start = Instant::now();
    let mut calls = DirectCalls::default();
    let check = check_module_tracking_calls(&hir, width, edition, None, false, Some(&mut calls));
    let check_us = check_start.elapsed().as_micros() as u64;
    let sig_start = Instant::now();
    let sig_cache = Some(build_sig_cache(&hir, width));
    let sig_cache_us = sig_start.elapsed().as_micros() as u64;
    let graph_start = Instant::now();
    let owners = OwnerSpans::new(&hir);
    let mut callers: HashMap<DefId, BTreeSet<DefId>> = HashMap::new();
    for (callee, spans) in calls.into_sites() {
        for span in spans {
            if let Some(caller) = owners.owner_of(span) {
                callers.entry(callee).or_default().insert(caller);
            }
        }
    }
    let call_graph_us = graph_start.elapsed().as_micros() as u64;
    let sig_fps = collect_sig_fps(&hir);
    let timings = ColdTimings {
        parse_us,
        lower_us,
        check_us,
        sig_cache_us,
        call_graph_us,
        total_us: start.elapsed().as_micros() as u64,
    };
    Ok((
        State {
            text,
            syntax: parsed.module,
            hir,
            check,
            sig_cache,
            sig_fps,
            callers,
            needs_full_rebuild: false,
        },
        timings,
    ))
}

impl EditCache {
    /// Build a cold cache and check result for `text`.
    pub fn load(
        file: FileId,
        edition: Edition,
        width: PointerWidth,
        text: String,
    ) -> Result<(Self, ColdTimings), String> {
        let (state, timings) = cold_build(file, edition, width, text)?;
        Ok((
            Self {
                file,
                edition,
                width,
                simulate_cached_facts: false,
                state: Some(state),
            },
            timings,
        ))
    }

    /// Toggle the experiment's cached-facts simulation. When on, unchanged
    /// function bodies are hidden while the checker's module-wide capability
    /// scan runs, and restored before the next edit. Valid only for modules
    /// whose cached capability facts are all empty; the differential trial
    /// still compares every answer with a clean check.
    pub fn set_simulate_cached_facts(&mut self, flag: bool) {
        self.simulate_cached_facts = flag;
    }

    /// The current checked result.
    pub fn check(&self) -> &CheckResult {
        &self.state.as_ref().expect("cache populated").check
    }

    /// Number of definitions in the resident HIR.
    pub fn definition_count(&self) -> usize {
        let state = self.state.as_ref().expect("cache populated");
        state.hir.fns.len() + state.hir.tests.len()
    }

    fn rebuild(&mut self, text: String, reason: &'static str) -> ApplyOutcome {
        let start = Instant::now();
        let old = self.state.take();
        let old_rechecked = old
            .as_ref()
            .map_or(0, |s| s.hir.fns.len() + s.hir.tests.len());
        match cold_build(self.file, self.edition, self.width, text) {
            Ok((state, _)) => {
                self.state = Some(state);
                ApplyOutcome {
                    timings: EditTimings {
                        total_us: start.elapsed().as_micros() as u64,
                        ..Default::default()
                    },
                    fallback: Some(reason),
                    changed_defs: 0,
                    rechecked_defs: old_rechecked,
                    reused_defs: 0,
                    diagnostics: self.check().diagnostics.len(),
                }
            }
            Err(message) => {
                // The experiment's edit families never make a cold parse fail.
                panic!("full rebuild failed: {message}");
            }
        }
    }

    /// Apply an edited source text and return the answer cost and provenance.
    pub fn apply(&mut self, new_text: &str) -> ApplyOutcome {
        let start = Instant::now();
        let state = self.state.take().expect("cache populated");
        if state.text == new_text {
            let diagnostics = state.check.diagnostics.len();
            let reused = state.hir.fns.len() + state.hir.tests.len();
            self.state = Some(state);
            return ApplyOutcome {
                timings: EditTimings {
                    total_us: start.elapsed().as_micros() as u64,
                    ..Default::default()
                },
                fallback: None,
                changed_defs: 0,
                rechecked_defs: 0,
                reused_defs: reused,
                diagnostics,
            };
        }
        if state.needs_full_rebuild {
            self.state = Some(state);
            return self.rebuild(new_text.to_owned(), "recovery");
        }

        let State {
            text,
            mut syntax,
            hir: old_hir,
            check: old_check,
            mut sig_cache,
            sig_fps,
            callers,
            needs_full_rebuild: _,
        } = state;

        let reparse_start = Instant::now();
        let edit = reparse_module_range(&mut syntax, &text, new_text);
        let reparse_us = reparse_start.elapsed().as_micros() as u64;
        let Some(edit) = edit else {
            return self.rebuild_outcome(new_text, "reparse_fallback", start, reparse_us, 0);
        };
        drop(text);

        let relower_start = Instant::now();
        let lowered = relower_module(old_hir, &syntax, edit, self.width);
        let relower_us = relower_start.elapsed().as_micros() as u64;
        let Ok((new_hir, summary)) = lowered else {
            return self.rebuild_outcome(
                new_text,
                "relower_fallback",
                start,
                reparse_us,
                relower_us,
            );
        };
        if !summary.same_bindings {
            return self.rebuild_outcome(
                new_text,
                "bindings_changed",
                start,
                reparse_us,
                relower_us,
            );
        }

        let changed_defs = summary.changed_defs.clone();
        let mut changed_sigs = false;
        let mut new_sig_fps = sig_fps;
        for &id in &changed_defs {
            let fp = def_signature_fp(&new_hir, id);
            if let Some(fp) = fp {
                if new_sig_fps.get(&id).copied() != Some(fp) {
                    changed_sigs = true;
                    new_sig_fps.insert(id, fp);
                }
            }
        }

        let mut rechecked: BTreeSet<DefId> = changed_defs.iter().copied().collect();
        if changed_sigs {
            let mut queue: VecDeque<DefId> = changed_defs.iter().copied().collect();
            while let Some(callee) = queue.pop_front() {
                if let Some(callers) = callers.get(&callee) {
                    for &caller in callers {
                        if rechecked.insert(caller) {
                            queue.push_back(caller);
                        }
                    }
                }
            }
        }
        let rechecked_ids: Vec<DefId> = rechecked.iter().copied().collect();
        let reusable: Vec<_> = summary
            .unchanged_ranges
            .iter()
            .filter(|(id, _, _)| !rechecked.contains(id))
            .cloned()
            .collect();
        let old_rechecked_ranges: Vec<(u32, u32)> = if summary.hir_delta == 0
            && rechecked_ids.len() == summary.replaced_ranges.len()
            && summary
                .replaced_ranges
                .iter()
                .all(|(_, old, new)| old == new)
        {
            summary
                .replaced_ranges
                .iter()
                .map(|(_, old, _)| (old.start, old.end))
                .collect()
        } else {
            Vec::new()
        };

        let check_start = Instant::now();
        let caps_empty = old_check.inferred_caps.values().all(|caps| caps.is_empty())
            && !new_hir.has_shader_operations
            && !new_hir
                .fns
                .values()
                .any(|f| f.attrs.gpu_stage.is_some() || f.attrs.is_cpu_gpu);
        let mut new_hir = new_hir;
        let mut detached: Vec<(DefId, HirBlock)> = Vec::new();
        if self.simulate_cached_facts && caps_empty {
            for f in new_hir.fns.values_mut() {
                if !rechecked.contains(&f.def_id) {
                    if let Some(body) = f.body.take() {
                        detached.push((f.def_id, body));
                    }
                }
            }
        }
        let outcome = match sig_cache.as_mut() {
            Some(cache) => check_module_same_bindings_owned(
                &new_hir,
                old_check,
                cache,
                &changed_defs,
                &rechecked_ids,
                changed_sigs,
                &reusable,
                &old_rechecked_ranges,
                summary.hir_delta,
            ),
            None => OwnedCheckOutcome::Fallback(old_check),
        };
        for (id, body) in detached {
            if let Some(f) = new_hir.fns.get_mut(&id) {
                f.body = Some(body);
            }
        }
        let check_us = check_start.elapsed().as_micros() as u64;

        let (new_check, fallback) = match outcome {
            OwnedCheckOutcome::Clean(check) => (check, None),
            OwnedCheckOutcome::WithErrors { current, .. } => (current, None),
            OwnedCheckOutcome::Fallback(_previous) => {
                let full_start = Instant::now();
                let check = check_module_for_target(&new_hir, self.width);
                let full_us = full_start.elapsed().as_micros() as u64;
                sig_cache = Some(build_sig_cache(&new_hir, self.width));
                let _ = full_us;
                (check, Some("check_fallback"))
            }
        };
        let diagnostics = new_check.diagnostics.len();
        let has_errors = new_check.diagnostics.has_errors();
        self.state = Some(State {
            text: new_text.to_owned(),
            syntax,
            hir: new_hir,
            check: new_check,
            sig_cache,
            sig_fps: new_sig_fps,
            callers,
            needs_full_rebuild: has_errors,
        });
        ApplyOutcome {
            timings: EditTimings {
                reparse_us,
                relower_us,
                check_us,
                total_us: start.elapsed().as_micros() as u64,
            },
            fallback,
            changed_defs: changed_defs.len(),
            rechecked_defs: rechecked_ids.len(),
            reused_defs: reusable.len(),
            diagnostics,
        }
    }

    fn rebuild_outcome(
        &mut self,
        new_text: &str,
        reason: &'static str,
        start: Instant,
        reparse_us: u64,
        relower_us: u64,
    ) -> ApplyOutcome {
        let mut outcome = self.rebuild(new_text.to_owned(), reason);
        outcome.timings.reparse_us = reparse_us;
        outcome.timings.relower_us = relower_us;
        outcome.timings.total_us = start.elapsed().as_micros() as u64;
        outcome
    }
}

/// Run an independent clean check (parse -> lower -> check) over `text`.
pub fn clean_check(file: FileId, edition: Edition, width: PointerWidth, text: &str) -> CheckResult {
    let parsed = parse_with_edition(file, text, edition);
    if parsed.diagnostics.has_errors() {
        return CheckResult {
            embed_requests: Default::default(),
            pointer_width: width,
            expr_types: Default::default(),
            shader_only: Default::default(),
            call_type_args: Default::default(),
            inferred_caps: Default::default(),
            transfers: Default::default(),
            call_trait_ids: Default::default(),
            diagnostics: parsed.diagnostics,
            gpu_dispatches: Vec::new(),
            coerced_string_literals: None,
            coerced_vec_literals: None,
            try_from_impls: None,
            extern_lends: None,
        };
    }
    let hir = lower_module_for_target(ModuleId(file.0), &parsed.module, width);
    if hir.diagnostics.has_errors() {
        let mut result = check_module_for_target(&hir, width);
        result.diagnostics.extend(hir.diagnostics);
        return result;
    }
    check_module_for_target(&hir, width)
}

/// Compare two check results over every field the checker publishes.
pub fn compare_checks(incremental: &CheckResult, clean: &CheckResult) -> Result<(), String> {
    if incremental.pointer_width != clean.pointer_width {
        return Err("pointer_width differs".into());
    }
    if incremental.diagnostics != clean.diagnostics {
        return Err(format!(
            "diagnostics differ: incremental {:?} vs clean {:?}",
            incremental.diagnostics.as_slice(),
            clean.diagnostics.as_slice()
        ));
    }
    if incremental.expr_types != clean.expr_types {
        let mut diff = None;
        for (id, ty) in &incremental.expr_types {
            if clean.expr_types.get(id) != Some(ty) {
                diff = Some(format!(
                    "expr_types[{id:?}] incremental={ty:?} clean={:?}",
                    clean.expr_types.get(id)
                ));
                break;
            }
        }
        if diff.is_none() {
            for (id, ty) in &clean.expr_types {
                if !incremental.expr_types.contains_key(id) {
                    diff = Some(format!("expr_types[{id:?}] missing; clean={ty:?}"));
                    break;
                }
            }
        }
        return Err(format!(
            "expr_types differ (incremental {}, clean {}): {}",
            incremental.expr_types.len(),
            clean.expr_types.len(),
            diff.unwrap_or_else(|| "unknown".into())
        ));
    }
    if incremental.call_type_args != clean.call_type_args {
        return Err("call_type_args differ".into());
    }
    if incremental.call_trait_ids != clean.call_trait_ids {
        return Err("call_trait_ids differ".into());
    }
    if incremental.inferred_caps != clean.inferred_caps {
        return Err("inferred_caps differ".into());
    }
    if incremental.shader_only != clean.shader_only {
        return Err("shader_only differs".into());
    }
    if incremental.gpu_dispatches != clean.gpu_dispatches {
        return Err("gpu_dispatches differ".into());
    }
    if incremental.embed_requests != clean.embed_requests {
        return Err("embed_requests differ".into());
    }
    if incremental.coerced_string_literals != clean.coerced_string_literals {
        return Err("coerced_string_literals differ".into());
    }
    if incremental.coerced_vec_literals != clean.coerced_vec_literals {
        return Err("coerced_vec_literals differ".into());
    }
    if incremental.try_from_impls != clean.try_from_impls {
        return Err("try_from_impls differ".into());
    }
    if incremental.extern_lends != clean.extern_lends {
        return Err("extern_lends differ".into());
    }
    if format!("{:?}", incremental.transfers) != format!("{:?}", clean.transfers) {
        return Err("transfers differ".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALL: &str = "fn double(x: i32) -> i32 { x * 2 }\n\
fn price() -> i32 { 7 }\n\
pub fn quote(x: i32) -> i32 { double(x) + price() }\n\
fn entry() -> i32 { quote(3) }\n";

    fn load(text: &str) -> EditCache {
        EditCache::load(FileId(0), Edition::V05, PointerWidth::W64, text.to_owned())
            .expect("cold load")
            .0
    }

    #[test]
    fn body_edit_rechecks_one_definition_and_matches_clean() {
        let mut cache = load(SMALL);
        let edited = SMALL.replace("x * 2", "x * 3");
        let outcome = cache.apply(&edited);
        assert_eq!(outcome.fallback, None);
        assert_eq!(outcome.changed_defs, 1);
        assert_eq!(outcome.rechecked_defs, 1);
        let clean = clean_check(FileId(0), Edition::V05, PointerWidth::W64, &edited);
        compare_checks(cache.check(), &clean).expect("incremental body equals clean");
    }

    #[test]
    fn signature_edit_rechecks_caller_and_matches_clean() {
        let mut cache = load(SMALL);
        let edited = SMALL
            .replace(
                "pub fn quote(x: i32) -> i32 { double(x) + price() }",
                "pub fn quote(x: i32, fee: i32) -> i32 { double(x) + price() + fee }",
            )
            .replace(
                "fn entry() -> i32 { quote(3) }",
                "fn entry() -> i32 { quote(3, 1) }",
            );
        let outcome = cache.apply(&edited);
        assert_eq!(outcome.fallback, None);
        assert_eq!(outcome.changed_defs, 2);
        assert_eq!(outcome.rechecked_defs, 2);
        let clean = clean_check(FileId(0), Edition::V05, PointerWidth::W64, &edited);
        compare_checks(cache.check(), &clean).expect("incremental signature equals clean");
    }

    #[test]
    fn diagnostic_edit_and_repair_match_clean() {
        let mut cache = load(SMALL);
        let broken = SMALL.replace("7", "true");
        let outcome = cache.apply(&broken);
        assert_eq!(outcome.fallback, None);
        let clean = clean_check(FileId(0), Edition::V05, PointerWidth::W64, &broken);
        assert!(!clean.diagnostics.is_empty());
        compare_checks(cache.check(), &clean).expect("incremental diagnostic equals clean");
        let repaired = SMALL.replace("7", "9");
        let outcome = cache.apply(&repaired);
        assert_eq!(outcome.fallback, Some("recovery"));
        let clean = clean_check(FileId(0), Edition::V05, PointerWidth::W64, &repaired);
        compare_checks(cache.check(), &clean).expect("recovery clean edit equals clean");
    }

    #[test]
    fn cached_facts_simulation_matches_clean() {
        let mut cache = load(SMALL);
        cache.set_simulate_cached_facts(true);
        let edited = SMALL.replace("x * 2", "x * 4");
        let outcome = cache.apply(&edited);
        assert_eq!(outcome.fallback, None);
        let clean = clean_check(FileId(0), Edition::V05, PointerWidth::W64, &edited);
        compare_checks(cache.check(), &clean).expect("simulation equals clean");
    }

    #[test]
    fn unchanged_caller_tracks_signature_errors_and_recovery() {
        let original = "fn base(x: i32) -> i32 { x }\n\
                        fn cost() -> i32 { base(3) }\n\
                        pub fn entry() -> i32 { cost() }\n";
        let mut cache = load(original);
        let wrong_arity = original.replace("x: i32", "x: i32, y: i32");
        let unknown = original.replace("base(3)", "absent(3)");
        let shifted = format!("// café ☕\n{wrong_arity}");
        for (source, invalid) in [
            (unknown.as_str(), true),
            (original, false),
            (&wrong_arity, true),
            (&shifted, true),
            (original, false),
        ] {
            let clean = clean_check(FileId(0), Edition::V05, PointerWidth::W64, source);
            assert_eq!(clean.diagnostics.has_errors(), invalid);
            cache.apply(source);
            compare_checks(cache.check(), &clean).expect("resident and fresh answers must agree");
        }
    }
}
