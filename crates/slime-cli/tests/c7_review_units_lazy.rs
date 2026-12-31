//! Per-unit reuse remains selective after an unrelated unsplit build.
use slime_lsp::json::{parse_json, JsonValue};
use std::{fs, io, process::Command};

#[test]
fn change_one_leaf_after_an_unsplit_build() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("slime_lazy_units_{}", std::process::id()));
    fs::create_dir(&root)?;
    let cache = root.join("cache");
    let src = root.join("program.slime");
    let program = |factor| {
        format!(
            "fn scale(x: i32) -> i32 {{ x * {factor} }}\n\
             fn twice(x: i32) -> i32 {{ x + x }}\n\
             fn down(x: i32) -> i32 {{ x - 1 }}\n\
             fn up(x: i32) -> i32 {{ x + 1 }}\n\
             pub fn main() -> i32 {{ scale(twice(down(up(5)))) }}\n"
        )
    };
    let build = |units: &str, expected: &[u8]| -> io::Result<JsonValue> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_slime"));
        for name in [
            "CPATH",
            "C_INCLUDE_PATH",
            "CPLUS_INCLUDE_PATH",
            "OBJC_INCLUDE_PATH",
            "OBJCPLUS_INCLUDE_PATH",
            "CLANG_CONFIG_FILE_SYSTEM_DIR",
            "CLANG_CONFIG_FILE_USER_DIR",
            "CLANG_NO_DEFAULT_CONFIG",
            "CCC_OVERRIDE_OPTIONS",
            "COMPILER_PATH",
            "GCC_EXEC_PREFIX",
            "LIBRARY_PATH",
        ] {
            command.env_remove(name);
        }
        let result = command
            .current_dir(&root)
            .env("SLIME_CACHE_DIR", &cache)
            .args([
                "build",
                "program.slime",
                "--target",
                "native",
                "--dev",
                "--out",
                "out",
                "--json",
                "--codegen-units",
                units,
                "--reuse",
            ])
            .output()?;
        assert!(result.status.success(), "{result:?}");
        let exe = root
            .join("out")
            .join(format!("program{}", std::env::consts::EXE_SUFFIX));
        let ran = Command::new(exe).output()?;
        assert!(ran.status.success(), "{ran:?}");
        let stdout = String::from_utf8(ran.stdout).expect("native stdout");
        assert_eq!(stdout.replace("\r\n", "\n").as_bytes(), expected);
        Ok(parse_json(std::str::from_utf8(&result.stdout).expect("UTF-8")).expect("JSON"))
    };
    let hits = |r: &JsonValue| r.get("reused_units").and_then(JsonValue::as_u64);
    fs::write(&src, program(3))?;
    let first = build("3", b"30\n")?;
    let count = first
        .get("codegen_units")
        .and_then(JsonValue::as_u64)
        .expect("split");
    assert!(count >= 2);
    assert_eq!(hits(&first), Some(0));
    assert_eq!(hits(&build("3", b"30\n")?), Some(count));
    fs::write(&src, program(4))?;
    let single = build("auto", b"40\n")?;
    assert_eq!(hits(&single), None);
    assert_eq!(hits(&build("3", b"40\n")?), Some(count - 1));
    assert_eq!(hits(&build("3", b"40\n")?), Some(count));
    fs::remove_dir_all(root)
}
