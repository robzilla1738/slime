//! Independent review tests for PR #71 replay seq-gap and structural schema hash changes.

use slime_mir::{EnumId, FieldDef, Span, StructDef, StructId, Type};
use slime_replay::mini_json::Json;
use slime_replay::{
    struct_schema_hash_in_module, RequestArchive, RequestEvent, RequestHeader, RunEventKind,
};

fn ev(seq: u64, kind: RunEventKind) -> RequestEvent {
    RequestEvent {
        seq,
        kind,
        task_id: 0,
        request_id: "R".to_owned(),
        handle: None,
        monotonic_ns: None,
        span: None,
        callers: Vec::new(),
        payload: Json::Null,
    }
}

fn field(name: &str, ty: Type) -> FieldDef {
    FieldDef {
        name: name.to_owned(),
        ty,
        default_value: None,
        span: Span::new(0, 0, 1),
    }
}

fn sdef(id: u32, name: &str, fields: Vec<FieldDef>) -> StructDef {
    StructDef {
        id: StructId(id),
        name: name.to_owned(),
        fields,
        is_copy: false,
        is_world: false,
        span: Span::new(0, 0, 1),
    }
}

#[test]
fn reconcile_seq_gap_handles_u64_max_and_wraparound() {
    let cases: &[(&[u64], usize)] = &[
        (&[1, 2, 3], 0),
        (&[0], 1),
        (&[1, 1], 1),
        (&[2, 1], 2),
        (&[u64::MAX], 1),
        (&[u64::MAX, u64::MAX], 2),
        (&[u64::MAX, 1], 2),
        (&[u64::MAX - 1, u64::MAX], 1),
    ];
    for &(seqs, want_gap_count) in cases {
        let mut arch = RequestArchive::new(RequestHeader::default());
        arch.events = seqs
            .iter()
            .map(|&s| ev(s, RunEventKind::RequestStart))
            .collect();
        let rep = arch.reconcile();
        let seq_gaps = rep.gaps.iter().filter(|g| g.contains("seq_gap")).count();
        assert_eq!(seq_gaps, want_gap_count, "seqs={seqs:?}, gaps={:?}", rep.gaps);
        assert_eq!(rep.complete, want_gap_count == 0, "seqs={seqs:?}");
    }
}

#[test]
fn schema_hash_distinguishes_wrapped_enums_mutability_arity_and_cycles() {
    let inner_a = sdef(1, "Inner", vec![field("v", Type::I32)]);
    let inner_b = sdef(1, "Inner", vec![field("v", Type::I64)]);
    let inner_renamed = sdef(1, "Inner", vec![field("w", Type::I32)]);

    // Option/Result are represented as Type::Enum(EnumId) in slime-mir.
    let e0 = Type::Enum(EnumId(0));
    let e1 = Type::Enum(EnumId(1));
    let wrappers: &[fn(Type) -> Type] = &[
        |t| Type::Array(Box::new(t), 3),
        |t| Type::Tuple(vec![t]),
        |t| Type::Ref { mutable: false, inner: Box::new(t) },
        |t| Type::Ref { mutable: true, inner: Box::new(t) },
        |t| Type::Slice { mutable: false, elem: Box::new(t) },
        |t| Type::Slice { mutable: true, elem: Box::new(t) },
        |t| {
            Type::Ref {
                mutable: false,
                inner: Box::new(Type::Slice {
                    mutable: true,
                    elem: Box::new(Type::Tuple(vec![Type::Array(Box::new(t), 2)])),
                }),
            }
        },
    ];
    for wrap in wrappers {
        let outer = sdef(0, "Outer", vec![field("x", wrap(Type::Struct(StructId(1))))]);
        let ha = struct_schema_hash_in_module(&outer, &[outer.clone(), inner_a.clone()]);
        let hb = struct_schema_hash_in_module(&outer, &[outer.clone(), inner_b.clone()]);
        let hr = struct_schema_hash_in_module(&outer, &[outer.clone(), inner_renamed.clone()]);
        assert_ne!(ha, hb);
        assert_ne!(ha, hr);

        // Missing target struct must not panic and must differ from defined struct.
        let hm = struct_schema_hash_in_module(&outer, std::slice::from_ref(&outer));
        assert_ne!(hm, ha);

        // Option/Result (Type::Enum) wrapped inside container types.
        let oe0 = sdef(0, "OuterE", vec![field("x", wrap(e0.clone()))]);
        let oe1 = sdef(0, "OuterE", vec![field("x", wrap(e1.clone()))]);
        assert_ne!(
            struct_schema_hash_in_module(&oe0, std::slice::from_ref(&oe0)),
            struct_schema_hash_in_module(&oe1, std::slice::from_ref(&oe1))
        );
    }

    // Mutability and length/arity tags must stay distinct.
    let ref_im = sdef(0, "O", vec![field("x", Type::Ref { mutable: false, inner: Box::new(Type::I32) })]);
    let ref_mut = sdef(0, "O", vec![field("x", Type::Ref { mutable: true, inner: Box::new(Type::I32) })]);
    assert_ne!(
        struct_schema_hash_in_module(&ref_im, std::slice::from_ref(&ref_im)),
        struct_schema_hash_in_module(&ref_mut, std::slice::from_ref(&ref_mut))
    );
    let sl_im = sdef(0, "O", vec![field("x", Type::Slice { mutable: false, elem: Box::new(Type::I32) })]);
    let sl_mut = sdef(0, "O", vec![field("x", Type::Slice { mutable: true, elem: Box::new(Type::I32) })]);
    assert_ne!(
        struct_schema_hash_in_module(&sl_im, std::slice::from_ref(&sl_im)),
        struct_schema_hash_in_module(&sl_mut, std::slice::from_ref(&sl_mut))
    );
    let a2 = sdef(0, "O", vec![field("x", Type::Array(Box::new(Type::I32), 2))]);
    let a3 = sdef(0, "O", vec![field("x", Type::Array(Box::new(Type::I32), 3))]);
    assert_ne!(
        struct_schema_hash_in_module(&a2, std::slice::from_ref(&a2)),
        struct_schema_hash_in_module(&a3, std::slice::from_ref(&a3))
    );
    let t1 = sdef(0, "O", vec![field("x", Type::Tuple(vec![Type::I32]))]);
    let t2 = sdef(0, "O", vec![field("x", Type::Tuple(vec![Type::I32, Type::I32]))]);
    assert_ne!(
        struct_schema_hash_in_module(&t1, std::slice::from_ref(&t1)),
        struct_schema_hash_in_module(&t2, std::slice::from_ref(&t2))
    );

    // Mutual cycle across Tuple/Ref/Slice/Array must terminate and reflect partner changes.
    let cyc_a = sdef(
        0,
        "A",
        vec![field(
            "b",
            Type::Tuple(vec![Type::Ref {
                mutable: false,
                inner: Box::new(Type::Struct(StructId(1))),
            }]),
        )],
    );
    let cyc_b1 = sdef(
        1,
        "B",
        vec![
            field(
                "a",
                Type::Slice {
                    mutable: true,
                    elem: Box::new(Type::Array(Box::new(Type::Struct(StructId(0))), 2)),
                },
            ),
            field("tag", Type::U32),
        ],
    );
    let cyc_b2 = sdef(
        1,
        "B",
        vec![
            field(
                "a",
                Type::Slice {
                    mutable: true,
                    elem: Box::new(Type::Array(Box::new(Type::Struct(StructId(0))), 2)),
                },
            ),
            field("tag", Type::U64),
        ],
    );
    assert_ne!(
        struct_schema_hash_in_module(&cyc_a, &[cyc_a.clone(), cyc_b1]),
        struct_schema_hash_in_module(&cyc_a, &[cyc_a.clone(), cyc_b2])
    );
}
