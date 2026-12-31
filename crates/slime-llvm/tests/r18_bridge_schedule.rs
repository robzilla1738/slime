//! A large network bridge and store must be able to compile together even
//! when their original inputs occupy different groups of four.
use slime_llvm::CodegenError;
use std::{fs, process::Command};

#[path = "../src/runtime/driver/runtime_objects.rs"]
mod runtime_objects;

#[test]
fn compiler_diagnostics_follow_input_order_when_a_larger_file_fails_first() {
    let dir = std::env::temp_dir().join(format!("slime bridge errors {}", std::process::id()));
    fs::create_dir_all(&dir).expect("create error fixture");
    let inputs = [dir.join("first.c"), dir.join("second.c")];
    fs::write(&inputs[0], "#error first_diagnostic\n").expect("write first failing source");
    fs::write(&inputs[1], "#error second_much_larger_diagnostic\n")
        .expect("write second failing source");
    assert_eq!(runtime_objects::compile_order(&inputs), [1, 0]);
    let err = runtime_objects::compile(
        &Command::new("clang"),
        &dir,
        &inputs,
        &[],
        &[],
        false,
        false,
    )
    .expect_err("clang must reject the invalid sources");
    assert!(format!("{err:?}").contains("first_diagnostic"), "{err:?}");
}

#[test]
fn heavy_sources_start_first_and_objects_stay_in_link_order() {
    let dir = std::env::temp_dir().join(format!("slime bridge schedule {}", std::process::id()));
    fs::create_dir_all(&dir).expect("create bridge fixture");
    let inputs: Vec<_> = [1, 2, 3, 90, 1, 1, 1, 85]
        .iter()
        .enumerate()
        .map(|(i, &length)| {
            let path = dir.join(format!("f{i}.c"));
            fs::write(
                &path,
                format!("int f{i}(void) {{ return {i}; }}{}", " ".repeat(length)),
            )
            .expect("write bridge source");
            path
        })
        .collect();
    let objects = runtime_objects::compile(
        &Command::new("clang"),
        &dir,
        &inputs,
        &[],
        &[],
        false,
        false,
    )
    .expect("compile all eight sources");
    assert_eq!(objects.len(), inputs.len());
    for (i, object) in objects.iter().enumerate() {
        let symbols = Command::new("llvm-nm")
            .arg(object)
            .output()
            .expect("read bridge symbols with llvm-nm");
        assert!(symbols.status.success());
        let name = format!("f{i}");
        assert!(String::from_utf8_lossy(&symbols.stdout)
            .split_whitespace()
            .any(|symbol| symbol.trim_start_matches('_') == name));
    }
    assert_eq!(
        runtime_objects::compile_order(&inputs),
        [3, 7, 2, 1, 0, 4, 5, 6]
    );
}
