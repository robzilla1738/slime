
fn check(src: &str) -> Vec<(Option<&'static str>, String)> {
    let parsed = slime_syntax::parse(slime_diagnostics::FileId(0), src);
    assert!(!parsed.diagnostics.has_errors(), "parse: {:?}", parsed.diagnostics);
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "hir: {:?}", hir.diagnostics);
    crate::check_module(&hir)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| (d.code.map(|c| c.as_str()), d.message))
        .collect()
}

#[test]
fn structural_mutation_during_mutable_iteration_is_rejected() {
    let src = r#"
@copy
struct Particle { life: f32 }
struct Scene { particles: table<Particle> }
fn step(mut scene: Scene) {
    for id, mut p in scene.particles {
        scene.particles.remove(id)
    }
}
"#;
    let errs = check(src);
    assert!(errs.iter().any(|(c, m)| *c == Some("E0403") && m.contains("Cannot call `remove`")), "{errs:?}");
}

#[test]
fn array_iteration_reads_elements() {
    let ok = "fn total() -> i32 { let xs = [1, 2, 3]
let mut s = 0
for x in xs { s = s + x }
s }";
    assert!(check(ok).is_empty(), "{:?}", check(ok));
}
