//! Imported aliases must denote the same value in types, ranges, patterns and expressions.
use slime_pkg::{compile_package, CompilePkgOptions, TargetKind};
use slime_vm::{Value, Vm};
use std::fs;

#[test]
fn constant_aliases_survive_linking() {
    let app = std::env::temp_dir().join(format!("slime_constants_{}", std::process::id()));
    let dep = app.join("dims");
    fs::create_dir_all(&dep).expect("fixture directory");
    fs::write(
        dep.join("slime.toml"),
        "[package]\nname = \"dims\"\nversion = \"1.0.0\"\n",
    )
    .expect("write package fixture");
    fs::write(
        dep.join("lib.slime"),
        "const BASE: u32 = 2u32\npub const COUNT: u32 = BASE * 4u32\n",
    )
    .expect("write package fixture");
    fs::write(
        app.join("slime.toml"),
        "[package]\nname = \"app\"\nversion = \"1.0.0\"\n[dependencies]\ndims = \"dims\"\n",
    )
    .expect("write package fixture");
    fs::write(
        app.join("lib.slime"),
        r#"
        use dims.{COUNT as WIDTH}
        const BASE: u32 = 1u32
        pub fn sum() -> u32 {
            let a: [u32; WIDTH] = [2u32; WIDTH]
            let mut total = BASE
            for i in 0u32..WIDTH { total += a[i] }
            total
        }
        pub fn choose(i: u32) -> u32 { match i { WIDTH => 1u32, _ => 0u32 } }
    "#,
    )
    .expect("write package fixture");
    for target in [TargetKind::Native, TargetKind::Web] {
        let pkg = compile_package(
            &app,
            &CompilePkgOptions {
                target,
                ..Default::default()
            },
        )
        .expect("link");
        let mut vm = Vm::new(&pkg.mir);
        assert_eq!(vm.call_by_name("sum", vec![]), Ok(Value::U32(17)));
        assert_eq!(
            vm.call_by_name("choose", vec![Value::U32(7)]),
            Ok(Value::U32(0))
        );
        assert_eq!(
            vm.call_by_name("choose", vec![Value::U32(8)]),
            Ok(Value::U32(1))
        );
    }
}
