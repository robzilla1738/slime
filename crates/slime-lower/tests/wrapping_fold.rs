//! Compare loop-carried wrapping recurrences with scalar Rust at native LLVM O3.
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::compile_to_mir;
use slime_mir::{verify_all, TrapCode};
use std::{collections::BTreeSet, fs, process::Command};

const SOURCE: &str = r#"
pub fn checksum(seed: i32, n: i32, a: i32, b: i32, c: i32, d: i32, e: i32) -> i32 {
    let mut x = seed
    for i in 0i32..n {
        x = x.wrapping_mul(31).wrapping_add(a)
        x = x.wrapping_mul(31).wrapping_add(b)
        x = x.wrapping_mul(31).wrapping_add(c)
        x = x.wrapping_mul(31).wrapping_add(d)
        x = x.wrapping_mul(31).wrapping_add(e)
    }
    x
}

pub fn wide(seed: u64, n: u32, a: u64, b: u64, c: u64, d: u64, e: u64) -> u64 {
    let mut x = seed
    for i in 0u32..n {
        x = x.wrapping_mul(16777619u64).wrapping_add(a)
        x = x.wrapping_mul(16777619u64).wrapping_add(b)
        x = x.wrapping_mul(16777619u64).wrapping_add(c)
        x = x.wrapping_mul(16777619u64).wrapping_add(d)
        x = x.wrapping_mul(16777619u64).wrapping_add(e)
    }
    x
}

pub fn varied(seed: u32, n: u32) -> u32 {
    let mut x = seed
    for i in 0u32..n {
        x = x.wrapping_mul(4294967295u32).wrapping_add(i)
        x = x.wrapping_mul(2u32).wrapping_add(seed)
        x = x.wrapping_mul(16777619u32).wrapping_add(4294967295u32)
    }
    x
}

pub fn observed(seed: i32, n: i32) -> i32 {
    let mut x = seed
    let mut seen = 0i32
    for i in 0i32..n {
        x = x.wrapping_mul(-7).wrapping_add(i)
        let saved = x
        x = x.wrapping_mul(-7).wrapping_add(seed)
        x = x.wrapping_mul(-7).wrapping_add(x)
        x = x.wrapping_mul(-7).wrapping_add(saved)
        if x < 0i32 { seen = seen.wrapping_add(saved) }
    }
    x ^ seen
}

pub fn mixed(seed: u32, n: u32) -> u32 {
    let mut x = seed
    for i in 0u32..n {
        x = x.wrapping_mul(31u32).wrapping_add(i)
        x = x.wrapping_mul(31u32).saturating_add(seed)
        x = x.wrapping_mul(31u32).wrapping_sub(i)
        x = x.wrapping_mul(31u32).wrapping_add(seed)
    }
    x
}

pub fn checked_step(seed: i32, n: i32) -> i32 {
    let mut x = seed
    for i in 0i32..n {
        x = x.wrapping_mul(3).wrapping_add(i)
        x = x.wrapping_mul(3) + seed
        x = x.wrapping_mul(3).wrapping_add(i)
    }
    x
}
"#;

const HARNESS: &str = r#"
#include <inttypes.h>
#include <stdio.h>
extern int32_t checksum(int32_t, int32_t, int32_t, int32_t, int32_t, int32_t, int32_t);
extern uint64_t wide(uint64_t, uint32_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t);
extern int32_t observed(int32_t, int32_t), checked_step(int32_t, int32_t);
extern uint32_t varied(uint32_t, uint32_t), mixed(uint32_t, uint32_t);
int main(int argc, char **argv) {
    if (argc > 1) {
        // 9 * seed fits, but 10 * seed overflows at the checked addition.
        printf("%" PRId32 "\n", checked_step(220000000, 1));
        return 0;
    }
    int32_t seeds[] = {0, 1, -1, INT32_MIN, INT32_MAX, INT32_MIN + 1, INT32_MAX - 1, 123456789};
    int32_t counts[] = {0, 1, 2, 3, 7, 31, 64, 257};
    for (unsigned i = 0; i < sizeof seeds / sizeof *seeds; i++) {
        for (unsigned j = 0; j < sizeof counts / sizeof *counts; j++) {
            int32_t s = seeds[i], n = counts[j];
            uint32_t small = (uint32_t)checksum(s, n, s, n, INT32_MIN, -17, INT32_MAX);
            uint64_t big = wide(s, n, UINT64_MAX, n, s, UINT64_C(1) << 63, 257);
            printf("%" PRId32 " %" PRId32 " %" PRIu32 " %" PRIu32 " %" PRIu32 " %" PRIu32 " %" PRIu64 "\n",
                   s, n, small, varied(s, n), (uint32_t)observed(s, n), mixed(s, n), big);
        }
    }
    return checked_step(7, 1) != 210 || checked_step(INT32_MAX, 0) != INT32_MAX;
}
"#;

fn reference(seed: i32, n: i32) -> [u64; 5] {
    let mut wide = seed as u64;
    let mut checksum = seed;
    let mut varied = seed as u32;
    let mut observed = seed;
    let mut seen = 0i32;
    let mut mixed = seed as u32;
    for i in 0..n {
        for addend in [u64::MAX, n as u64, seed as u64, 1 << 63, 257] {
            wide = wide.wrapping_mul(16777619).wrapping_add(addend);
        }
        for addend in [seed, n, i32::MIN, -17, i32::MAX] {
            checksum = checksum.wrapping_mul(31).wrapping_add(addend);
        }
        for (factor, addend) in [(u32::MAX, i as u32), (2, seed as u32), (16777619, u32::MAX)] {
            varied = varied.wrapping_mul(factor).wrapping_add(addend);
        }
        let saved = observed.wrapping_mul(-7).wrapping_add(i);
        observed = saved.wrapping_mul(-7).wrapping_add(seed);
        observed = observed.wrapping_mul(-7).wrapping_add(observed);
        observed = observed.wrapping_mul(-7).wrapping_add(saved);
        if observed < 0 {
            seen = seen.wrapping_add(saved);
        }
        mixed = mixed.wrapping_mul(31).wrapping_add(i as u32);
        mixed = mixed.wrapping_mul(31).saturating_add(seed as u32);
        mixed = mixed.wrapping_mul(31).wrapping_sub(i as u32);
        mixed = mixed.wrapping_mul(31).wrapping_add(seed as u32);
    }
    [
        u64::from(checksum as u32),
        u64::from(varied),
        u64::from((observed ^ seen) as u32),
        u64::from(mixed),
        wide,
    ]
}

#[test]
fn wrapping_chains_preserve_loop_values_and_checked_overflow() {
    let mut mir = compile_to_mir("wrapping_fold", SOURCE).expect("lower");
    verify_all(&mut mir).expect("verify");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..Default::default()
    };
    let ir = emit_module(&mir, &opts).expect("emit");
    // Verify that the native executable actually exercises both folded recurrences.
    #[cfg(target_arch = "aarch64")]
    for (name, width, factor) in [("checksum", "i32", 31u64), ("wide", "i64", 16777619u64)] {
        let signature = format!("@{name}(");
        let body = ir
            .llvm_ir
            .split_once(&signature)
            .expect("function")
            .1
            .split_once("\n}")
            .expect("body")
            .0;
        let mul = format!("mul {width} ");
        let scale = format!(", {}", factor.wrapping_pow(5));
        assert!(
            body.lines()
                .any(|line| line.contains(&mul) && line.ends_with(&scale)),
            "missing folded multiply in {name}: {body}"
        );
    }
    let dir = std::env::temp_dir().join(format!("slime-wrapping-fold-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("scratch");
    let bin = compile_native(&ir.llvm_ir, &dir.join("fold"), &opts, Some(HARNESS)).expect("link");
    let result = Command::new(&bin.path).output().expect("run");
    assert!(result.status.success(), "{result:?}");
    let text = String::from_utf8(result.stdout).expect("numbers");
    let mut pairs = BTreeSet::new();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let seed = words.next().expect("seed").parse().expect("i32 seed");
        let n = words.next().expect("trips").parse().expect("i32 trips");
        assert!(pairs.insert((seed, n)), "duplicate seed={seed}, trips={n}");
        let actual: Vec<_> = words
            .map(|s| s.parse::<u64>().expect("result bits"))
            .collect();
        assert_eq!(actual, reference(seed, n), "seed={seed}, trips={n}");
    }
    assert_eq!(pairs.len(), 64);
    let overflow = Command::new(bin.path)
        .arg("overflow")
        .output()
        .expect("run");
    assert_eq!(
        overflow.status.code(),
        Some(100 + TrapCode::IntegerOverflow as i32)
    );
}
