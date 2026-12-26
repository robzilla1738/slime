//! A package whose only shader is a value function must retain both paths.
use slime_pkg::{compile_package, CompilePkgOptions, TargetKind};
use slime_vm::{Value, Vm};

#[test]
fn package_with_only_dual_functions_has_cpu_and_compute_exports() {
    let root = std::env::temp_dir().join(format!("slime_pkg_dual_{}", std::process::id()));
    std::fs::create_dir_all(root.join("src")).expect("package directory");
    std::fs::write(
        root.join("slime.toml"),
        "[package]\nname = \"dual\"\nedition = \"0.5\"\n",
    )
    .expect("manifest");
    std::fs::write(
        root.join("src/lib.slime"),
        r#"@cpu_gpu @export("square") pub fn square(x: f32) -> f32 { x * x }"#,
    )
    .expect("source");
    for target in [TargetKind::Native, TargetKind::Web] {
        let package = compile_package(
            &root,
            &CompilePkgOptions {
                target,
                ..Default::default()
            },
        )
        .expect("compile dual package");
        let gpu = package.gpu.expect("compute output");
        let bundle = slime_gpu::compile_gpu_module(&gpu, &Default::default(), &Default::default())
            .expect("shader validation");
        assert_eq!(bundle.manifest.entry_points.len(), 1);
        assert_eq!(bundle.manifest.entry_points[0].source_name, "square");
        assert_eq!(
            Vm::new(&package.mir).call_by_name("square", vec![Value::F32(7.0)]),
            Ok(Value::F32(49.0))
        );
    }
}
