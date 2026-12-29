//! Independent mixed ordered-index transactions across all four backends.

use std::process::Command;

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir, compile_to_mir_for_target, BuildProfile};
use slime_mir::verify_all;
use slime_vm::{Value, Vm};

const SOURCE: &str = r#"
@export
pub fn exercise() -> u32 {
    let mut reference: Vec<u64> = Vec.new()
    let mut map: Map<u64, u64> = Map.with_capacity(0usize)
    let mut set: Set<u64> = Set.with_capacity(0usize)
    let mut seed = 91847u32
    for _ in 0u32..400u32 {
        seed = seed.wrapping_mul(1664525u32).wrapping_add(1013904223u32)
        let key = (seed % 97u32).to_u64() * 4294967297u64
        let op = (seed >> 28u32) % 7u32
        let mut position = reference.len()
        for i in 0usize..reference.len() {
            if reference[i] == key { position = i; break }
        }
        let present = position < reference.len()
        assert map.contains_key(key) == present && set.contains(key) == present
        if op < 3u32 {
            if op == 0u32 { map.insert(key, key) }
            else if op == 1u32 { let _ = map.entry(key).or_insert(key) }
            else { let _ = map.entry(key).or_insert_with(|| key) }
            assert set.insert(key) != present
            if !present { reference.push(key) }
        } else if op < 5u32 {
            let old = map.remove(key)
            assert old.is_some() == present && set.remove(key) == present
            if present { assert old == reference.remove(position) }
        } else {
            let old = map.swap_remove(key)
            assert old.is_some() == present && set.swap_remove(key) == present
            if present { assert old == reference.swap_remove(position) }
        }
        assert map.len() == reference.len() && set.len() == reference.len()
        let mut i = 0usize
        for key, value in map {
            assert i < reference.len() && key == reference[i] && value == key
            i += 1usize
        }
        assert i == reference.len()
        i = 0usize
        for key in set {
            assert i < reference.len() && key == reference[i]
            i += 1usize
        }
        assert i == reference.len()
    }
    400u32
}
"#;

#[test]
fn mixed_map_set_transactions_match_dense_rows_on_all_backends() {
    let mut module = compile_to_mir("d01_review", SOURCE).expect("lower");
    verify_all(&mut module).expect("verify");
    let mut vm = Vm::new(&module);
    assert_eq!(vm.call_by_name("exercise", vec![]), Ok(Value::U32(400)));
    let mut jit = LiveSession::new(module, JitOptions::default()).expect("jit");
    assert_eq!(jit.call_by_name("exercise", vec![]).expect("jit run"), Value::U32(400));

    let output = std::env::temp_dir().join(format!("d01-review-{}", std::process::id()));
    std::fs::create_dir_all(&output).expect("output dir");
    for (target, width) in [
        (Target::Native, PointerWidth::W64),
        (Target::Wasm32, PointerWidth::W32),
    ] {
        let mut module = compile_to_mir_for_target("d01_review", SOURCE, BuildProfile::Release, width)
            .expect("release lower");
        verify_all(&mut module).expect("release verify");
        let options = CodegenOptions {
            target,
            opt_level: OptLevel::O3,
            wasm_exports: vec!["exercise".into()],
            ..Default::default()
        };
        let ir = emit_module(&module, &options).expect("emit");
        let run = match target {
            Target::Native => {
                let driver = "extern unsigned exercise(void); int main(void){return exercise()!=400u;}";
                let binary = compile_native(&ir.llvm_ir, &output.join("native"), &options, Some(driver))
                    .expect("native build");
                Command::new(binary.path).output().expect("native run")
            }
            Target::Wasm32 => {
                let binary = compile_wasm(&ir.llvm_ir, &output.join("module.wasm"), &options)
                    .expect("Wasm build");
                Command::new("node")
                    .arg("-e")
                    .arg("const e=new WebAssembly.Instance(new WebAssembly.Module(require('fs').readFileSync(process.argv[1]))).exports; require('assert').strictEqual(e.exercise(),400)")
                    .arg(binary.path)
                    .output()
                    .expect("Wasm run")
            }
        };
        assert!(run.status.success(), "{target:?}: {}", String::from_utf8_lossy(&run.stderr));
    }
}

#[test]
fn isolated_standard_map_does_not_import_itself_from_a_regular_source_file() {
    let source = format!(
        "{}\n{}",
        include_str!("../../../std/map.slime"),
        r#"pub fn exercise() -> bool {
    let mut keys: Set<u32> = Set.new()
    assert keys.insert(4u32)
    keys.remove(4u32)
}"#
    );
    let parsed = slime_syntax::parse(slime_diagnostics::FileId(0), &source);
    assert!(!parsed.diagnostics.has_errors(), "parse standard map");
    let hir = slime_hir::lower_std_module(slime_hir::ModuleId(0), "map", &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    assert_eq!(
        hir.fns
            .values()
            .filter(|function| function.name.ends_with("erase_index"))
            .count(),
        1,
        "the standalone standard module must not import itself"
    );
}
