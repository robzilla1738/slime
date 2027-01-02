//! Check physical collection headers across both LLVM targets.
use slime_llvm::{emit::llvm_type_size_align, Target};
use slime_mir::{type_size_align, BufferLayout, LayoutRule, Module, Type};

#[test]
fn dense_and_generational_headers_have_distinct_strides() {
    let mut m = Module::new("mixed_storage");
    let dense = m.add_table_type("dense", Type::U32);
    m.table_types[dense.index()].buffer = Some(BufferLayout { narrow_bits: None });
    let arena = m.add_table_type("arena", Type::U32);
    for (target, rule, word, bytes, table_bytes) in [
        (Target::Native, LayoutRule::Abi, 8, 24, 72),
        (Target::Wasm32, LayoutRule::Wasm32Abi, 4, 20, 48),
    ] {
        let pair = Type::Tuple(vec![Type::Table(dense), Type::Table(arena)]);
        for (ty, size) in [
            (Type::Table(dense), bytes),
            (Type::Table(arena), table_bytes),
            (Type::Array(Box::new(pair), 3), 3 * (bytes + table_bytes)),
        ] {
            assert_eq!(type_size_align(&m, &ty, rule), Some((size, word)));
            assert_eq!(llvm_type_size_align(&m, &ty, target), (size, word));
            assert_eq!(type_size_align(&m, &ty, LayoutRule::Std430), None);
        }
    }
}
