//! Ticket T09 incremental projection benchmark: 1,000 reflected structs with
//! `comptime for f in S_i.fields` codecs. Editing/adding a field on 1 struct
//! must invalidate only that struct's codec and recheck in `< 5 ms` p95.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use slime_db::SlimeDb;
use slime_pkg::TargetKind;

const FILE_NAME: &str = "untitled:t09_reflected_1000.slime";
const STRUCT_COUNT: usize = 1000;

fn render_module(extra_field_on_500: Option<&str>, field_ty_500: &str) -> String {
    let mut out = String::with_capacity(STRUCT_COUNT * 240);
    for i in 0..STRUCT_COUNT {
        let extra = if i == 500 {
            extra_field_on_500
                .map(|name| format!(",\n    {name}: i32"))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let fty = if i == 500 { field_ty_500 } else { "i32" };
        writeln!(
            out,
            "struct S{i} {{\n    a: {fty},\n    b: bool{extra},\n}}"
        )
        .expect("write struct");
        writeln!(
            out,
            "fn codec_s{i}(val: S{i}) -> u64 {{\n    let mut acc = 0u64\n    comptime for f in S{i}.fields {{\n        acc = acc + f.index.to_u64() + 1u64\n    }}\n    let _ = val.a\n    acc\n}}"
        )
        .expect("write codec");
    }
    out
}

fn percentile_ms(samples: &mut [Duration], num: usize, den: usize) -> f64 {
    samples.sort();
    let idx = ((samples.len() - 1) * num) / den;
    samples[idx].as_secs_f64() * 1000.0
}

#[test]
fn t09_1000_reflected_structs_incremental_recheck_under_5ms_p95() {
    let mut db = SlimeDb::new();
    let base = render_module(None, "i32");
    let initial = db.set_file_for_target(FILE_NAME, &base, TargetKind::Native);
    assert!(
        !db.diagnostics_json(initial.file).contains("\"error\""),
        "initial 1000-struct module should typecheck cleanly: {}",
        db.diagnostics_json(initial.file)
    );

    // Warm up one edit before sampling p95.
    let warm = render_module(Some("c"), "i32");
    let warm_rep = db.set_file_for_target(FILE_NAME, &warm, TargetKind::Native);
    assert!(
        warm_rep.rechecked_defs.iter().any(|d| d == "fn:codec_s500"),
        "editing S500 shape must recheck codec_s500, got {:?}",
        warm_rep.rechecked_defs
    );
    let unrelated_rechecked: Vec<&String> = warm_rep
        .rechecked_defs
        .iter()
        .filter(|d| d.starts_with("fn:codec_s") && d.as_str() != "fn:codec_s500")
        .collect();
    assert!(
        unrelated_rechecked.is_empty(),
        "editing S500 must NOT invalidate unrelated reflected codecs, got {:?}",
        unrelated_rechecked
    );

    // Sample 21 alternating edits (adding/removing a field and changing a field type).
    let mut durations = Vec::with_capacity(21);
    for step in 0..21 {
        let src = match step % 3 {
            0 => render_module(Some("extra_v1"), "i32"),
            1 => render_module(None, "u64"),
            _ => render_module(None, "i32"),
        };
        let t0 = Instant::now();
        let rep = db.set_file_for_target(FILE_NAME, &src, TargetKind::Native);
        let elapsed = t0.elapsed();
        assert!(
            rep.rechecked_defs.iter().any(|d| d == "fn:codec_s500"),
            "step {step} must recheck codec_s500, got {:?}",
            rep.rechecked_defs
        );
        let bad: Vec<&String> = rep
            .rechecked_defs
            .iter()
            .filter(|d| d.starts_with("fn:codec_s") && d.as_str() != "fn:codec_s500")
            .collect();
        assert!(
            bad.is_empty(),
            "step {step} invalidated unrelated codecs: {:?}",
            bad
        );
        durations.push(elapsed);
    }

    let p50 = percentile_ms(&mut durations, 50, 100);
    let p95 = percentile_ms(&mut durations, 95, 100);
    eprintln!("t09_1000_reflected_structs: p50={p50:.3}ms p95={p95:.3}ms (samples={})", durations.len());
    if !cfg!(debug_assertions) {
        assert!(
            p95 < 5.0,
            "expected < 5.0 ms p95 in release mode, got {p95:.3} ms"
        );
    }
}
