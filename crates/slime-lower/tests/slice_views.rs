//! Slice operations must use the same backing storage and bounds in every backend.
use slime_check::PointerWidth;
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_lower::{compile_to_mir_for_target, BuildProfile};
use slime_mir::{verify_all, TrapCode};
use slime_vm::{Value, Vm, VmError};

const SOURCE: &str = r#"
    fn first(xs: [u32]) -> u32 { xs[0] }
    fn add(mut x: u32, y: u32) { x += y }
    fn edit(mut xs: [u32]) -> u32 {
        match xs.split_at_mut(2usize) {
            Some((mut a, mut b)) => {
                a.fill(3u32)
                b.copy_from(a)
                b[1] = 7u32
                b.swap(0usize, 1usize)
                first(b)
            },
            None => 0u32
        }
    }
    pub fn exercise() -> u32 {
        let mut xs = [1u32, 2u32, 3u32, 4u32]
        let n = edit(mut xs)
        add(mut xs[0usize], xs[2usize])
        let mid = xs[1usize..=2usize]
        match mid.split_at(1usize) {
            Some((a, b)) => xs[0] + n + first(a) + first(b) + xs[3],
            None => 0u32
        }
    }
    pub fn edges() -> u32 {
        let a = [1u32, 2u32]
        let n = match a.get(5usize) { Some(x) => x, None => 9u32 }
        match a.split_at(2usize) {
            Some((left, right)) => {
                if right.len() != 0usize { return 0u32 }
                match left[0usize..1usize].get(0usize) { Some(x) => x + n, None => 0u32 }
            },
            None => 0u32
        }
    }
    pub fn reversed() -> usize {
        let a = [1u32, 2u32]
        a[2usize..1usize].len()
    }
    pub fn past_end() -> usize {
        let a = [1u32, 2u32]
        a[0usize..=2usize].len()
    }
    pub fn unequal() {
        let mut a = [1u32, 2u32]
        let b = [2u32]
        a.copy_from(b)
    }
    struct S { v: vec3 }
    pub fn swizzle() -> u32 {
        let mut s = S { v: vec3(1.0, 2.0, 3.0) }
        s.v.xy = s.v.yx
        s.v.xz += vec2(3.0, 4.0)
        (s.v.x * 100.0 + s.v.y * 10.0 + s.v.z).round_i32().to_u32()
    }
"#;

#[test]
fn disjoint_writes_and_checked_views() {
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut mir = compile_to_mir_for_target("views", SOURCE, BuildProfile::Release, width)
            .expect("lower");
        verify_all(&mut mir).expect("verify");
        let mut vm = Vm::new(&mir);
        let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
        for (name, result) in [("exercise", 30), ("edges", 10), ("swizzle", 517)] {
            assert_eq!(
                vm.call_by_name(name, vec![]),
                Ok(Value::U32(result)),
                "{name}"
            );
            assert_eq!(
                jit.call_by_name(name, vec![]).expect(name),
                Value::U32(result)
            );
        }
        for name in ["reversed", "past_end", "unequal"] {
            assert!(
                matches!(
                    vm.call_by_name(name, vec![]),
                    Err(VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        ..
                    })
                ),
                "{name}"
            );
            assert!(
                matches!(
                    jit.call_by_name(name, vec![]),
                    Err(CraneliftError::Trap {
                        code: TrapCode::OutOfBounds,
                        ..
                    })
                ),
                "{name}"
            );
        }
    }
}

#[test]
fn reject_aliases_and_illegal_writes() {
    for (body, code) in [
        // Direct `a[0usize..1usize].fill(2u32)` on `mut a: [u32]` is a legal scoped
        // exclusive reborrow (`slime-check/src/calls/methods.rs:315-321`), whereas
        // filling an already-bound range view must still fail with E0405.
        ("let b = a[0usize..1usize]; b.fill(2u32)", "E0405"),
        ("let mut b = a[0usize..1usize]; b[0] = 3u32", "E0405"),
        (
            "match a.split_at_mut(1usize) { Some((x,y)) => a[0], None => 0u32 }",
            "E0404",
        ),
        ("a.copy_from(a)", "E0404"),
        ("let mut v: Vec<u32> = Vec.new(); v.push(1u32); let mut view = v.as_mut_slice(); match view.split_at_mut(1usize) { Some((mut left, mut right)) => { v.push(2u32); left[0usize] }, None => 0u32 }", "E0404"),
        ("match a.split_at_mut(1usize) { Some((mut x, mut y)) => { let z = x[0usize..1usize]; x.fill(2u32); z[0] }, None => 0u32 }", "E0409"),
        ("let mut v = vec2(1.0, 2.0); v.xx = v", "E0306"),
    ] {
        let src = format!("fn bad(mut a: [u32]) {{ {body}; }}");
        let errors = slime_lower::compile_source(&src).expect_err(body);
        assert!(
            errors
                .iter()
                .any(|d| d.code.is_some_and(|c| c.as_str() == code)),
            "{body} {errors:?}"
        );
    }
}

#[test]
fn split_result_cannot_outlive_local_storage() {
    let src = "fn escape() -> Option<([u32], [u32])> { let a = [1u32, 2u32]; a.split_at(1usize) }";
    let errors = slime_lower::compile_source(src).expect_err("escaping pair");
    assert!(errors
        .iter()
        .any(|d| d.code.is_some_and(|c| c.as_str() == "E0409")));
}

#[test]
fn slice_context_coerces_each_selected_array_before_joining() {
    let source = concat!(
        include_str!("../../../apps/apex_vela/notes/repros/one_glyph_array_length.slime"),
        r#"
        pub fn selected(on: bool) -> u32 {
            let a = [1u8, 255u8]
            let b = [3u8, 4u8, 5u8]
            let s: [u8] = if on { a } else { b }
            s[s.len() - 1usize].to_u32()
        }
        pub fn empty(on: bool) -> u32 { width(if on { [] } else { [2u8] }) }
        "#
    );
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut mir = compile_to_mir_for_target("views", source, BuildProfile::Release, width)
            .expect("lower");
        verify_all(&mut mir).expect("verify");
        check_llvm_branches(&mir, width);
        let mut vm = Vm::new(&mir);
        let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
        for (name, left, right) in [("go", 2, 3), ("selected", 255, 5), ("empty", 0, 1)] {
            for (on, result) in [(true, left), (false, right)] {
                let args = vec![Value::Bool(on)];
                assert_eq!(
                    vm.call_by_name(name, args.clone()),
                    Ok(Value::U32(result)),
                    "{name}"
                );
                assert_eq!(
                    jit.call_by_name(name, args).expect(name),
                    Value::U32(result)
                );
            }
        }
    }
}

#[test]
fn conditional_views_require_a_shared_slice_context_and_live_storage() {
    for (source, code) in [
        ("fn bad(b: bool) { let x = if b { [1u8] } else { [2u8, 3u8] } }", "E0301"),
        ("fn bad(b: bool) { let x: [u8] = if b { [1u8] } else { [2u32] } }", "E0301"),
        ("fn bad(b: bool) -> [u8] { if b { [1u8] } else { [2u8, 3u8] } }", "E0409"),
        ("fn bad(b: bool) -> u8 { let mut a = [1u8]; let v: [u8] = if b { [1u8, 2u8] } else { a }; a[0] = 4u8; v[0] }", "E0409"),
        ("fn use_both(x: [u8], mut a: [u8]) {} fn bad(b: bool) { let mut a = [1u8]; use_both(if b { a } else { [2u8, 3u8] }, mut a) }", "E0404"),
        ("fn write(mut a: [u8]) { a[0] = 5u8 } fn bad(b: bool) { write(mut if b { [1u8] } else { [1u8, 2u8] }) }", "E0405"),
    ] {
        let errors = slime_lower::compile_source(source).expect_err(source);
        assert!(errors.iter().any(|d| d.code.is_some_and(|c| c.as_str() == code)), "{source} {errors:?}");
    }
}

fn check_llvm_branches(mir: &slime_mir::Module, width: PointerWidth) {
    use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
    use std::process::Command;

    let wasm = width == PointerWidth::W32;
    let opts = CodegenOptions {
        target: if wasm { Target::Wasm32 } else { Target::Native },
        opt_level: OptLevel::O3,
        wasm_exports: ["go", "selected", "empty"].map(String::from).into(),
        ..Default::default()
    };
    let ir = emit_module(mir, &opts).expect("emit LLVM");
    let path = std::env::temp_dir().join(format!("apex_views_{}", std::process::id()));
    let output = if wasm {
        let obj = compile_wasm(&ir.llvm_ir, &path.with_extension("wasm"), &opts).expect("Wasm");
        let check = r#"
            const m = new WebAssembly.Module(require("fs").readFileSync(process.argv[1]));
            const e = new WebAssembly.Instance(m).exports;
            require("node:assert/strict").deepEqual(
                [e.go(1), e.go(0), e.selected(1), e.selected(0), e.empty(1), e.empty(0)],
                [2, 3, 255, 5, 0, 1]);
        "#;
        Command::new("node")
            .arg("-e")
            .arg(check)
            .arg(obj.path)
            .output()
    } else {
        let harness = r#"
            extern unsigned go(_Bool), selected(_Bool), empty(_Bool);
            int main(void) {
                return go(1)!=2 || go(0)!=3 || selected(1)!=255 || selected(0)!=5 ||
                    empty(1)!=0 || empty(0)!=1;
            }
        "#;
        let bin = compile_native(&ir.llvm_ir, &path, &opts, Some(harness)).expect("native");
        Command::new(bin.path).output()
    }
    .expect("run compiled branches");
    assert!(
        output.status.success(),
        "{width:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn mutable_range_loans_require_exclusive_writable_storage() {
    for (body, code) in [
        ("pair(mut m[0usize..=2usize], mut m[2usize..4usize])", "E0404"),
        ("copy(mut m[1usize..3usize], m[2usize..])", "E0404"),
        ("copy(mut m[i..3usize], m[1usize..2usize])", "E0404"),
        ("let mut v: Vec<u32> = Vec.new(); let mut s = v.as_mut_slice(); pair(mut s[..1usize], mut v[..1usize])", "E0404"),
        ("let s = m[2usize..]; copy(mut m[1usize..3usize], s)", "E0404"),
        ("fill(mut [1u32, 2u32][0usize..1usize])", "E0405"),
        ("let mut s = m[1usize..3usize]; fill(mut s[0usize..])", "E0405"),
        ("let a = [1u32, 2u32]; fill(mut a[0usize..1usize])", "E0405"),
        ("let s = m[1usize..]; fill(mut m[1usize..2usize]); let x = s[0]", "E0409"),
    ] {
        let src = format!("fn pair(mut a: [u32], mut b: [u32]) {{}}\nfn copy(mut a: [u32], b: [u32]) {{}}\nfn fill(mut a: [u32]) {{}}\nfn bad(mut m: [u32], i: usize) {{ {body}; }}");
        let errors = slime_lower::compile_source(&src).expect_err(body);
        assert!(errors.iter().any(|d| d.code.is_some_and(|c| c.as_str() == code)), "{body}: {errors:?}");
    }
}

#[test]
fn collection_view_before_later_growth_keeps_its_shared_loan() {
    let source = r#"
fn first(a: [u32], n: u32) -> u32 { a[0usize] + n }
fn grow(mut v: Vec<u32>) -> u32 { v.push(9u32); 0u32 }
fn bad() -> u32 {
    let mut v: Vec<u32> = Vec.new()
    v.push(7u32)
    first(v, grow(mut v))
}
"#;
    let mut mir = compile_to_mir_for_target("loan_order", source, BuildProfile::Dev, PointerWidth::W64)
        .expect("lower");
    let errors = verify_all(&mut mir).expect_err("later growth conflicts with earlier shared view");
    assert!(errors.iter().any(|error| error.code == "E_ALIAS_CONFLICT"), "{errors:?}");
}

#[test]
fn range_window_rejects_intervening_mutation_of_backing_storage() {
    let header = r#"
fn count(a: [u32], n: u32) -> u32 { a.len().to_u32() + n }
fn count_mut(mut a: [u32], n: u32) -> u32 { a.len().to_u32() + n }
fn copy(b: [u32], n: u32, mut a: [u32]) -> u32 { a[0usize] = b[0usize] + n; a[0usize] }
fn pair_scalar(mut a: u32, n: u32) -> u32 { a + n }
fn grow(mut v: Vec<u32>) -> u32 { v.push(8u32); 0u32 }
fn overwrite(mut m: [u32]) -> u32 { m[0usize] = 9u32; 0u32 }
fn bump(mut x: u32) -> u32 { x = 9u32; 1u32 }
fn call_cb(f: fn([u32], u32) -> u32, mut v: Vec<u32>) -> u32 { f(v[..], grow(mut v)) }
"#;
    for body in [
        "count(v[..], grow(mut v))",
        "count(v[0usize..2usize], grow(mut v))",
        "count_mut(mut v[..], grow(mut v))",
        "count_mut(mut v[0usize..2usize], grow(mut v))",
        "count(v[..], { v.push(8u32); 0u32 })",
        "copy(v[2usize..4usize], grow(mut v), mut v[..2usize])",
        "count(m[..], overwrite(mut m))",
        "pair_scalar(mut x, bump(mut x))",
        "call_cb(|a, n| a.len().to_u32() + n, mut v)",
    ] {
        let source = format!(
            "{header}\nfn bad() -> u32 {{ let mut v: Vec<u32> = Vec.new(); v.push(7u32); let mut m = [1u32, 2u32]; let mut x = 2u32; {body} }}"
        );
        let rejected = match compile_to_mir_for_target("window_loan", &source, BuildProfile::Dev, PointerWidth::W64) {
            Err(diags) => diags.iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E0404")),
            Ok(mut mir) => verify_all(&mut mir)
                .err()
                .is_some_and(|errs| errs.iter().any(|e| e.code == "E_ALIAS_CONFLICT")),
        };
        assert!(rejected, "expected conflicting-loan rejection for: {body}");
    }
}

#[test]
fn grow_before_vec_window_and_disjoint_vec_windows_remain_valid() {
    let source = r#"
fn count(a: [u32], n: u32) -> u32 { a.len().to_u32() + n }
fn pair(mut a: [u32], mut b: [u32]) { a[0usize] = 5u32; b[0usize] = 6u32 }
fn copy(b: [u32], mut a: [u32]) { a.copy_from(b) }
fn copy_with_len(b: [u32], n: u32, mut a: [u32]) -> u32 { a.copy_from(b); n }
fn grow(mut v: Vec<u32>) -> u32 { v.push(8u32); 0u32 }
pub fn grow_first() -> u32 {
    let mut v: Vec<u32> = Vec.new()
    v.push(7u32)
    count(n: grow(mut v), a: v[..])
}
pub fn disjoint_vec() -> u32 {
    let mut v: Vec<u32> = Vec.new()
    v.push(1u32); v.push(2u32); v.push(3u32); v.push(4u32)
    pair(mut v[0usize..2usize], mut v[2usize..4usize])
    let n = copy_with_len(v[2usize..4usize], v.len().to_u32(), mut v[..2usize])
    copy(v[2usize..4usize], mut v[..2usize])
    n * 10000u32 + v[0usize] * 1000u32 + v[1usize] * 100u32 + v[2usize] * 10u32 + v[3usize]
}
"#;
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut mir = compile_to_mir_for_target("window_ok", source, BuildProfile::Release, width)
            .expect("lower");
        verify_all(&mut mir).expect("verify");
        let mut vm = Vm::new(&mir);
        let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
        for (name, expected) in [("grow_first", 2), ("disjoint_vec", 46464)] {
            assert_eq!(vm.call_by_name(name, vec![]), Ok(Value::U32(expected)), "{name} {width:?}");
            assert_eq!(jit.call_by_name(name, vec![]).expect(name), Value::U32(expected), "{name} {width:?}");
        }
    }
}
