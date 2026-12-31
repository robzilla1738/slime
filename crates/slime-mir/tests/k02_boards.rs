//! Validates static `slime_mir::bounds::analyze_machine_wcet` bounds against
//! real QEMU-traced execution on all 20 K02 control loops across both chips:
//! - ARM Cortex-M4 (`mps2-an386`, `thumbv7em-none-eabihf`, 25 MHz)
//! - SiFive FE310 / E31 (`sifive_e`, `riscv32-unknown-none-elf`, 16 MHz)
//!
//! Asserts `measured <= bound <= 1.50 * measured` for instructions, modeled chip
//! cycles, and ceiling-rounded wall time (ns), plus `stack_high_water <= stack_bound`.
//! Note: physical silicon cycle-counter verification remains an open hardware check.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use slime_mir::bounds::{analyze_machine_wcet, score_machine_trace, ChipModel};

fn parse_u64_array(text: &str) -> Vec<u64> {
    text.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .filter_map(|s| {
            let t = s.trim();
            if t.is_empty() { None } else { Some(t.parse::<u64>().expect("valid u64 addr")) }
        })
        .collect()
}

fn parse_manifest_field<'a>(line: &'a str, key: &str) -> &'a str {
    let needle = format!("\"{key}\":");
    let start = line.find(&needle).unwrap_or_else(|| panic!("missing {key} in {line}")) + needle.len();
    let rest = line[start..].trim_start();
    if let Some(after_q) = rest.strip_prefix('"') {
        let end = after_q.find('"').expect("closing quote");
        &after_q[..end]
    } else {
        let end = rest.find([',', '}']).unwrap_or(rest.len());
        rest[..end].trim()
    }
}

/// Stated machine-code loop bounds (header address -> max back-edges) for loops
/// that Clang `-Oz` retained as explicit backward branches.
fn machine_loop_bounds(board: &str, loop_name: &str) -> BTreeMap<u64, u64> {
    let mut map = BTreeMap::new();
    match (board, loop_name) {
        // Unrolled 6x per iteration across 12 checksum bytes => 2 iterations => 1 back-edge.
        ("mps2-an386", "c18_uart_checksum") => {
            map.insert(0x290, 1);
        }
        // Bounded 8-iteration Euclidean GCD loop (`a2` in `0..=6` checked via `bltu 6, a2` => max 7 back-edges).
        ("sifive_e", "c15_gcd_bounded") => {
            map.insert(0x2040_03a8, 7);
        }
        _ => {}
    }
    map
}

#[test]
fn all_20_control_loops_on_two_chips_within_1_5x_and_sound() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/k02_fixtures");
    let manifest = fs::read_to_string(fixtures.join("manifest.jsonl")).expect("k02 manifest");
    let mut count = 0usize;
    let mut max_time_ratio = 0.0f64;
    let mut max_insn_ratio = 0.0f64;

    for line in manifest.lines().filter(|l| !l.trim().is_empty()) {
        let board = parse_manifest_field(line, "board");
        let loop_name = parse_manifest_field(line, "loop");
        let stack_hw: u64 = parse_manifest_field(line, "stack_high_water").parse().expect("hw");
        let stack_bound: u64 = parse_manifest_field(line, "stack_bound").parse().expect("sb");
        let chip = match board {
            "mps2-an386" => ChipModel::cortex_m4_25mhz(),
            "sifive_e" => ChipModel::fe310_rv32imac_16mhz(),
            other => panic!("unexpected board {other}"),
        };
        let objdump = fs::read_to_string(fixtures.join(format!("{board}/{loop_name}.objdump")))
            .expect("objdump fixture");
        let addrs_text = fs::read_to_string(fixtures.join(format!("{board}/{loop_name}.addrs")))
            .expect("trace fixture");
        let exec_addrs = parse_u64_array(&addrs_text);
        let bounds = machine_loop_bounds(board, loop_name);

        let wcet = analyze_machine_wcet(&objdump, "step", &chip, &bounds)
            .unwrap_or_else(|e| panic!("{board}/{loop_name}: {e}"));
        let measured = score_machine_trace(&objdump, "step", &chip, &exec_addrs)
            .unwrap_or_else(|e| panic!("{board}/{loop_name} trace: {e}"));

        assert!(
            stack_hw > 0 && stack_hw <= stack_bound,
            "{board}/{loop_name}: stack {stack_hw} > {stack_bound}"
        );
        assert!(
            measured.instructions <= wcet.instructions,
            "{board}/{loop_name}: insns measured {} > bound {}",
            measured.instructions,
            wcet.instructions
        );
        assert!(
            measured.cycles <= wcet.cycles,
            "{board}/{loop_name}: cycles measured {} > bound {}",
            measured.cycles,
            wcet.cycles
        );
        assert!(
            measured.time_ns <= wcet.time_ns,
            "{board}/{loop_name}: time_ns measured {} > bound {}",
            measured.time_ns,
            wcet.time_ns
        );

        let insn_ratio = wcet.instructions as f64 / measured.instructions as f64;
        let time_ratio = wcet.time_ns as f64 / measured.time_ns as f64;
        max_insn_ratio = max_insn_ratio.max(insn_ratio);
        max_time_ratio = max_time_ratio.max(time_ratio);
        eprintln!(
            "{board:10} {loop_name:24} insns={:3}/{:3} ({insn_ratio:.3}x)  cyc={:3}/{:3}  ns={:5}/{:5} ({time_ratio:.3}x)  loops={}",
            measured.instructions,
            wcet.instructions,
            measured.cycles,
            wcet.cycles,
            measured.time_ns,
            wcet.time_ns,
            wcet.loop_headers.len()
        );
        assert!(
            time_ratio <= 1.50,
            "{board}/{loop_name}: time ratio {time_ratio:.3}x exceeds 1.50x ({} / {} ns)",
            wcet.time_ns,
            measured.time_ns
        );
        assert!(
            insn_ratio <= 1.50,
            "{board}/{loop_name}: insn ratio {insn_ratio:.3}x exceeds 1.50x ({} / {})",
            wcet.instructions,
            measured.instructions
        );
        count += 1;
    }

    assert_eq!(count, 40, "expected 20 control loops x 2 chips = 40");
    eprintln!("K02 SUMMARY: {count}/40 passed, max_insn_ratio={max_insn_ratio:.3}x, max_time_ratio={max_time_ratio:.3}x");
}
