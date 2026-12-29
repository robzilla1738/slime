//! Ticket T05 Phase B 4-backend differential parity & MIR escape tests:
//! `str`, `[T]`, `view T`, `mut T`, `Option<view T>`, `Result<str, i32>`,
//! tuples of views, `from a, b`, chained views, `@copy` struct view returns,
//! and mutation through returned `mut T` across VM, Cranelift (`--jit-verify`),
//! native LLVM (`-O0`/`-O3` + ASan/UBSan), and freestanding `wasm32`.

use std::process::Command;

use slime_check::{check_module_for_target, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{lower_to_mir_with_profile, verify_mir, BuildProfile};
use slime_mir::{
    verify_module, BlockId, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};
use slime_syntax::parse;
use slime_vm::{Value, Vm};

const PARITY_SRC: &str = r#"
struct Inner {
    score: i32,
}

@copy
struct Small {
    x: i32,
    y: i32,
}

struct Pair {
    left: Inner,
    right: Inner,
    tag: i32,
}

impl Pair {
    fn left_view(self) -> view Inner {
        self.left
    }

    fn right_mut(mut self) -> mut Inner {
        self.right
    }

    fn both_mut(mut self) -> (mut Inner, mut Inner) from self {
        (self.left, self.right)
    }
}

fn pick_str(flag: bool, a: str, b: str) -> str from a, b {
    if flag { a } else { b }
}

fn pick_or_lit(flag: bool, a: str) -> str {
    if flag { a } else { "lit!" }
}

fn tail_slice(xs: [i32]) -> [i32] {
    xs[1usize..xs.len()]
}

fn peek_small(s: view Small) -> view Small {
    s
}

fn inner_view(p: Pair) -> view Inner {
    p.left
}

fn inner_mut(mut p: Pair) -> mut Inner {
    p.right
}

fn chain_view(v: view Pair) -> view Inner {
    v.left
}

fn as_shared(mv: mut Inner) -> view Inner {
    mv
}

fn maybe_inner(flag: bool, p: Pair) -> Option<view Inner> {
    if flag { Some(p.left) } else { None }
}

fn checked_str(ok: bool, s: str) -> Result<str, i32> {
    if ok { Ok(s) } else { Err(-7) }
}

fn view_pair(a: Pair, b: Pair) -> (view Inner, view Inner) from a, b {
    (a.left, b.right)
}

fn str_and_len(s: str) -> (str, usize) {
    (s, s.len())
}

fn borrow_str(s: String) -> str {
    s
}

fn id_view<T>(v: view T) -> view T {
    v
}

fn maybe_mut_inner(flag: bool, mut p: Pair) -> Option<mut Inner> {
    if flag { Some(p.right) } else { None }
}

fn checked_view(ok: bool, p: Pair) -> Result<view Inner, i32> {
    if ok { Ok(p.left) } else { Err(-3) }
}

fn checked_mut_view(ok: bool, mut p: Pair) -> Result<mut Inner, i32> {
    if ok { Ok(p.right) } else { Err(-4) }
}

fn mut_and_tag(mut p: Pair) -> (mut Inner, i32) {
    (p.left, p.tag)
}

fn view_of_pair(p: Pair) -> view Pair {
    p
}

pub fn test_extra_views() -> i32 {
    let mut s = String.new()
    s.push_str("hi!")
    let sv = borrow_str(s)
    let slen = sv.len().to_i32()
    s.push_str("!")
    let slen2 = s.len().to_i32()

    let mut p = Pair { left: Inner { score: 6 }, right: Inner { score: 15 }, tag: 9 }
    let gv = id_view(p.left_view())
    let gv_score = gv.score
    let ok_v = match checked_view(true, p) {
        Ok(v) => v.score,
        Err(e) => e,
    }
    let err_v = match checked_view(false, p) {
        Ok(v) => v.score,
        Err(e) => e,
    }
    match maybe_mut_inner(true, mut p) {
        Some(mv) => { mv.score = 22 },
        None => {},
    }
    match checked_mut_view(true, mut p) {
        Ok(mv) => { mv.score = mv.score + 3 },
        Err(_) => {},
    }
    let (ml, tag) = mut_and_tag(mut p)
    ml.score = ml.score + tag
    let mut loop_sum = 0
    let mut i = 0
    while i < 3 {
        let lv = chain_view(view_of_pair(p))
        loop_sum = loop_sum + lv.score
        i = i + 1
    }
    // slen=3, slen2=4, gv_score=6, ok_v=6, err_v=-3, p.right=25, p.left=15, loop_sum=45
    // total = 3 + 4 + 6 + 6 - 3 + 25 + 15 + 45 = 101
    slen + slen2 + gv_score + ok_v + err_v + p.right.score + p.left.score + loop_sum
}

pub fn test_str_and_slice() -> i32 {
    let a = pick_str(true, "alpha", "bravo")
    let b = pick_str(false, "alpha", "bravo")
    let c = pick_or_lit(false, "nope")
    let (d, dlen) = str_and_len(a)
    let arr = [10, 20, 30, 40]
    let t = tail_slice(arr)
    let ok_val = match checked_str(true, b) {
        Ok(s) => s.len().to_i32(),
        Err(e) => e,
    }
    let err_val = match checked_str(false, b) {
        Ok(s) => s.len().to_i32(),
        Err(e) => e,
    }
    // 5 + 5 + 4 + 5 + 0 + (20 + 30 + 40) + 5 + (-7) = 107
    a.len().to_i32() +
        b.len().to_i32() +
        c.len().to_i32() +
        d.len().to_i32() +
        (dlen.to_i32() - 5) +
        t[0usize] + t[1usize] + t[2usize] +
        ok_val + err_val
}

pub fn test_views_and_mut() -> i32 {
    let s = Small { x: 11, y: 13 }
    let sv = peek_small(s)
    let mut p = Pair { left: Inner { score: 7 }, right: Inner { score: 20 }, tag: 3 }
    let lv = inner_view(p)
    let mlv = p.left_view()
    let cv = chain_view(view_of_pair(p))
    let opt_some = match maybe_inner(true, p) {
        Some(v) => v.score,
        None => -1,
    }
    let opt_none = match maybe_inner(false, p) {
        Some(v) => v.score,
        None => 5,
    }
    let p2 = Pair { left: Inner { score: 1 }, right: Inner { score: 9 }, tag: 0 }
    let (va, vb) = view_pair(p, p2)
    let read_sum = sv.x + sv.y + lv.score + mlv.score + cv.score + opt_some + opt_none + va.score + vb.score

    let mr = inner_mut(mut p)
    mr.score = 40
    let mshared = as_shared(p.right_mut())
    let after_one = mshared.score

    let (ml, mr2) = p.both_mut()
    ml.score = 10
    mr2.score = 55
    // read_sum = 11+13+7+7+7+7+5+7+9 = 73
    // after_one = 40
    // p.left.score + p.right.score = 10 + 55 = 65
    // total = 73 + 40 + 65 = 178
    read_sum + after_one + p.left.score + p.right.score
}

pub fn run_all() -> i32 {
    test_str_and_slice() + test_views_and_mut() + test_extra_views()
}
"#;

fn compile_for_width(src: &str, width: PointerWidth) -> slime_mir::Module {
    let parsed = parse(FileId(0), src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "parse errors: {:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        !hir.diagnostics.has_errors(),
        "HIR errors: {:?}",
        hir.diagnostics
    );
    let check = check_module_for_target(&hir, width);
    assert!(
        !check.diagnostics.has_errors(),
        "check errors: {:?}",
        check.diagnostics
    );
    let mut mir =
        lower_to_mir_with_profile("t05_views_parity", &hir, &check, BuildProfile::Dev)
            .unwrap_or_else(|d| panic!("lower errors: {d:?}"));
    verify_mir(&mut mir).unwrap_or_else(|d| panic!("MIR verify errors: {d:?}"));
    mir
}

#[test]
fn four_backend_parity_all_returned_view_forms() {
    let mir64 = compile_for_width(PARITY_SRC, PointerWidth::W64);
    let mir32 = compile_for_width(PARITY_SRC, PointerWidth::W32);

    // 1. VM
    let mut vm = Vm::new(&mir64);
    let vm_s = vm.call_by_name("test_str_and_slice", vec![]).expect("vm str");
    let vm_v = vm.call_by_name("test_views_and_mut", vec![]).expect("vm views");
    let vm_e = vm.call_by_name("test_extra_views", vec![]).expect("vm extra");
    let vm_all = vm.call_by_name("run_all", vec![]).expect("vm all");
    assert_eq!(vm_s, Value::I32(107), "vm str");
    assert_eq!(vm_v, Value::I32(178), "vm views");
    assert_eq!(vm_e, Value::I32(101), "vm extra");
    assert_eq!(vm_all, Value::I32(386), "vm all");

    // 2. Cranelift JIT with shadow & epoch memory verification (`--jit-verify`)
    let mut session = LiveSession::new(
        mir64.clone(),
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..Default::default()
        },
    )
    .expect("cranelift compile");
    let jit_s = session.call_by_name("test_str_and_slice", vec![]).expect("jit str");
    let jit_v = session.call_by_name("test_views_and_mut", vec![]).expect("jit views");
    let jit_e = session.call_by_name("test_extra_views", vec![]).expect("jit extra");
    let jit_all = session.call_by_name("run_all", vec![]).expect("jit all");
    assert_eq!(jit_s, Value::I32(107), "jit str");
    assert_eq!(jit_v, Value::I32(178), "jit views");
    assert_eq!(jit_e, Value::I32(101), "jit extra");
    assert_eq!(jit_all, Value::I32(386), "jit all");

    // 3. Native LLVM (-O0 and -O3) + ASan/UBSan
    let harness = r#"
        #include <stdint.h>
        extern int32_t test_str_and_slice(void);
        extern int32_t test_views_and_mut(void);
        extern int32_t test_extra_views(void);
        extern int32_t run_all(void);
        int main(void) {
            if (test_str_and_slice() != 107) return 1;
            if (test_views_and_mut() != 178) return 2;
            if (test_extra_views() != 101) return 3;
            if (run_all() != 386) return 4;
            return 0;
        }
    "#;
    for opt in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level: opt,
            ..Default::default()
        };
        let ir = emit_module(&mir64, &opts).expect("emit native LLVM");
        let out_path = std::env::temp_dir().join(format!(
            "slime_t05_native_{}_{opt:?}",
            std::process::id()
        ));
        let bin = compile_native(&ir.llvm_ir, &out_path, &opts, Some(harness))
            .expect("compile native LLVM");
        let run = Command::new(&bin.path).output().expect("run native");
        let _ = std::fs::remove_file(&bin.path);
        assert!(
            run.status.success(),
            "native {opt:?} failed: status={:?} stderr={}",
            run.status,
            String::from_utf8_lossy(&run.stderr)
        );
        if opt == OptLevel::O0 {
            let san_dir = std::env::temp_dir().join(format!("slime_t05_asan_{}", std::process::id()));
            std::fs::create_dir_all(&san_dir).expect("mkdir asan");
            let ll = san_dir.join("mod.ll");
            let main_c = san_dir.join("main.c");
            let san_bin = san_dir.join("bin");
            std::fs::write(&ll, &ir.llvm_ir).expect("write ll");
            let san_harness = format!("{}\n{harness}", include_str!("sanitizer_trap.h"));
            std::fs::write(&main_c, san_harness).expect("write main.c");
            let mut build = Command::new("clang");
            // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
            // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); run the same harness
            // uninstrumented on Windows so the parity assertions still execute.
            build.args(["-O1", "-g", "-Wno-override-module"]);
            #[cfg(not(target_os = "windows"))]
            build.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
            let build = build
                .arg(&ll)
                .arg(&main_c)
                .args(["-o"])
                .arg(&san_bin)
                .output()
                .expect("clang asan");
            assert!(
                build.status.success(),
                "clang ASan build failed:\n{}",
                String::from_utf8_lossy(&build.stderr)
            );
            let asan_opts = if cfg!(target_os = "linux") {
                "detect_leaks=1:halt_on_error=1"
            } else {
                "halt_on_error=1"
            };
            let san_run = Command::new(&san_bin)
                .env("ASAN_OPTIONS", asan_opts)
                .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
                .output()
                .expect("run asan");
            let _ = std::fs::remove_dir_all(&san_dir);
            assert!(
                san_run.status.success(),
                "ASan/UBSan failed: status={:?} stderr={}",
                san_run.status,
                String::from_utf8_lossy(&san_run.stderr)
            );
        }
    }

    // 4. Freestanding wasm32 via Node
    let wasm_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        wasm_exports: ["test_str_and_slice", "test_views_and_mut", "test_extra_views", "run_all"]
            .into_iter()
            .map(String::from)
            .collect(),
        ..Default::default()
    };
    let wasm_ir = emit_module(&mir32, &wasm_opts).expect("emit wasm LLVM");
    let wasm_path = std::env::temp_dir().join(format!("slime_t05_{}.wasm", std::process::id()));
    let wasm_obj = compile_wasm(&wasm_ir.llvm_ir, &wasm_path, &wasm_opts).expect("compile wasm");
    let node_check = r#"
        const fs = require("fs");
        const m = new WebAssembly.Module(fs.readFileSync(process.argv[1]));
        const e = new WebAssembly.Instance(m).exports;
        const got = [e.test_str_and_slice(), e.test_views_and_mut(), e.test_extra_views(), e.run_all()];
        if (got[0] !== 107 || got[1] !== 178 || got[2] !== 101 || got[3] !== 386) {
            console.error("wasm mismatch", got);
            process.exit(1);
        }
    "#;
    let node = Command::new("node")
        .arg("-e")
        .arg(node_check)
        .arg(&wasm_obj.path)
        .output()
        .expect("run node");
    let _ = std::fs::remove_file(&wasm_obj.path);
    assert!(
        node.status.success(),
        "wasm failed: {}",
        String::from_utf8_lossy(&node.stderr)
    );
}

#[test]
fn mir_verifier_rejects_local_borrow_and_undeclared_loan_return() {
    let span = Span::synthetic();
    let ref_i32 = Type::Ref {
        mutable: false,
        inner: Box::new(Type::I32),
    };

    // Case 1: local stack borrow returned despite `return_loan_shared_mask = 1`.
    let mut m1 = Module::new("local_escape");
    let mut f1 = Function::new("bad_local", ref_i32.clone(), span);
    f1.return_loan_shared_mask = 1;
    let _p = f1.add_param("p", ref_i32.clone(), false, span);
    let x = f1.add_local("x", Type::I32, false, span);
    let r = f1.add_local("r", ref_i32.clone(), false, span);
    let bb = f1.add_block();
    f1.block_mut(bb).push(Statement::Assign {
        place: Place::local(x),
        rvalue: Rvalue::Use(Operand::Const(slime_mir::ConstValue::I32(42))),
        span,
    });
    f1.block_mut(bb).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::Borrow {
            mutable: false,
            place: Place::local(x),
        },
        span,
    });
    f1.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(r)),
        span,
    });
    f1.entry_block = BlockId(0);
    m1.add_function(f1);
    let e1 = verify_module(&m1).expect_err("expected E_BORROW_ESCAPE for local borrow");
    assert!(e1.iter().any(|d| d.code == "E_BORROW_ESCAPE"), "{e1:?}");

    // Case 2: param borrow returned with `return_loan_shared_mask = 0`.
    let mut m2 = Module::new("undeclared_loan");
    let mut f2 = Function::new("bad_undeclared", ref_i32.clone(), span);
    let p = f2.add_param("p", ref_i32.clone(), false, span);
    let bb2 = f2.add_block();
    f2.block_mut(bb2).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(p)),
        span,
    });
    f2.entry_block = BlockId(0);
    m2.add_function(f2);
    let e2 = verify_module(&m2).expect_err("expected E_BORROW_ESCAPE for undeclared loan");
    assert!(e2.iter().any(|d| d.code == "E_BORROW_ESCAPE"), "{e2:?}");

    // Case 3: user-defined (non-Option_/Result_) enum storing Type::Ref must still be rejected.
    let mut m3 = Module::new("user_enum_ref");
    m3.add_enum(slime_mir::EnumDef {
        id: slime_mir::EnumId(0),
        name: "Sneaky".to_owned(),
        variants: vec![slime_mir::VariantDef {
            name: "Hold".to_owned(),
            payload: vec![ref_i32],
            span,
        }],
        is_copy: false,
        span,
    });
    let e3 = verify_module(&m3).expect_err("expected E_BORROW_ESCAPE for user enum ref payload");
    assert!(e3.iter().any(|d| d.code == "E_BORROW_ESCAPE"), "{e3:?}");

    // Case 4: mutable param ref returned when parameter is only in `return_loan_shared_mask`.
    let mut_ref_i32 = Type::Ref {
        mutable: true,
        inner: Box::new(Type::I32),
    };
    let mut m4 = Module::new("shared_mask_mut_return");
    let mut f4 = Function::new("bad_mut_mask", mut_ref_i32.clone(), span);
    f4.return_loan_shared_mask = 1;
    f4.return_loan_mut_mask = 0;
    let p4 = f4.add_param("p", mut_ref_i32, false, span);
    let bb4 = f4.add_block();
    f4.block_mut(bb4).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(p4)),
        span,
    });
    f4.entry_block = BlockId(0);
    m4.add_function(f4);
    let e4 = verify_module(&m4).expect_err("expected E_BORROW_ESCAPE for mut return on shared mask");
    assert!(e4.iter().any(|d| d.code == "E_BORROW_ESCAPE"), "{e4:?}");
}
