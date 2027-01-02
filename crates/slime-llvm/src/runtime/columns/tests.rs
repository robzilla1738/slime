use super::*;

#[test]
fn alternating_copy_gates_wide_loads_and_preserves_both_phases() {
    let columns = [("float".into(), Type::F32, 4), ("i64".into(), Type::I64, 8)];
    let tbaa = crate::tbaa::Tbaa::new(columns.len(), true, true, None);
    let mut ir = String::new();
    emit_alternating_compaction(&mut ir, &columns, &tbaa, 1);

    // A 63-row tail ending in a live row also has 63 changes
    // against the zero padding. Never issue the final wide load there.
    assert!(ir.contains("%alt_full = and i1 %alt_mask, %is_full"));
    assert!(ir.contains("br i1 %alt_full, label %alternating_prep, label %scatter_hdr"));
    assert!(ir.contains("%alt_loaded0 = load <8 x i32>"));
    assert!(ir.contains("%alt_loaded1 = load <8 x i64>"));
    for phase in ["i32 0, i32 2, i32 4, i32 6", "i32 1, i32 3, i32 5, i32 7"] {
        assert_eq!(ir.matches(phase).count(), columns.len());
    }
    // The vector cursor is absent from the scalar lowering. It must
    // carry neither a signed nor an unsigned overflow assumption.
    assert!(ir.contains("%alt_next = add i64 %alt_i, 4"));
}
