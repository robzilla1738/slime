//! E04 experiment: can per-function cached check results answer a body edit in 10 ms?

mod cache;
mod fixture;
mod trial;

use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, Instant};

use cache::{clean_check, EditCache};
use fixture::Model;
use slime_check::PointerWidth;
use slime_diagnostics::FileId;
use slime_syntax::Edition;

const FILE: FileId = FileId(0);
const EDITION: Edition = Edition::V05;
const WIDTH: PointerWidth = PointerWidth::W64;

fn usage() -> ! {
    eprintln!(
        "usage:\n  slime-e04-edit-cache generate PATH\n  slime-e04-edit-cache check PATH\n  slime-e04-edit-cache watch PATH [--poll-us N]\n  slime-e04-edit-cache hotloop --kind body|body_len|signature --edits N\n  slime-e04-edit-cache trial --edits N --jobs J [--out PATH]"
    );
    std::process::exit(2);
}

fn flag_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].clone())
}

fn cmd_generate(args: &[String]) -> Result<(), String> {
    let path = args.first().ok_or("missing output path")?;
    let model = Model::baseline();
    let text = model.render();
    let lines = text.lines().count();
    std::fs::write(path, text.as_bytes()).map_err(|e| format!("write {path}: {e}"))?;
    println!(
        r#"{{"path":"{path}","lines":{lines},"bytes":{},"definitions":{}}}"#,
        text.len(),
        model_price_defs()
    );
    Ok(())
}

fn model_price_defs() -> usize {
    fixture::RULE_COUNT + 10
}

fn cmd_check(args: &[String]) -> Result<(), String> {
    let path = args.first().ok_or("missing source path")?;
    let text = std::fs::read_to_string(path).map_err(|e| format!("read {path}: {e}"))?;
    let start = Instant::now();
    let result = clean_check(FILE, EDITION, WIDTH, &text);
    let elapsed_us = start.elapsed().as_micros() as u64;
    println!(
        r#"{{"lines":{},"diagnostics":{},"errors":{},"check_us":{elapsed_us},"expr_types":{}}}"#,
        text.lines().count(),
        result.diagnostics.len(),
        result.diagnostics.error_count(),
        result.expr_types.len()
    );
    Ok(())
}

fn metadata_key(meta: &std::fs::Metadata) -> (u64, u64, u64, i64, i64) {
    (
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
    )
}

fn read_stable(path: &Path) -> Result<String, String> {
    for _ in 0..100 {
        let before = std::fs::metadata(path).map_err(|e| format!("metadata: {e}"))?;
        let text = std::fs::read_to_string(path).map_err(|e| format!("read: {e}"))?;
        let after = std::fs::metadata(path).map_err(|e| format!("metadata: {e}"))?;
        if metadata_key(&before) == metadata_key(&after) && text.len() as u64 == after.len() {
            return Ok(text);
        }
        std::thread::sleep(Duration::from_micros(50));
    }
    Err("file did not settle".into())
}

fn cmd_watch(args: &[String]) -> Result<(), String> {
    let path = args.first().ok_or("missing source path")?;
    let poll_us = flag_value(args, "--poll-us")
        .map(|v| {
            v.parse::<u64>()
                .map_err(|_| "invalid --poll-us".to_string())
        })
        .transpose()?
        .unwrap_or(100);
    let path = Path::new(path);
    let initial_text = read_stable(path)?;
    let (mut cache, cold) = EditCache::load(FILE, EDITION, WIDTH, initial_text.clone())?;
    let simulate_cached_facts = args.iter().any(|a| a == "--simulate-cached-facts");
    cache.set_simulate_cached_facts(simulate_cached_facts);
    println!(
        r#"{{"event":"check","generation":1,"cold":true,"cold_us":{},"parse_us":{},"lower_us":{},"check_us":{},"sig_cache_us":{},"call_graph_us":{},"ok":{},"diagnostics":{},"definitions":{},"cached_facts":{simulate_cached_facts}}}"#,
        cold.total_us,
        cold.parse_us,
        cold.lower_us,
        cold.check_us,
        cold.sig_cache_us,
        cold.call_graph_us,
        !cache.check().diagnostics.has_errors(),
        cache.check().diagnostics.len(),
        cache.definition_count()
    );
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    let initial_meta = std::fs::metadata(path).map_err(|e| format!("metadata: {e}"))?;
    let mut last_key = metadata_key(&initial_meta);
    let mut generation = 1u64;
    let mut text = initial_text;
    loop {
        let current = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(_) => {
                std::thread::sleep(Duration::from_micros(poll_us));
                continue;
            }
        };
        let key = metadata_key(&current);
        if key == last_key {
            std::thread::sleep(Duration::from_micros(poll_us));
            continue;
        }
        let new_text = match read_stable(path) {
            Ok(t) => t,
            Err(_) => {
                std::thread::sleep(Duration::from_micros(poll_us));
                continue;
            }
        };
        last_key = std::fs::metadata(path)
            .map(|m| metadata_key(&m))
            .unwrap_or(key);
        if new_text == text {
            continue;
        }
        generation += 1;
        let outcome = cache.apply(&new_text);
        let has_errors = cache.check().diagnostics.has_errors();
        let fallback = outcome
            .fallback
            .map_or_else(|| "null".to_owned(), |r| format!("\"{r}\""));
        println!(
            r#"{{"event":"check","generation":{generation},"cold":false,"total_us":{},"reparse_us":{},"relower_us":{},"check_us":{},"fallback":{fallback},"incremental":{},"changed_defs":{},"rechecked_defs":{},"reused_defs":{},"ok":{},"diagnostics":{},"poll_us":{poll_us},"cached_facts":{simulate_cached_facts}}}"#,
            outcome.timings.total_us,
            outcome.timings.reparse_us,
            outcome.timings.relower_us,
            outcome.timings.check_us,
            outcome.fallback.is_none(),
            outcome.changed_defs,
            outcome.rechecked_defs,
            outcome.reused_defs,
            !has_errors,
            outcome.diagnostics
        );
        std::io::stdout().flush().map_err(|e| e.to_string())?;
        text = new_text;
        std::thread::sleep(Duration::from_micros(poll_us));
    }
}

fn percentile(values: &[u64], p: usize) -> u64 {
    if values.is_empty() {
        return 0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    sorted[(sorted.len() * p).div_ceil(100).saturating_sub(1)]
}

fn timing_json(values: &[u64]) -> String {
    format!(
        r#"{{"n":{},"p50_us":{},"p95_us":{},"p99_us":{},"max_us":{}}}"#,
        values.len(),
        percentile(values, 50),
        percentile(values, 95),
        percentile(values, 99),
        values.iter().copied().max().unwrap_or(0)
    )
}

fn cmd_hotloop(args: &[String]) -> Result<(), String> {
    let kind = flag_value(args, "--kind").unwrap_or_else(|| "body".to_owned());
    let edits = flag_value(args, "--edits")
        .map(|v| {
            v.parse::<usize>()
                .map_err(|_| "invalid --edits".to_string())
        })
        .transpose()?
        .unwrap_or(100);
    let first_model = Model::baseline();
    let mut second_model = Model::baseline();
    match kind.as_str() {
        "body" => second_model.price = 8,
        "body_len" => second_model.price = 128,
        "signature" => second_model.quote_fee = true,
        other => return Err(format!("unknown --kind {other}")),
    }
    let first_text = first_model.render();
    let second_text = second_model.render();
    let (mut cache, cold) = EditCache::load(FILE, EDITION, WIDTH, first_text.clone())?;
    let simulate_cached_facts = args.iter().any(|a| a == "--simulate-cached-facts");
    cache.set_simulate_cached_facts(simulate_cached_facts);
    let mut total_us = Vec::with_capacity(edits);
    let mut reparse_us = Vec::with_capacity(edits);
    let mut relower_us = Vec::with_capacity(edits);
    let mut check_us = Vec::with_capacity(edits);
    let mut current_second = false;
    for step in 0..edits {
        let target = if current_second {
            &first_text
        } else {
            &second_text
        };
        current_second = !current_second;
        let outcome = cache.apply(target);
        if let Some(reason) = outcome.fallback {
            return Err(format!("hotloop fell back at step {step}: {reason}"));
        }
        total_us.push(outcome.timings.total_us);
        reparse_us.push(outcome.timings.reparse_us);
        relower_us.push(outcome.timings.relower_us);
        check_us.push(outcome.timings.check_us);
    }
    println!(
        r#"{{"kind":"{kind}","edits":{edits},"cached_facts":{simulate_cached_facts},"cold":{{"total_us":{},"parse_us":{},"lower_us":{},"check_us":{},"sig_cache_us":{},"call_graph_us":{}}},"total_us":{},"reparse_us":{},"relower_us":{},"check_us":{}}}"#,
        cold.total_us,
        cold.parse_us,
        cold.lower_us,
        cold.check_us,
        cold.sig_cache_us,
        cold.call_graph_us,
        timing_json(&total_us),
        timing_json(&reparse_us),
        timing_json(&relower_us),
        timing_json(&check_us)
    );
    Ok(())
}

fn cmd_trial(args: &[String]) -> Result<(), String> {
    let edits = flag_value(args, "--edits")
        .ok_or("missing --edits")?
        .parse::<usize>()
        .map_err(|_| "invalid --edits")?;
    let jobs = flag_value(args, "--jobs")
        .ok_or("missing --jobs")?
        .parse::<usize>()
        .map_err(|_| "invalid --jobs")?;
    let cached_facts = args.iter().any(|a| a == "--simulate-cached-facts");
    let report = trial::run(edits, jobs, cached_facts)?;
    println!("{report}");
    if let Some(out) = flag_value(args, "--out") {
        if let Some(parent) = Path::new(&out).parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("mkdir: {e}"))?;
        }
        std::fs::write(&out, format!("{report}\n")).map_err(|e| format!("write {out}: {e}"))?;
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first() else { usage() };
    let rest = &args[1..];
    let result = match command.as_str() {
        "generate" => cmd_generate(rest),
        "check" => cmd_check(rest),
        "watch" => cmd_watch(rest),
        "hotloop" => cmd_hotloop(rest),
        "trial" => cmd_trial(rest),
        _ => usage(),
    };
    if let Err(message) = result {
        eprintln!("error: {message}");
        std::process::exit(1);
    }
}
