//! Windows LLP64 and Linux LP64 must not inherit the host C data model.
use slime_llvm::{driver::link_c_entries_for_cpu, TargetCpu};

#[test]
fn wrapper_uses_target_long_width_and_matches_pointer_width() {
    for (triple, width) in [
        ("x86_64-pc-windows-msvc", 32),
        ("x86_64-pc-windows-gnu", 32),
        ("x86_64-unknown-linux-gnu", 64),
        ("aarch64-unknown-linux-gnu", 64),
    ] {
        let wrapper = format!(
            r#"
_Static_assert(sizeof(void *) == 8, "64-bit pointers");
_Static_assert(sizeof(long) * 8 == {width}, "long follows the requested ABI");
extern long identity(long);
long relay(long value) {{ return identity(value); }}
"#
        );
        let ir = format!("target triple = \"{triple}\"\ndefine i{width} @identity(i{width} %x) {{ ret i{width} %x }}\n");
        let linked = link_c_entries_for_cpu(&ir, &wrapper, TargetCpu::Generic, triple)
            .expect("link target wrapper");
        for name in ["identity", "relay"] {
            let expected = format!("i{width} @{name}(i{width}");
            assert!(
                linked
                    .lines()
                    .any(|line| line.starts_with("define ") && line.contains(&expected)),
                "{triple}: {expected}"
            );
        }
    }
}
