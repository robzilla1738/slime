//! C wrappers and Slime bodies must agree on the requested calling convention.
use slime_llvm::{driver::link_c_entries_for_cpu, targets::canonical_arch_os_env, TargetCpu};

const WRAPPER: &str = r#"
#include <stddef.h>
#include <stdint.h>
typedef struct { int64_t first; int64_t second; } Pair;
extern int64_t body(int64_t);
Pair entry(int64_t value) { return (Pair){value, body(value)}; }
"#;

fn export_for(triple: &str) -> String {
    let ir = format!(
        "target triple = \"{triple}\"\ndefine i64 @body(i64 %value) {{ ret i64 %value }}\n"
    );
    let linked = link_c_entries_for_cpu(&ir, WRAPPER, TargetCpu::Generic, triple)
        .expect("link wrapper with Slime IR");
    let effective = linked
        .lines()
        .find_map(|line| line.strip_prefix("target triple = "))
        .expect("linked module target")
        .trim_matches('"');
    assert_eq!(
        canonical_arch_os_env(effective),
        canonical_arch_os_env(triple),
        "{effective}"
    );
    assert!(
        linked
            .lines()
            .any(|line| line.starts_with("define ") && line.contains("i64 @body(")),
        "missing body"
    );
    linked
        .lines()
        .find(|line| line.starts_with("define ") && line.contains("@entry("))
        .expect("C entry point")
        .to_owned()
}

#[test]
fn win64_returns_a_pair_in_caller_storage() {
    for triple in ["x86_64-pc-windows-gnu", "x86_64-pc-windows-msvc"] {
        let entry = export_for(triple);
        assert!(entry.contains("sret("), "{entry}");
    }
}

#[test]
fn sysv_returns_a_pair_in_registers() {
    let entry = export_for("x86_64-unknown-linux-gnu");
    assert!(entry.contains("{ i64, i64 } @entry("), "{entry}");
}
