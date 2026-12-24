//! Incremental MIR must equal a clean lowered and verified revision.

use std::collections::BTreeSet;

use slime_lower::{
    compile_source, lower_to_mir_reusing, lower_to_mir_with_profile, verify_mir,
    verify_mir_reusing, BuildProfile, MirReuse,
};

#[test]
fn reuses_shifted_verified_bodies_with_exact_source_locations() {
    let before = r#"
fn price() -> u32 { 7u32 }
fn register(value: Vec<u32>) {}
fn keep(x: u32) -> u32 {
    let value: Vec<u32> = Vec.new()
    assert x > 0u32, "positive"
    x + 1u32
}
pub fn entry() -> u32 {
    keep(price())
}
test "entry" { assert entry() > 0u32 }
"#;
    let after = before.replace("7u32", "100u32");
    let (old_hir, old_check) = compile_source(before).expect("old source checks");
    let mut old = lower_to_mir_with_profile("test.slime", &old_hir, &old_check, BuildProfile::Dev)
        .expect("old source lowers");
    verify_mir(&mut old).expect("old source verifies");
    let keep = old.functions.iter().find(|function| function.name == "keep").expect("keep MIR");
    assert!(keep.blocks.iter().flat_map(|block| &block.stmts)
        .any(|statement| matches!(statement, slime_mir::Statement::Drop { .. })));

    let (hir, check) = compile_source(&after).expect("new source checks");
    let definitions: BTreeSet<_> = hir.fns.iter()
        .filter(|(_, function)| function.name != "price")
        .map(|(id, _)| *id)
        .collect();
    let reuse = MirReuse {
        previous: &old,
        previous_hir: &old_hir,
        previous_text: before,
        text: &after,
        definitions: &definitions,
    };
    let (mut warm, reused) = lower_to_mir_reusing(
        "test.slime", &hir, &check, BuildProfile::Dev, Some(&reuse),
    ).expect("incremental source lowers");
    assert_eq!(reused.len(), 3, "all unchanged functions reuse verified MIR");
    verify_mir_reusing(&mut warm, &reused).expect("incremental source verifies");

    let mut clean = lower_to_mir_with_profile("test.slime", &hir, &check, BuildProfile::Dev)
        .expect("clean source lowers");
    verify_mir(&mut clean).expect("clean source verifies");
    assert_eq!(warm.functions, clean.functions);
    assert_eq!(warm.assertion_messages, clean.assertion_messages);
    assert_eq!(warm.entry_points, clean.entry_points);
}
