//! Parallel differential trial: incremental cache answer == independent clean check.

use std::collections::HashMap;
use std::time::Instant;

use slime_check::PointerWidth;
use slime_diagnostics::FileId;
use slime_syntax::Edition;

use crate::cache::{clean_check, compare_checks, EditCache};
use crate::fixture::{Model, RULE_COUNT};

const FILE: FileId = FileId(0);
const EDITION: Edition = Edition::V05;
const WIDTH: PointerWidth = PointerWidth::W64;

#[derive(Default)]
struct KindSamples {
    total_us: Vec<u64>,
    reparse_us: Vec<u64>,
    relower_us: Vec<u64>,
    check_us: Vec<u64>,
}

struct Shard {
    kinds: HashMap<&'static str, KindSamples>,
    fallbacks: HashMap<&'static str, usize>,
    clean_us: Vec<u64>,
    steps: usize,
}

fn next_distinct(value: u32, limit: u32) -> u32 {
    if value >= limit {
        1
    } else {
        value + 1
    }
}

/// Apply the deterministic edit for global `step` to `model`.
pub fn apply_step(model: &mut Model, step: usize) -> &'static str {
    let cycle = step / 20;
    match step % 20 {
        0..=3 => {
            let mut next = 7 + ((cycle * 3 + step % 20) % 9) as u32;
            if next == model.price {
                next = next_distinct(next, 20);
            }
            model.price = next;
            "body"
        }
        4..=9 => {
            let slot = step % 20 - 4;
            let rule_index = (cycle * 6 + slot + 1) % (RULE_COUNT - 1) + 1;
            let current = model
                .multipliers
                .get(&rule_index)
                .copied()
                .unwrap_or((rule_index % 9 + 1) as u32);
            let mut next = 1 + ((step * 7 + rule_index) % 25) as u32;
            if next == current {
                next = next_distinct(next, 30);
            }
            model.multipliers.insert(rule_index, next);
            "body"
        }
        10..=13 => {
            model.quote_fee = !model.quote_fee;
            "signature"
        }
        14..=17 => {
            let index = 1 + (step * 131 + cycle * 17) % (RULE_COUNT - 1);
            if !model.extra_params.remove(&index) {
                model.extra_params.insert(index);
            }
            "signature_unused"
        }
        18 => {
            let index = 1 + (step * 97 + cycle * 29) % (RULE_COUNT - 1);
            model.broken = Some(index);
            "diagnostic_error"
        }
        _ => {
            model.broken = None;
            "diagnostic_repair"
        }
    }
}

fn run_shard(start: usize, end: usize, cached_facts: bool) -> Result<Shard, String> {
    let mut model = Model::baseline();
    for step in 0..start {
        apply_step(&mut model, step);
    }
    let mut shard = Shard {
        kinds: HashMap::new(),
        fallbacks: HashMap::new(),
        clean_us: Vec::new(),
        steps: 0,
    };
    let text = model.render();
    let mut text_len = text.len();
    let (mut cache, _cold) = EditCache::load(FILE, EDITION, WIDTH, text)?;
    cache.set_simulate_cached_facts(cached_facts);
    for step in start..end {
        let kind = apply_step(&mut model, step);
        let new_text = model.render();
        let kind = if kind == "body" && new_text.len() != text_len {
            "body_len"
        } else {
            kind
        };
        text_len = new_text.len();
        let before = cache.apply(&new_text);
        let clean_start = Instant::now();
        let clean = clean_check(FILE, EDITION, WIDTH, &new_text);
        shard
            .clean_us
            .push(clean_start.elapsed().as_micros() as u64);
        if let Err(message) = compare_checks(cache.check(), &clean) {
            return Err(format!(
                "step {step} ({kind}): {message}; changed={} rechecked={} reused={} fallback={:?}",
                before.changed_defs, before.rechecked_defs, before.reused_defs, before.fallback
            ));
        }
        let samples = shard.kinds.entry(kind).or_default();
        samples.total_us.push(before.timings.total_us);
        samples.reparse_us.push(before.timings.reparse_us);
        samples.relower_us.push(before.timings.relower_us);
        samples.check_us.push(before.timings.check_us);
        if let Some(reason) = before.fallback {
            *shard.fallbacks.entry(reason).or_insert(0) += 1;
        }
        shard.steps += 1;
    }
    Ok(shard)
}

fn percentiles(values: &[u64], p: usize) -> u64 {
    if values.is_empty() {
        return 0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    sorted[(sorted.len() * p).div_ceil(100).saturating_sub(1)]
}

fn summary(values: &[u64]) -> String {
    format!(
        r#"{{"n":{},"p50_us":{},"p95_us":{},"p99_us":{},"max_us":{}}}"#,
        values.len(),
        percentiles(values, 50),
        percentiles(values, 95),
        percentiles(values, 99),
        values.iter().copied().max().unwrap_or(0)
    )
}

/// Run the trial over `edits` global steps split across `jobs` contiguous shards.
/// Returns a JSON summary and never hides a mismatch.
pub fn run(edits: usize, jobs: usize, cached_facts: bool) -> Result<String, String> {
    if edits == 0 || jobs == 0 || jobs > edits {
        return Err("edits and jobs must be positive with jobs <= edits".into());
    }
    let width = edits.div_ceil(jobs);
    let mut ranges = Vec::new();
    let mut first = 0;
    while first < edits {
        let end = (first + width).min(edits);
        ranges.push((first, end));
        first = end;
    }
    let results: Vec<Result<Shard, String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = ranges
            .iter()
            .map(|&(start, end)| scope.spawn(move || run_shard(start, end, cached_facts)))
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("trial shard panicked"))
            .collect()
    });
    let mut merged: HashMap<&'static str, KindSamples> = HashMap::new();
    let mut fallbacks: HashMap<&'static str, usize> = HashMap::new();
    let mut clean_us = Vec::new();
    let mut total_steps = 0usize;
    for result in results {
        let shard = result?;
        total_steps += shard.steps;
        clean_us.extend(shard.clean_us);
        for (reason, count) in shard.fallbacks {
            *fallbacks.entry(reason).or_insert(0) += count;
        }
        for (kind, samples) in shard.kinds {
            let into = merged.entry(kind).or_default();
            into.total_us.extend(samples.total_us);
            into.reparse_us.extend(samples.reparse_us);
            into.relower_us.extend(samples.relower_us);
            into.check_us.extend(samples.check_us);
        }
    }
    let mut kinds_json = String::from("{");
    let mut kinds: Vec<_> = merged.iter().collect();
    kinds.sort_unstable_by_key(|(kind, _)| *kind);
    for (i, (kind, samples)) in kinds.into_iter().enumerate() {
        if i > 0 {
            kinds_json.push(',');
        }
        kinds_json.push_str(&format!(
            r#""{kind}":{{"total_us":{},"reparse_us":{},"relower_us":{},"check_us":{}}}"#,
            summary(&samples.total_us),
            summary(&samples.reparse_us),
            summary(&samples.relower_us),
            summary(&samples.check_us)
        ));
    }
    kinds_json.push('}');
    let mut fallback_json = String::from("{");
    let mut fallback_keys: Vec<_> = fallbacks.iter().collect();
    fallback_keys.sort_unstable_by_key(|(reason, _)| *reason);
    for (i, (reason, count)) in fallback_keys.into_iter().enumerate() {
        if i > 0 {
            fallback_json.push(',');
        }
        fallback_json.push_str(&format!(r#""{reason}":{count}"#));
    }
    fallback_json.push('}');
    Ok(format!(
        r#"{{"edits":{edits},"jobs":{jobs},"cached_facts":{cached_facts},"steps_checked":{total_steps},"mismatches":0,"clean_us":{clean},"kinds":{kinds_json},"fallbacks":{fallback_json}}}"#,
        clean = summary(&clean_us),
    ))
}
