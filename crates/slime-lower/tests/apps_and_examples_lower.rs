//! Integration test lowering the golden examples and `apps/*/*.slime`
//! through `compile_source -> lower_to_mir -> slime_mir::verify_all`, plus
//! `lower_to_gpu` (where `@gpu` is present) and `lower_to_interop` (where `@export` is present),
//! and executing synthesized `test` functions in `slime-vm`.

use std::fs;
use std::path::PathBuf;

use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_lower::{compile_source, lower_to_gpu, lower_to_interop, lower_to_mir};
use slime_mir::verify_all;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

#[test]
fn lowers_and_verifies_all_examples_and_flagship_apps() {
    let files = [
        ("examples/01_hello_math.slime", false, false),
        ("examples/02_particle_arena.slime", true, false),
        ("examples/03_audio_synth.slime", false, false),
        ("examples/04_landing_flight.slime", false, false),
        ("examples/05_web_physics_lib.slime", false, true),
        ("examples/06_indexed_mesh.slime", false, true),
        ("apps/slime_asteroids/main.slime", true, true),
        ("apps/slime_synth/main.slime", true, true),
        ("apps/slime_physics_widget/lib.slime", false, true),
    ];

    let root = repo_root();
    let mut failures = Vec::new();

    for (rel, expect_gpu, expect_interop) in files {
        let path = root.join(rel);
        let src = fs::read_to_string(&path).expect("file readable");
        let name = rel.replace('/', "_").replace(".slime", "");

        let (hir, check) = match compile_source(&src) {
            Ok(v) => v,
            Err(diags) => {
                failures.push(format!("[{rel}] compile_source failed: {diags:?}"));
                continue;
            }
        };

        // 1. HIR -> MIR + full static verification (verify_module, ownership/drops, no_alloc, gpu).
        match lower_to_mir(&name, &hir, &check) {
            Ok(mut mir) => {
                if let Err(diags) = verify_all(&mut mir) {
                    failures.push(format!("[{rel}] MIR verify_all failed:\n{diags:#?}"));
                } else {
                    struct TestCaps<'m> {
                        replay: slime_replay::ReplayCapabilityProvider<'m>,
                    }
                    impl<'m> slime_vm::CapabilityProvider for TestCaps<'m> {
                        fn call(
                            &mut self,
                            cap: &str,
                            method: &str,
                            args: &[slime_vm::Value],
                        ) -> Result<slime_vm::Value, slime_mir::TrapCode> {
                            if cap == "Replay" {
                                return self.replay.call(cap, method, args);
                            }
                            if cap == "Gpu" {
                                return Ok(slime_vm::Value::Unit);
                            }
                            Err(slime_mir::TrapCode::MissingCapability)
                        }
                    }
                    // Run ALL lowered `test` blocks directly in `slime-vm` (incl. Replay & Gpu.Null)!
                    let test_names: Vec<String> = mir
                        .functions
                        .iter()
                        .filter(|f| f.name.starts_with("__test_"))
                        .map(|f| f.name.clone())
                        .collect();
                    let mut passed_tests = 0usize;
                    for tname in &test_names {
                        let mut caps = TestCaps {
                            replay: slime_replay::ReplayCapabilityProvider::new(&mir),
                        };
                        let mut vm = slime_vm::Vm::new(&mir);
                        match vm.call_by_name_with_caps(tname, Vec::new(), &mut caps, None) {
                            Ok(_) => passed_tests += 1,
                            Err(e) => {
                                failures.push(format!("[{rel}] vm test {tname} failed: {e}"));
                            }
                        }
                    }
                    println!(
                        "[{rel}] MIR verified OK ({passed_tests}/{} tests executed in VM)",
                        test_names.len()
                    );
                }
            }
            Err(diags) => {
                failures.push(format!("[{rel}] lower_to_mir failed: {diags:?}"));
            }
        }

        // 2. GPU shader lowering + strict Naga validation across WGSL/SPIR-V/MSL/HLSL.
        if expect_gpu {
            match lower_to_gpu(&name, &hir, &check) {
                Ok(gpu) => {
                    if let Err(e) =
                        compile_gpu_module(&gpu, &BackendLimits::default(), &CompileOptions::default())
                    {
                        failures.push(format!("[{rel}] Naga compile failed: {e}"));
                    }
                }
                Err(diags) => {
                    failures.push(format!("[{rel}] lower_to_gpu failed: {diags:?}"));
                }
            }
        }

        // 3. Interop ABI lowering + validation.
        if expect_interop {
            if let Err(diags) = lower_to_interop(&name, &hir, &check) {
                failures.push(format!("[{rel}] lower_to_interop failed: {diags:?}"));
            }
        }
    }

    if !failures.is_empty() {
        panic!(
            "{} file(s) failed full lowering/verification:\n\n{}",
            failures.len(),
            failures.join("\n\n")
        );
    }
}
