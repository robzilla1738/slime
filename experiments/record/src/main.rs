//! CLI benchmark and differential edit-replay harness for Ticket T04.

use slime_record_spike::recorder::{TaskRing, TraceArchive};
use slime_record_spike::replay::{record_failing_order_run, replay_order_patch, PatchVariant};
use slime_record_spike::workloads::{
    run_jsonl_scanner, run_jsonl_scanner_fast_hash, run_mpmc_pipeline, run_mpmc_pipeline_batched,
    run_particle_sim, run_tcp_echo, Fixtures, WorkloadResult,
};
use std::env;
use std::io;

struct Stats {
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    mean_ms: f64,
    stddev_ms: f64,
}

fn summarize(samples_ns: &[u64]) -> Stats {
    let mut sorted = samples_ns.to_vec();
    sorted.sort_unstable();
    let n = sorted.len();
    let pct = |p: f64| -> f64 {
        let idx = ((p / 100.0) * ((n - 1) as f64)).round() as usize;
        sorted[idx.min(n - 1)] as f64 / 1_000_000.0
    };
    let mean = sorted.iter().map(|&v| v as f64).sum::<f64>() / (n as f64);
    let var = sorted
        .iter()
        .map(|&v| {
            let d = v as f64 - mean;
            d * d
        })
        .sum::<f64>()
        / (n as f64);
    Stats {
        p50_ms: pct(50.0),
        p95_ms: pct(95.0),
        p99_ms: pct(99.0),
        mean_ms: mean / 1_000_000.0,
        stddev_ms: var.sqrt() / 1_000_000.0,
    }
}

fn bench_workload(
    name: &str,
    trials: usize,
    csv: bool,
    rings: &mut [TaskRing],
    run_off: impl Fn(&mut [TaskRing]) -> io::Result<WorkloadResult>,
    run_on: impl Fn(&mut [TaskRing]) -> io::Result<WorkloadResult>,
) -> io::Result<(f64, f64)> {
    // 3 warmup pairs to stabilize CPU clocks, page cache, and allocator slabs.
    for _ in 0..3 {
        let _ = run_off(rings)?;
        let _ = run_on(rings)?;
    }

    let mut off_ns = Vec::with_capacity(trials);
    let mut on_ns = Vec::with_capacity(trials);
    let mut total_bytes = 0u64;
    let mut total_events = 0u64;
    let mut total_on_ns = 0u64;
    let mut drops = 0u64;
    let mut wrapped = false;

    for t in 0..trials {
        let (off, on) = if t % 2 == 0 {
            let a = run_off(rings)?;
            let b = run_on(rings)?;
            (a, b)
        } else {
            let b = run_on(rings)?;
            let a = run_off(rings)?;
            (a, b)
        };
        if off.checksum != on.checksum {
            return Err(io::Error::other(format!(
                "workload {name} checksum mismatch on trial {t}: off={} on={}",
                off.checksum, on.checksum
            )));
        }
        let a_ns = off.elapsed.as_nanos() as u64;
        let b_ns = on.elapsed.as_nanos() as u64;
        off_ns.push(a_ns);
        on_ns.push(b_ns);
        total_bytes += on.ring.bytes;
        total_events += on.ring.events;
        total_on_ns += b_ns;
        drops += on.ring.dropped;
        wrapped |= on.ring.wrapped;
        if csv {
            println!("{name},{t},{a_ns},{b_ns},{},{}", on.ring.events, on.ring.bytes);
        }
    }

    let s_off = summarize(&off_ns);
    let s_on = summarize(&on_ns);
    let p50_overhead = (s_on.p50_ms / s_off.p50_ms - 1.0) * 100.0;
    let p99_overhead = (s_on.p99_ms / s_off.p99_ms - 1.0) * 100.0;
    let secs = total_on_ns as f64 / 1e9;
    let mb_per_sec = (total_bytes as f64 / (1024.0 * 1024.0)) / secs;
    let events_per_sec = total_events as f64 / secs;
    println!(
        "{name:<15} | OFF p50={:6.2}ms p95={:6.2}ms p99={:6.2}ms (mean={:6.2}±{:5.2}) | ON p50={:6.2}ms p95={:6.2}ms p99={:6.2}ms (mean={:6.2}±{:5.2}) | Δp50={:+6.2}% Δp99={:+6.2}% | {:6.2} MB/s ({:7.1} MB/min) | {:8.0} ev/s | drops={drops} wrap={wrapped}",
        s_off.p50_ms,
        s_off.p95_ms,
        s_off.p99_ms,
        s_off.mean_ms,
        s_off.stddev_ms,
        s_on.p50_ms,
        s_on.p95_ms,
        s_on.p99_ms,
        s_on.mean_ms,
        s_on.stddev_ms,
        p50_overhead,
        p99_overhead,
        mb_per_sec,
        mb_per_sec * 60.0,
        events_per_sec,
    );
    Ok((p50_overhead, p99_overhead))
}

fn main() -> io::Result<()> {
    let args: Vec<String> = env::args().collect();
    let mut trials = 40usize;
    let mut csv = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--trials" => {
                i += 1;
                trials = args
                    .get(i)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "expected integer after --trials"))?;
            }
            "--csv" => csv = true,
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("unknown arg: {other}"),
                ));
            }
        }
        i += 1;
    }

    let tmp_base = env::temp_dir();
    let mut fixtures = Fixtures::new(&tmp_base)?;
    if csv {
        println!("workload,trial,off_ns,on_ns,events,bytes");
    } else {
        println!("T04 Multicore Flight-Recorder Benchmark ({trials} paired alternating trials, 8x8MiB = 64MiB ring pool)");
    }

    let r1 = bench_workload(
        "tcp_echo",
        trials,
        csv,
        &mut fixtures.rings,
        run_tcp_echo::<false>,
        run_tcp_echo::<true>,
    )?;
    let r2 = bench_workload(
        "mpmc_pipeline",
        trials,
        csv,
        &mut fixtures.rings,
        |r| Ok(run_mpmc_pipeline::<false>(r)),
        |r| Ok(run_mpmc_pipeline::<true>(r)),
    )?;
    let r2b = bench_workload(
        "mpmc_batched16",
        trials,
        csv,
        &mut fixtures.rings,
        |r| Ok(run_mpmc_pipeline_batched::<false>(r)),
        |r| Ok(run_mpmc_pipeline_batched::<true>(r)),
    )?;
    let jsonl_dir = fixtures.jsonl_dir.clone();
    let jsonl_files = fixtures.jsonl_files;
    let jsonl_fix = Fixtures {
        jsonl_dir,
        jsonl_files,
        rings: Vec::new(),
    };
    let r3 = bench_workload(
        "jsonl_scanner",
        trials,
        csv,
        &mut fixtures.rings,
        |r| run_jsonl_scanner::<false>(&jsonl_fix, r),
        |r| run_jsonl_scanner::<true>(&jsonl_fix, r),
    )?;
    let r3b = bench_workload(
        "jsonl_fasthash",
        trials,
        csv,
        &mut fixtures.rings,
        |r| run_jsonl_scanner_fast_hash::<false>(&jsonl_fix, r),
        |r| run_jsonl_scanner_fast_hash::<true>(&jsonl_fix, r),
    )?;
    let r4 = bench_workload(
        "particle_sim",
        trials,
        csv,
        &mut fixtures.rings,
        |r| Ok(run_particle_sim::<false>(r)),
        |r| Ok(run_particle_sim::<true>(r)),
    )?;

    fixtures.cleanup();

    let opt_max_p50 = [r1.0, r2b.0, r3b.0, r4.0]
        .into_iter()
        .fold(f64::NEG_INFINITY, f64::max);
    let opt_max_p99 = [r1.1, r2b.1, r3b.1, r4.1]
        .into_iter()
        .fold(f64::NEG_INFINITY, f64::max);
    let raw_max_p50 = [r1.0, r2.0, r3.0, r4.0]
        .into_iter()
        .fold(f64::NEG_INFINITY, f64::max);
    let raw_max_p99 = [r1.1, r2.1, r3.1, r4.1]
        .into_iter()
        .fold(f64::NEG_INFINITY, f64::max);
    let gate_label = |p50: f64, p99: f64| {
        if p50 < 5.0 && p99 < 10.0 {
            "GO (median < 5% and p99 < 10%)"
        } else if p50 <= 15.0 {
            "REDESIGN (5%-15% overhead band)"
        } else {
            "SCOPE_DEV_ONLY (> 15% overhead)"
        }
    };
    println!(
        "\nGate summary (naive baseline): worst Δp50={raw_max_p50:+.2}% worst Δp99={raw_max_p99:+.2}% -> {}",
        gate_label(raw_max_p50, raw_max_p99)
    );
    println!(
        "Gate summary (batched+fast_h): worst Δp50={opt_max_p50:+.2}% worst Δp99={opt_max_p99:+.2}% -> {}",
        gate_label(opt_max_p50, opt_max_p99)
    );

    let (archive, initial) = record_failing_order_run();
    let encoded = archive.encode();
    let decoded = TraceArchive::decode(&encoded)?;
    println!("\nDifferential Edit-Replay Demo (trace={} bytes):", encoded.len());
    println!("  recorded run      : {initial:?}");
    println!("  still_broken edit : {:?}", replay_order_patch(&decoded, PatchVariant::StillBrokenPatch));
    println!("  fixed edit        : {:?}", replay_order_patch(&decoded, PatchVariant::GenuineFix));
    println!("  diverged edit     : {:?}", replay_order_patch(&decoded, PatchVariant::DivergedExtraCall));
    Ok(())
}
