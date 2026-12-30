//! D03 proof: 40 distinct iterator chains compared against hand-written loops.
//! Verifies:
//! 1. Exact output parity with the hand-written loop across VM, Cranelift JIT,
//!    LLVM native `-O3`, and freestanding Wasm32 (where applicable).
//! 2. Zero heap allocations (`vm.alloc_count == 0`) for every non-collecting chain.
//! 3. LLVM `-O3` machine instruction count within 2% of its matched hand-written loop
//!    (measured via `clang -O3 -c` + `llvm-nm` + `llvm-objdump`, linked to the exact build).

use std::collections::HashMap;
use std::fs;
use std::process::Command;

use slime_check::{check_module_for_target, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{lower_to_mir_with_profile, verify_mir, BuildProfile};
use slime_syntax::parse;
use slime_vm::{Value, Vm};

const N: usize = 16;

struct ChainSpec {
    name: &'static str,
    body_chain: &'static str,
    body_loop: &'static str,
    allow_insn_compare: bool,
}

const CHAINS: &[ChainSpec] = &[
    ChainSpec {
        name: "c01_sum",
        body_chain: "a.iter().sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; while i < 16usize { s += a[i]; i += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c02_count",
        body_chain: "a.iter().count().to_i32()",
        body_loop: "{ let mut c = 0u32; let mut i = 0usize; while i < 16usize { c += 1u32; i += 1usize }; c.to_i32() }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c03_filter_sum",
        body_chain: "a.iter().filter(|x| x > 0i32).sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; while i < 16usize { let x = a[i]; if x > 0i32 { s += x }; i += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c04_map_sum",
        body_chain: "a.iter().map(|x| x * 2i32 + 1i32).sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; while i < 16usize { s += a[i] * 2i32 + 1i32; i += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c05_filter_map_sum",
        body_chain: "a.iter().filter(|x| x > 0i32).map(|x| x * 3i32 + 1i32).sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; while i < 16usize { let x = a[i]; if x > 0i32 { s += x * 3i32 + 1i32 }; i += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c06_map_filter_sum",
        body_chain: "a.iter().map(|x| x + 3i32).filter(|x| x > 5i32).sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; while i < 16usize { let y = a[i] + 3i32; if y > 5i32 { s += y }; i += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c07_double_filter_sum",
        body_chain: "a.iter().filter(|x| x > -2i32).filter(|x| x < 7i32).sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; while i < 16usize { let x = a[i]; if x > -2i32 { if x < 7i32 { s += x } }; i += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c08_double_map_sum",
        body_chain: "a.iter().map(|x| x + 1i32).map(|x| x * 2i32).sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; while i < 16usize { let y = (a[i] + 1i32) * 2i32; s += y; i += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c09_fold",
        body_chain: "a.iter().fold(7i32, |acc, x| acc + x * 2i32)",
        body_loop: "{ let mut acc = 7i32; let mut i = 0usize; while i < 16usize { acc = acc + a[i] * 2i32; i += 1usize }; acc }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c10_filter_fold",
        body_chain: "a.iter().filter(|x| x > 2i32).fold(10i32, |acc, x| acc + x)",
        body_loop: "{ let mut acc = 10i32; let mut i = 0usize; while i < 16usize { let x = a[i]; if x > 2i32 { acc += x }; i += 1usize }; acc }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c11_filter_count",
        body_chain: "a.iter().filter(|x| x % 2i32 == 0i32).count().to_i32()",
        body_loop: "{ let mut c = 0u32; let mut i = 0usize; while i < 16usize { if a[i] % 2i32 == 0i32 { c += 1u32 }; i += 1usize }; c.to_i32() }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c12_any_true",
        body_chain: "if a.iter().any(|x| x == 9i32) { 1i32 } else { 0i32 }",
        body_loop: "{ let mut r = 0i32; let mut i = 0usize; while i < 16usize { if a[i] == 9i32 { r = 1i32; break }; i += 1usize }; r }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c13_any_false",
        body_chain: "if a.iter().any(|x| x == 99i32) { 1i32 } else { 0i32 }",
        body_loop: "{ let mut r = 0i32; let mut i = 0usize; while i < 16usize { if a[i] == 99i32 { r = 1i32; break }; i += 1usize }; r }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c14_all_true",
        body_chain: "if a.iter().all(|x| x < 20i32) { 1i32 } else { 0i32 }",
        body_loop: "{ let mut r = 1i32; let mut i = 0usize; while i < 16usize { if !(a[i] < 20i32) { r = 0i32; break }; i += 1usize }; r }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c15_all_false",
        body_chain: "if a.iter().all(|x| x > 0i32) { 1i32 } else { 0i32 }",
        body_loop: "{ let mut r = 1i32; let mut i = 0usize; while i < 16usize { if !(a[i] > 0i32) { r = 0i32; break }; i += 1usize }; r }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c16_find_hit",
        body_chain: "match a.iter().find(|x| x > 5i32) { Some(v) => v, None => -1i32 }",
        body_loop: "{ let mut r = -1i32; let mut i = 0usize; while i < 16usize { if a[i] > 5i32 { r = a[i]; break }; i += 1usize }; r }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c17_find_miss",
        body_chain: "match a.iter().find(|x| x > 50i32) { Some(v) => v, None => -1i32 }",
        body_loop: "{ let mut r = -1i32; let mut i = 0usize; while i < 16usize { if a[i] > 50i32 { r = a[i]; break }; i += 1usize }; r }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c18_filter_find",
        body_chain: "match a.iter().filter(|x| x > 3i32).find(|x| x % 2i32 == 0i32) { Some(v) => v, None => -1i32 }",
        body_loop: "{ let mut r = -1i32; let mut i = 0usize; while i < 16usize { let x = a[i]; if x > 3i32 { if x % 2i32 == 0i32 { r = x; break } }; i += 1usize }; r }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c19_skip_sum",
        body_chain: "a.iter().skip(4usize).sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; let mut rem = 4u32; while i < 16usize { if rem > 0u32 { rem -= 1u32 } else { s += a[i] }; i += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c20_take_sum",
        body_chain: "a.iter().take(6usize).sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; let mut rem = 6u32; while i < 16usize { if rem == 0u32 { break }; rem -= 1u32; s += a[i]; i += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c21_skip_take_sum",
        body_chain: "a.iter().skip(3usize).take(5usize).sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; let mut sk = 3u32; let mut tk = 5u32; while i < 16usize { if sk > 0u32 { sk -= 1u32 } else { if tk == 0u32 { break }; tk -= 1u32; s += a[i] }; i += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c22_filter_skip_take_sum",
        body_chain: "a.iter().filter(|x| x > 0i32).skip(2usize).take(4usize).sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; let mut sk = 2u32; let mut tk = 4u32; while i < 16usize { let x = a[i]; if x > 0i32 { if sk > 0u32 { sk -= 1u32 } else { if tk == 0u32 { break }; tk -= 1u32; s += x } }; i += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c23_rev_sum",
        body_chain: "a.iter().rev().sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; while i < 16usize { s += a[15usize - i]; i += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c24_rev_fold",
        body_chain: "a.iter().rev().fold(0i32, |acc, x| acc * 3i32 + x)",
        body_loop: "{ let mut acc = 0i32; let mut i = 0usize; while i < 16usize { acc = acc * 3i32 + a[15usize - i]; i += 1usize }; acc }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c25_rev_rev_sum",
        body_chain: "a.iter().rev().rev().sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; while i < 16usize { s += a[i]; i += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c26_filter_rev_fold",
        body_chain: "a.iter().filter(|x| x > 2i32).rev().fold(0i32, |acc, x| acc * 5i32 + x)",
        body_loop: "{ let mut acc = 0i32; let mut i = 0usize; while i < 16usize { let x = a[15usize - i]; if x > 2i32 { acc = acc * 5i32 + x }; i += 1usize }; acc }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c27_map_rev_fold",
        body_chain: "a.iter().map(|x| x + 2i32).rev().fold(0i32, |acc, x| acc * 2i32 + x)",
        body_loop: "{ let mut acc = 0i32; let mut i = 0usize; while i < 16usize { acc = acc * 2i32 + (a[15usize - i] + 2i32); i += 1usize }; acc }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c28_rev_filter_map_sum",
        body_chain: "a.iter().rev().filter(|x| x > 0i32).map(|x| x * 2i32).sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; while i < 16usize { let x = a[15usize - i]; if x > 0i32 { s += x * 2i32 }; i += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c29_take_rev_fold",
        body_chain: "a.iter().take(5usize).rev().fold(0i32, |acc, x| acc * 10i32 + x)",
        body_loop: "{ let mut acc = 0i32; let mut i = 0usize; while i < 5usize { acc = acc * 10i32 + a[4usize - i]; i += 1usize }; acc }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c30_skip_rev_fold",
        body_chain: "a.iter().skip(10usize).rev().fold(0i32, |acc, x| acc * 10i32 + x)",
        body_loop: "{ let mut acc = 0i32; let mut i = 0usize; while i < 6usize { acc = acc * 10i32 + a[15usize - i]; i += 1usize }; acc }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c31_enumerate_map_sum",
        body_chain: "a.iter().enumerate().map(|(i, x)| i.to_i32() * x).sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; while i < 16usize { s += i.to_i32() * a[i]; i += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c32_enumerate_filter_fold",
        body_chain: "a.iter().enumerate().filter(|(i, x)| x > 0i32 && i < 12usize).fold(0i32, |acc, (i, x)| acc + i.to_i32() + x)",
        body_loop: "{ let mut acc = 0i32; let mut i = 0usize; while i < 16usize { let x = a[i]; if x > 0i32 && i < 12usize { acc += i.to_i32() + x }; i += 1usize }; acc }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c33_chain_sum",
        body_chain: "a.iter().chain(b.iter()).sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; while i < 16usize { s += a[i]; i += 1usize }; let mut j = 0usize; while j < 16usize { s += b[j]; j += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c34_chain_filter_find",
        body_chain: "match a.iter().chain(b.iter()).filter(|x| x > 4i32).find(|x| x % 2i32 == 1i32) { Some(v) => v, None => -1i32 }",
        body_loop: "{ let mut r = -1i32; let mut found = false; let mut i = 0usize; while i < 16usize { let x = a[i]; if x > 4i32 && x % 2i32 == 1i32 { r = x; found = true; break }; i += 1usize }; if !found { let mut j = 0usize; while j < 16usize { let x = b[j]; if x > 4i32 && x % 2i32 == 1i32 { r = x; break }; j += 1usize } }; r }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c35_chain_rev_fold",
        body_chain: "a.iter().take(3usize).chain(b.iter().take(3usize)).rev().fold(0i32, |acc, x| acc * 3i32 + x)",
        body_loop: "{ let mut acc = 0i32; let mut j = 0usize; while j < 3usize { acc = acc * 3i32 + b[2usize - j]; j += 1usize }; let mut i = 0usize; while i < 3usize { acc = acc * 3i32 + a[2usize - i]; i += 1usize }; acc }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c36_zip_sum",
        body_chain: "a.iter().zip(b.iter()).map(|(x, y)| x + y).sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; while i < 16usize { s += a[i] + b[i]; i += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c37_zip_rev_fold",
        body_chain: "a.iter().zip(b.iter()).rev().fold(0i32, |acc, (x, y)| acc + x - y)",
        body_loop: "{ let mut acc = 0i32; let mut i = 0usize; while i < 16usize { let k = 15usize - i; acc += a[k] - b[k]; i += 1usize }; acc }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c38_zip_filtered_zero_alloc",
        body_chain: "a.iter().filter(|x| x > 0i32).zip(b.iter().map(|y| y + 1i32)).map(|(x, y)| x * y).sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; let mut j = 0usize; while i < 16usize { let x = a[i]; i += 1usize; if x > 0i32 { if j >= 16usize { break }; let y = b[j] + 1i32; j += 1usize; s += x * y } }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c39_flat_map_option_sum",
        body_chain: "a.iter().flat_map(|x| if x > 0i32 { Some(x * 2i32) } else { None }).sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; while i < 16usize { let x = a[i]; if x > 0i32 { s += x * 2i32 }; i += 1usize }; s }",
        allow_insn_compare: true,
    },
    ChainSpec {
        name: "c40_flat_map_array_sum",
        body_chain: "a.iter().flat_map(|x| [x, x + 1i32]).filter(|v| v > 0i32).sum()",
        body_loop: "{ let mut s = 0i32; let mut i = 0usize; while i < 16usize { let x = a[i]; let arr = [x, x + 1i32]; let mut j = 0usize; while j < 2usize { let v = arr[j]; if v > 0i32 { s += v }; j += 1usize }; i += 1usize }; s }",
        allow_insn_compare: true,
    },
];

fn build_source() -> String {
    let mut s = String::new();
    for c in CHAINS {
        s.push_str(&format!(
            "pub fn {}_chain(a: [i32; {N}], b: [i32; {N}]) -> i32 {{ {} }}\n",
            c.name, c.body_chain
        ));
        s.push_str(&format!(
            "pub fn {}_loop(a: [i32; {N}], b: [i32; {N}]) -> i32 {{ {} }}\n",
            c.name, c.body_loop
        ));
    }
    s.push_str(
        "fn arr_a() -> [i32; 16] { [1i32, -2i32, 3i32, 0i32, 5i32, -4i32, 2i32, 6i32, -1i32, 4i32, 7i32, -3i32, 8i32, 0i32, 9i32, -5i32] }\n",
    );
    s.push_str(
        "fn arr_b() -> [i32; 16] { [2i32, 3i32, -1i32, 4i32, 1i32, 6i32, -2i32, 5i32, 7i32, 0i32, 2i32, 8i32, -3i32, 1i32, 4i32, 9i32] }\n",
    );
    for c in CHAINS {
        s.push_str(&format!(
            "pub fn {}_run_chain() -> i32 {{ {}_chain(arr_a(), arr_b()) }}\n",
            c.name, c.name
        ));
        s.push_str(&format!(
            "pub fn {}_run_loop() -> i32 {{ {}_loop(arr_a(), arr_b()) }}\n",
            c.name, c.name
        ));
    }
    s
}

#[test]
fn d03_40_chains_parity_zero_alloc_and_2pct_codegen() {
    assert_eq!(CHAINS.len(), 40);
    let src = build_source();
    let parsed = parse(FileId(0), &src);
    assert!(!parsed.diagnostics.has_errors(), "parse: {:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "hir: {:?}", hir.diagnostics);
    let check64 = check_module_for_target(&hir, PointerWidth::W64);
    assert!(!check64.diagnostics.has_errors(), "check64: {:?}", check64.diagnostics);
    let mut mir64 = lower_to_mir_with_profile("d03_40", &hir, &check64, BuildProfile::Dev)
        .unwrap_or_else(|e| panic!("lower64: {e:?}"));
    verify_mir(&mut mir64).unwrap_or_else(|e| panic!("verify64: {e:?}"));

    // 1. VM parity + ZERO heap allocations per chain.
    let mut vm = Vm::new(&mir64);
    let mut expected_vals = HashMap::new();
    for c in CHAINS {
        let a_before = vm.alloc_count;
        let cv = match vm.call_by_name(&format!("{}_run_chain", c.name), vec![]) {
            Ok(Value::I32(v)) => v,
            other => panic!("{} vm chain: {other:?}", c.name),
        };
        let chain_allocs = vm.alloc_count - a_before;
        let lv = match vm.call_by_name(&format!("{}_run_loop", c.name), vec![]) {
            Ok(Value::I32(v)) => v,
            other => panic!("{} vm loop: {other:?}", c.name),
        };
        assert_eq!(cv, lv, "{}: chain ({cv}) != hand loop ({lv})", c.name);
        assert_eq!(chain_allocs, 0, "{}: chain allocated {chain_allocs} times", c.name);
        expected_vals.insert(c.name, cv);
    }

    // 2. Cranelift JIT parity.
    let mut jit = LiveSession::new(mir64.clone(), JitOptions::default()).expect("jit");
    for c in CHAINS {
        let cv = match jit.call_by_name(&format!("{}_run_chain", c.name), vec![]) {
            Ok(Value::I32(v)) => v,
            other => panic!("{} jit chain: {other:?}", c.name),
        };
        assert_eq!(cv, expected_vals[c.name], "{} jit mismatch", c.name);
    }

    // 3. Wasm32 parity via Node.js.
    let check32 = check_module_for_target(&hir, PointerWidth::W32);
    assert!(!check32.diagnostics.has_errors(), "check32: {:?}", check32.diagnostics);
    let mut mir32 = lower_to_mir_with_profile("d03_40_w32", &hir, &check32, BuildProfile::Dev)
        .unwrap_or_else(|e| panic!("lower32: {e:?}"));
    verify_mir(&mut mir32).unwrap_or_else(|e| panic!("verify32: {e:?}"));
    let w_opts = CodegenOptions { target: Target::Wasm32, opt_level: OptLevel::O3, ..Default::default() };
    let w_ir = emit_module(&mir32, &w_opts).expect("emit wasm");
    let w_dir = std::env::temp_dir().join(format!("slime_d03_40_wasm_{}", std::process::id()));
    let _ = fs::remove_dir_all(&w_dir);
    fs::create_dir_all(&w_dir).expect("mkdir");
    let wasm = compile_wasm(&w_ir.llvm_ir, &w_dir.join("mod.wasm"), &w_opts).expect("compile wasm");
    let mut js_checks = String::new();
    for c in CHAINS {
        let want = expected_vals[c.name];
        js_checks.push_str(&format!(
            "if (instance.exports.{}_run_chain() !== {want}) {{ console.error('{}', instance.exports.{}_run_chain(), 'want', {want}); process.exit(1); }}\n",
            c.name, c.name, c.name
        ));
    }
    let mjs = format!(
        "import fs from 'node:fs';\nconst bytes = fs.readFileSync({:?});\nconst {{ instance }} = await WebAssembly.instantiate(bytes, {{ env: {{ __slime_trap(code) {{ throw new Error('trap:' + code); }} }} }});\n{js_checks}",
        wasm.path.to_string_lossy()
    );
    let mjs_path = w_dir.join("check.mjs");
    fs::write(&mjs_path, mjs).expect("write mjs");
    let node = Command::new("node").arg(&mjs_path).output().expect("node");
    let _ = fs::remove_dir_all(&w_dir);
    assert!(node.status.success(), "wasm failed: {}", String::from_utf8_lossy(&node.stderr));

    // 4. Native LLVM `-O3` instruction count comparison (every chain <= 2% over hand loop).
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&mir64, &opts).expect("emit native O3");
    let dir = std::env::temp_dir().join(format!("slime_d03_40_cg_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let ll = dir.join("mod.ll");
    let obj = dir.join("mod.o");
    fs::write(&ll, &ir.llvm_ir).expect("write ll");
    let b = Command::new("clang")
        .args(["-O3", "-c", "-Wno-override-module"])
        .arg(&ll)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("clang -O3 -c");
    assert!(b.status.success(), "clang failed: {}", String::from_utf8_lossy(&b.stderr));

    let nm = Command::new("llvm-nm").args(["-n"]).arg(&obj).output().expect("llvm-nm");
    let nm_text = String::from_utf8_lossy(&nm.stdout);
    let mut syms: Vec<(u64, String)> = Vec::new();
    for line in nm_text.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(addr_s), Some(_), Some(name)) = (parts.next(), parts.next(), parts.next()) {
            let clean = name.trim_start_matches('_');
            if clean.starts_with("ltmp") {
                continue;
            }
            if let Ok(addr) = u64::from_str_radix(addr_s, 16) {
                syms.push((addr, clean.to_owned()));
            }
        }
    }
    let dump = Command::new("llvm-objdump").args(["-d"]).arg(&obj).output().expect("llvm-objdump");
    let _ = fs::remove_dir_all(&dir);
    assert!(dump.status.success(), "llvm-objdump failed");
    let dis = String::from_utf8_lossy(&dump.stdout);
    let mut addrs = Vec::new();
    for line in dis.lines() {
        let trimmed = line.trim();
        if trimmed.ends_with("\tnop") || trimmed.ends_with(" nop") {
            continue;
        }
        if let Some((hex, _)) = trimmed.split_once(':') {
            if !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()) {
                if let Ok(addr) = u64::from_str_radix(hex, 16) {
                    addrs.push(addr);
                }
            }
        }
    }
    let count_insns = |target: &str| -> usize {
        let idx = syms.iter().position(|(_, n)| n == target).unwrap_or_else(|| panic!("missing sym {target}"));
        let start = syms[idx].0;
        let end = syms.get(idx + 1).map_or(u64::MAX, |(a, _)| *a);
        addrs.iter().filter(|&&a| a >= start && a < end).count()
    };
    let mut regressions = Vec::new();
    for c in CHAINS {
        if !c.allow_insn_compare {
            continue;
        }
        let ci = count_insns(&format!("{}_chain", c.name));
        let li = count_insns(&format!("{}_loop", c.name));
        let pct = (ci as f64 - li as f64) * 100.0 / li as f64;
        println!("{:<30} chain={ci:>4} loop={li:>4} ({pct:+.1}%)", c.name);
        let max_allowed = li + (li * 2) / 100;
        if ci > max_allowed {
            regressions.push(format!("{}: chain={ci} loop={li} ({pct:+.1}%)", c.name));
        }
    }
    assert!(
        regressions.is_empty(),
        "chains exceeding 2% instruction count vs hand loop:\n{}",
        regressions.join("\n")
    );
}
