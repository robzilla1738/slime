//! Blind adversarial review tests for Wave 2E (`V03` `@lanes`, `W03` `forks`,
//! and `C01` `slime_safe_core.slime` verification contract).

use std::fs;
use std::path::Path;
use slime_cranelift::{TieredOptions, TieredSession};
use slime_lower::compile_to_mir;
use slime_mir::lanes_metadata_for;
use slime_mir::trusted::{verify_safe_core_contract, verify_safe_core_exports, SAFE_CORE_REQUIRED_FNS, SAFE_CORE_SLIME_PATH};
use slime_vm::{Value, Vm};

fn compile_err(src: &str) -> String {
    match compile_to_mir("w2e_cedar_neg", src) {
        Ok(m) => panic!(
            "expected compile error for:\n{src}\nbut succeeded with fns: {:?}",
            m.functions.iter().map(|f| f.name.as_str()).collect::<Vec<_>>()
        ),
        Err(ds) => ds
            .iter()
            .map(|d| format!("{:?}: {}", d.code, d.message))
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn run_vm_and_jit(src: &str, entry: &str, args: Vec<Value>) -> (Result<Value, String>, Result<Value, String>) {
    let module = compile_to_mir("w2e_cedar_run", src).unwrap_or_else(|ds| {
        panic!("{}", ds.iter().map(|d| format!("{:?}: {}", d.code, d.message)).collect::<Vec<_>>().join("\n"))
    });
    let mut vm = Vm::new(&module);
    let vm_res = vm.call_by_name(entry, args.clone()).map_err(|e| format!("{e:?}"));
    let mut jit = TieredSession::new_verified(module, TieredOptions { call_threshold: 0, ..TieredOptions::default() })
        .expect("tiered jit");
    let jit_res = jit.call_by_name(entry, args).map_err(|e| format!("{e:?}"));
    (vm_res, jit_res)
}

#[test]
fn v03_lanes_rejects_invalid_sites_types_effects_and_preserves_elem_bits() {
    let bad_cases = [
        // Duplicate @lanes
        "@lanes\n@lanes\npub fn f(x: f32) -> f32 { x + 1.0f32 }\n",
        // @lanes on struct
        "@lanes\npub struct Bad { x: f32 }\n",
        // @lanes on parameter
        "pub fn f(@lanes x: f32) -> f32 { x }\n",
        // Non-scalar param (Vec)
        "@lanes\npub fn f(x: Vec<i32>) -> i32 { x.len().to_i32() }\n",
        // Non-scalar param (str)
        "@lanes\npub fn f(s: str) -> i32 { s.len().to_i32() }\n",
        // Non-scalar return (str)
        "@lanes\npub fn f(x: i32) -> str { \"no\" }\n",
        // Host capability direct (println)
        "@lanes\npub fn f(x: i32) -> i32 { println(\"hi\"); x }\n",
        // Host capability via private helper
        "fn log_it() { println(\"hi\") }\n@lanes\npub fn f(x: i32) -> i32 { log_it(); x }\n",
        // Width/lanes mismatch with narrow u8 element (4 * 8 != 128)
        "@lanes(width = 128, lanes = 4)\npub fn f(x: u8) -> u8 { x }\n",
    ];
    for src in bad_cases {
        let err = compile_err(src);
        assert!(err.contains("E0216"), "expected E0216 for:\n{src}\ngot:\n{err}");
    }

    // Valid narrow u8, i16, and f32 preserve exact source elem_bits.
    let ok_src = r#"
@lanes(width = 128, lanes = 16)
pub fn add_u8(x: u8, y: u8) -> u8 { x.wrapping_add(y) }

@lanes(width = 128, lanes = 8)
pub fn add_i16(x: i16, y: i16) -> i16 { x.wrapping_add(y) }

@lanes(width = 128, lanes = 4)
pub fn add_f32(x: f32, y: f32) -> f32 { x + y }
"#;
    let m = compile_to_mir("v03_ok", ok_src).unwrap_or_else(|ds| {
        panic!("{}", ds.iter().map(|d| format!("{:?}: {}", d.code, d.message)).collect::<Vec<_>>().join("\n"))
    });
    for (name, exp_bits, exp_lanes) in [("add_u8", 8, 16), ("add_i16", 16, 8), ("add_f32", 32, 4)] {
        let fid = m.func_by_name(name).expect(name).id;
        let meta = lanes_metadata_for(&m, fid).expect("lanes metadata");
        assert_eq!(meta.width_bits, Some(128), "{name}");
        assert_eq!(meta.lanes, Some(exp_lanes), "{name}");
        assert_eq!(meta.elem_bits, vec![exp_bits], "{name}");
    }
}

#[test]
fn w03_forks_negative_controls_ordinary_fn_and_vm_jit_parity() {
    let bad_cases = [
        // Non-@copy start (Vec)
        "pub fn f() -> i32 { let v = Vec.new(); let r = forks(v, 2u64) |mut w, i| { i }; r.len().to_i32() }\n",
        // Host capability direct inside fork body
        "pub fn f() needs Console -> i32 { let r = forks(1i32, 2u64) |mut w, i| { println(\"nope\"); w }; r.len().to_i32() }\n",
        // Host capability via helper inside fork body
        "fn log_it() needs Console { println(\"nope\") }\npub fn f() needs Console -> i32 { let r = forks(1i32, 2u64) |mut w, i| { log_it(); w }; r.len().to_i32() }\n",
        // Wrong closure arity (1 param)
        "pub fn f() -> i32 { let r = forks(1i32, 2u64) |w| { w }; r.len().to_i32() }\n",
        // Wrong closure arity (3 params)
        "pub fn f() -> i32 { let r = forks(1i32, 2u64) |w, i, j| { w }; r.len().to_i32() }\n",
    ];
    for src in bad_cases {
        let _ = compile_err(src);
    }

    // Negative count (-1i64) MUST trap on both VM and Cranelift JIT.
    let neg_count = r#"
pub fn run(n: i64) -> i32 {
    let r = forks(10i32, n) |mut w, i| { w + i.to_i32() }
    r.len().to_i32()
}
"#;
    let (vm_neg, jit_neg) = run_vm_and_jit(neg_count, "run", vec![Value::I64(-1)]);
    assert!(vm_neg.is_err(), "VM negative forks count must trap, got {vm_neg:?}");
    assert!(jit_neg.is_err(), "JIT negative forks count must trap, got {jit_neg:?}");

    // Ordinary function named `forks(a, b)` without trailing closure still works identically.
    let ordinary = r#"
fn forks(a: i32, b: i32) -> i32 { a * 10i32 + b }
pub fn main() -> i32 { forks(4i32, 2i32) }
"#;
    let (vo, jo) = run_vm_and_jit(ordinary, "main", vec![]);
    assert_eq!(vo, Ok(Value::I32(42)));
    assert_eq!(jo, Ok(Value::I32(42)));

    // Valid @copy struct World with unit-mutating body + zero-count control across VM and JIT.
    let world_src = r#"
@copy
struct World { x: i32, y: i32 }

pub fn sum_worlds(n: u64) -> i32 {
    let start = World { x: 10i32, y: 2i32 }
    let out = forks(start, n) |mut w, i| {
        let ii = i.to_i32()
        w.x = w.x + ii
        w.y = w.y * (ii + 1i32)
    }
    let mut acc = 0i32
    let mut k = 0usize
    while k < out.len() {
        acc = acc + out[k].x * 10i32 + out[k].y
        k += 1usize
    }
    acc
}
"#;
    // n = 4: i=0 (10,2)->102, i=1 (11,4)->114, i=2 (12,6)->126, i=3 (13,8)->138 => sum = 480
    let (vw, jw) = run_vm_and_jit(world_src, "sum_worlds", vec![Value::U64(4)]);
    assert_eq!(vw, Ok(Value::I32(480)));
    assert_eq!(jw, Ok(Value::I32(480)));
    let (vz, jz) = run_vm_and_jit(world_src, "sum_worlds", vec![Value::U64(0)]);
    assert_eq!(vz, Ok(Value::I32(0)));
    assert_eq!(jz, Ok(Value::I32(0)));
}

#[test]
fn c01_safe_core_contract_passes_real_and_rejects_tamper() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let slime_src = fs::read_to_string(root.join(SAFE_CORE_SLIME_PATH)).expect("read slime_safe_core.slime");
    let rt_h = fs::read_to_string(root.join("runtime/slime-rt-c/slime_rt.h")).expect("read slime_rt.h");
    let prim_h = fs::read_to_string(root.join("runtime/slime-rt-c/slime_primitives.h")).expect("read slime_primitives.h");

    let rep = verify_safe_core_contract(&slime_src, &rt_h, &prim_h).expect("real safe core contract");
    assert_eq!(rep.required_fns_checked, 17);
    assert!(rep.trap_codes_checked > 0 && rep.prim_statuses_checked > 0);

    // Missing export rejected.
    let dropped: Vec<&str> = SAFE_CORE_REQUIRED_FNS[1..].to_vec();
    assert!(verify_safe_core_exports(&dropped).is_err());

    // Disallowed trust markers rejected.
    for bad in ["@!trusted\n", "extern \"c\" fn nope()\n", "fn p(x: Ptr<u8>) {}\n", "fn m(x: MutPtr<u8>) {}\n"] {
        let mut tampered = slime_src.clone();
        tampered.push_str(bad);
        assert!(verify_safe_core_contract(&tampered, &rt_h, &prim_h).is_err(), "accepted {bad:?}");
    }

    // Extra C trap missing in Slime rejected.
    let mut extra_rt = rt_h.clone();
    extra_rt.push_str("\nSLIME_TRAP_FAKE_NEW = 999,\n");
    assert!(verify_safe_core_contract(&slime_src, &extra_rt, &prim_h).is_err());
}
