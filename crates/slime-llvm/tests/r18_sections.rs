//! Release linking must retain just the live entry points of LLVM and C objects.
#![cfg(any(target_os = "linux", target_os = "macos"))]
use slime_llvm::{compile_native, CodegenOptions};
use slime_mir::BuildProfile;
use std::process::Command;

const IR: &str = r#"
declare i64 @slime_cap_clock_now_ns()
declare i64 @slime_cap_process_unreferenced()
@unused_r18_data = global i32 17
define i32 @unused_r18_body() {
  ret i32 18
}
define i64 @read_r18_clock() {
  %t = call i64 @slime_cap_clock_now_ns()
  ret i64 %t
}
"#;
const MAIN: &str = r#"
extern unsigned long long read_r18_clock(void);
int main(void) { return read_r18_clock() ? 0 : 1; }
"#;

#[test]
fn live_and_unused_symbols_in_the_same_input_object() {
    let tmp = std::env::temp_dir().join(format!("r18 sections {}", std::process::id()));
    std::fs::create_dir_all(&tmp).expect("create output folder");
    for profile in [BuildProfile::Dev, BuildProfile::Release] {
        let bin = tmp.join(format!("clock {profile:?}"));
        let options = CodegenOptions {
            profile,
            ..Default::default()
        };
        compile_native(IR, &bin, &options, Some(MAIN)).expect("compile clock with process bridge");
        assert!(Command::new(&bin).status().expect("run clock").success());
        let nm = Command::new("nm")
            .arg(&bin)
            .output()
            .expect("inspect symbols");
        assert!(nm.status.success());
        let symbols = String::from_utf8(nm.stdout).expect("nm text");
        for name in ["slime_cap_clock_now_ns", "read_r18_clock"] {
            assert!(symbols.contains(name), "{profile:?} lost {name}");
        }
        for name in [
            "slime_cap_clock_unix_ms",
            "unused_r18_body",
            "unused_r18_data",
        ] {
            assert_eq!(
                symbols.contains(name),
                profile == BuildProfile::Dev,
                "{profile:?} {name}"
            );
        }
    }
}
