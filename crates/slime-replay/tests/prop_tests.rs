#![allow(clippy::unwrap_used, missing_docs)]
use std::time::Instant;

use slime_mir::{BlockId, EnumDef, FieldDef, FuncId, Module, Span, StructDef, Type, VariantDef};
use slime_replay::*;
use slime_vm::Value;

fn sample_struct_ty() -> PropType {
    PropType::Struct {
        name: "Packet".into(),
        is_copy: true,
        fields: vec![
            ("id".into(), PropType::U32),
            ("delta".into(), PropType::I32),
            ("ratio".into(), PropType::F32),
            ("ok".into(), PropType::Bool),
        ],
    }
}

fn sample_enum_ty() -> PropType {
    PropType::Enum {
        name: "Event".into(),
        variants: vec![
            PropVariantDef {
                name: "Reset".into(),
                payload: vec![],
            },
            PropVariantDef {
                name: "Push".into(),
                payload: vec![PropType::I64, PropType::String],
            },
        ],
    }
}

#[test]
fn seeded_rng_is_deterministic_and_covers_all_types_and_edge_floats() {
    let types = vec![
        PropType::Bool,
        PropType::I8,
        PropType::I16,
        PropType::I32,
        PropType::I64,
        PropType::Isize,
        PropType::U8,
        PropType::U16,
        PropType::U32,
        PropType::U64,
        PropType::Usize,
        PropType::F32,
        PropType::F64,
        PropType::String,
        PropType::Vec(Box::new(PropType::I32)),
        PropType::Array(Box::new(PropType::U8), 4),
        sample_struct_ty(),
        sample_enum_ty(),
    ];
    let a = generate_args(&types, 0x1234_5678, 7, 16);
    let b = generate_args(&types, 0x1234_5678, 7, 16);
    assert_eq!(a, b);
    let c = generate_args(&types, 0x1234_5678, 8, 16);
    assert_ne!(a, c);

    // Check that float generator hits -0.0, subnormals, and extremes within 512 draws.
    let mut rng = SeededRng::new(99);
    let mut saw_neg_zero = false;
    let mut saw_subnormal = false;
    let mut saw_extreme = false;
    let mut saw_nan = false;
    for _ in 0..512 {
        if let PropValue::F32(v) = generate_value(&PropType::F32, &mut rng, 8) {
            if v.to_bits() == (-0.0f32).to_bits() {
                saw_neg_zero = true;
            }
            if v.is_subnormal() {
                saw_subnormal = true;
            }
            if v == f32::MAX || v == f32::MIN {
                saw_extreme = true;
            }
            if v.is_nan() {
                saw_nan = true;
            }
        }
    }
    assert!(saw_neg_zero, "expected -0.0 edge float");
    assert!(saw_subnormal, "expected subnormal edge float");
    assert!(saw_extreme, "expected extreme edge float");
    assert!(saw_nan, "expected NaN edge float");

    // Check UTF-8 validity and multi-byte scalars in generated strings.
    let mut srng = SeededRng::new(42);
    let mut saw_multibyte = false;
    for _ in 0..128 {
        if let PropValue::String(s) = generate_value(&PropType::String, &mut srng, 12) {
            if s.chars().any(|ch| ch.len_utf8() > 1) {
                saw_multibyte = true;
            }
        }
    }
    assert!(saw_multibyte, "expected multi-byte UTF-8 scalars");
}

#[test]
fn coverage_scheduler_prioritizes_novel_edges() {
    let mut sched = CoverageScheduler::new(1337);
    let types = vec![PropType::Vec(Box::new(PropType::I32))];
    let e0 = BranchEdge::from_mir(FuncId(0), BlockId(0), BlockId(1));
    let e1 = BranchEdge::from_mir(FuncId(0), BlockId(1), BlockId(2));
    let e2 = BranchEdge::from_mir(FuncId(0), BlockId(1), BlockId(3));

    assert!(sched.record_execution(1, vec![PropValue::I32(10)], &[e0]));
    assert!(!sched.record_execution(2, vec![PropValue::I32(11)], &[e0]));
    assert!(sched.record_execution(3, vec![PropValue::I32(99)], &[e0, e1, e2]));

    assert_eq!(sched.corpus_len(), 2);
    assert_eq!(sched.coverage().edge_count(), 3);
    assert_eq!(sched.edge_hit_count(e0), 3);
    assert_eq!(sched.edge_hit_count(e2), 1);

    // Entry discovering 2 new edges (index 1) must rank ahead of entry discovering 1 edge (index 0).
    let order = sched.prioritized_indices();
    assert_eq!(order[0], 1);
    assert_eq!(order[1], 0);

    // Next generated candidates remain deterministic and non-empty.
    let (_seed, candidate) = sched.next_input(&types, 8);
    assert_eq!(candidate.len(), 1);
}

#[test]
fn shrink_minimizes_ints_floats_vecs_strings_structs_and_enums_under_50ms() {
    let cfg = ShrinkConfig::default();

    // 1. Signed & unsigned integers shrink logarithmically to exact boundary.
    let t0 = Instant::now();
    let r_i64 = shrink_value(&PropValue::I64(-9_876_543_210), cfg, |v| {
        matches!(v, PropValue::I64(x) if *x <= -17 || *x >= 17)
    });
    assert!(r_i64.initial_failed && !r_i64.timed_out);
    assert_eq!(r_i64.minimized, PropValue::I64(17));
    assert!(r_i64.steps < 64, "binary shrink took too many steps: {}", r_i64.steps);

    let r_min = shrink_value(&PropValue::I64(i64::MIN), cfg, |v| {
        matches!(v, PropValue::I64(x) if *x < -100)
    });
    assert_eq!(r_min.minimized, PropValue::I64(-101));

    // Non-monotonic modular predicate (`x % 9 in 3..7`) shrinks directly to 3.
    let r_mod = shrink_value(&PropValue::Usize(2_681_551_787_055_981_711), cfg, |v| {
        matches!(v, PropValue::Usize(x) if (3..7).contains(&(*x % 9)))
    });
    assert_eq!(r_mod.minimized, PropValue::Usize(3));

    // 2. Float shrinks toward 0.0 / integer.
    let r_f64 = shrink_value(&PropValue::F64(-1234.75), cfg, |v| {
        matches!(v, PropValue::F64(x) if x.abs() >= 10.0)
    });
    assert_eq!(r_f64.minimized, PropValue::F64(10.0));

    let r_neg0 = shrink_value(&PropValue::F32(-0.0), cfg, |v| {
        matches!(v, PropValue::F32(x) if *x == 0.0)
    });
    assert!(r_neg0.minimized.bit_eq(&PropValue::F32(0.0)));

    // 3. Vec shrinks to minimal failing 2-element subsequence (stream_parser / priority_queue style).
    let mut big_vec: Vec<PropValue> = (0..200).map(|i| PropValue::I32(i % 10)).collect();
    big_vec[37] = PropValue::I32(999);
    big_vec[163] = PropValue::I32(-500);
    let r_vec = shrink_value(&PropValue::Vec(big_vec), cfg, |v| {
        if let PropValue::Vec(items) = v {
            let has_hi = items.iter().any(|x| matches!(x, PropValue::I32(n) if *n >= 100));
            let has_neg = items.iter().any(|x| matches!(x, PropValue::I32(n) if *n <= -100));
            has_hi && has_neg
        } else {
            false
        }
    });
    assert_eq!(
        r_vec.minimized,
        PropValue::Vec(vec![PropValue::I32(100), PropValue::I32(-100)])
    );

    // 4. UTF-8 string shrinks without splitting multi-byte scalars.
    let r_str = shrink_value(
        &PropValue::String("héllo😀world-bad-marker€xyz".into()),
        cfg,
        |v| matches!(v, PropValue::String(s) if s.contains("bad")),
    );
    assert_eq!(r_str.minimized, PropValue::String("bad".into()));

    // 5. Struct & enum recursive field/payload shrinking.
    let s_init = PropValue::Struct {
        name: "Order".into(),
        fields: vec![
            ("qty".into(), PropValue::U32(5000)),
            ("cents".into(), PropValue::I64(999_999)),
            ("urgent".into(), PropValue::Bool(true)),
        ],
    };
    let r_struct = shrink_value(&s_init, cfg, |v| {
        if let PropValue::Struct { fields, .. } = v {
            matches!((&fields[0].1, &fields[1].1), (PropValue::U32(q), PropValue::I64(c)) if *q >= 2 && *c >= 50)
        } else {
            false
        }
    });
    assert_eq!(
        r_struct.minimized,
        PropValue::Struct {
            name: "Order".into(),
            fields: vec![
                ("qty".into(), PropValue::U32(2)),
                ("cents".into(), PropValue::I64(50)),
                ("urgent".into(), PropValue::Bool(false)),
            ],
        }
    );

    let e_init = PropValue::Enum {
        name: "Event".into(),
        variant: "Push".into(),
        variant_index: 1,
        payload: vec![PropValue::I64(8080), PropValue::String("prefix:ERR:suffix".into())],
    };
    let r_enum = shrink_value(&e_init, cfg, |v| {
        if let PropValue::Enum { payload, .. } = v {
            matches!(
                (&payload[0], &payload[1]),
                (PropValue::I64(n), PropValue::String(s)) if *n >= 42 && s.contains("ERR")
            )
        } else {
            false
        }
    });
    assert_eq!(
        r_enum.minimized,
        PropValue::Enum {
            name: "Event".into(),
            variant: "Push".into(),
            variant_index: 1,
            payload: vec![PropValue::I64(42), PropValue::String("ERR".into())],
        }
    );

    // 6. Array fixed-length element shrinking.
    let arr_init = PropValue::Array(vec![PropValue::U32(100), PropValue::U32(200), PropValue::U32(300)]);
    let r_arr = shrink_value(&arr_init, cfg, |v| {
        if let PropValue::Array(items) = v {
            let sum: u32 = items
                .iter()
                .map(|x| match x {
                    PropValue::U32(n) => *n,
                    _ => 0,
                })
                .sum();
            sum >= 15
        } else {
            false
        }
    });
    assert_eq!(
        r_arr.minimized,
        PropValue::Array(vec![PropValue::U32(0), PropValue::U32(0), PropValue::U32(15)])
    );

    // 7. Multi-arg shrink_args.
    let r_multi = shrink_args(
        &[PropValue::I32(500), PropValue::String("xx!yy".into())],
        cfg,
        |args| matches!((&args[0], &args[1]), (PropValue::I32(n), PropValue::String(s)) if *n > 3 && s.contains('!')),
    );
    assert_eq!(r_multi.minimized, vec![PropValue::I32(4), PropValue::String("!".into())]);

    let elapsed = t0.elapsed();
    assert!(elapsed.as_millis() < 50, "all shrinking tests took {:?}", elapsed);
}

#[test]
fn replay_token_round_trips_and_rejects_corruption() {
    let token = ReplayToken {
        version: REPLAY_TOKEN_VERSION,
        seed: 0xdead_beef_cafe_babe,
        case_index: 42,
        module_path: "packages/stream_parser/lib.slime".into(),
        test_name: "roundtrip \"utf8\"".into(),
        args: vec![
            PropValue::Unit,
            PropValue::Bool(true),
            PropValue::I8(-12),
            PropValue::I16(-1234),
            PropValue::I32(i32::MIN),
            PropValue::I64(i64::MIN),
            PropValue::Isize(-99),
            PropValue::U8(255),
            PropValue::U16(65535),
            PropValue::U32(u32::MAX),
            PropValue::U64(u64::MAX),
            PropValue::Usize(12345),
            PropValue::F32(-0.0),
            PropValue::F64(f64::from_bits(0x7ff8_0000_0000_1234)),
            PropValue::String("a\nb\t\"\\é😀".into()),
            PropValue::Vec(vec![PropValue::I32(1), PropValue::I32(2)]),
            PropValue::Array(vec![PropValue::U8(7), PropValue::U8(9)]),
            PropValue::Struct {
                name: "Pair".into(),
                fields: vec![("x".into(), PropValue::I32(3)), ("y".into(), PropValue::I32(4))],
            },
            PropValue::Enum {
                name: "Opt".into(),
                variant: "Some".into(),
                variant_index: 1,
                payload: vec![PropValue::String("ok".into())],
            },
        ],
    };

    let encoded = encode_replay_token(&token).expect("encode replay token");
    assert!(encoded.starts_with(REPLAY_TOKEN_PREFIX));
    let decoded = decode_replay_token(&encoded).expect("decode replay token");
    assert_eq!(decoded, token);

    // Reject wrong prefix, flipped byte, truncation, and invalid base64url chars.
    assert!(decode_replay_token("wrong-prefix:abc").is_err());
    assert!(decode_replay_token(&encoded[..encoded.len() - 1]).is_err());
    let mut tampered = encoded.clone().into_bytes();
    let idx = REPLAY_TOKEN_PREFIX.len() + 8;
    tampered[idx] = if tampered[idx] == b'A' { b'B' } else { b'A' };
    assert!(decode_replay_token(&String::from_utf8(tampered).unwrap()).is_err());
    assert!(decode_replay_token(&format!("{REPLAY_TOKEN_PREFIX}***")).is_err());
}

#[test]
fn prop_value_round_trips_through_vm_values() {
    let mut module = Module::new("prop_vm");
    let sp = Span::new(0, 0, 1);
    module.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "Packet".into(),
        fields: vec![
            FieldDef { name: "id".into(), ty: Type::U32, span: sp, default_value: None },
            FieldDef { name: "delta".into(), ty: Type::I32, span: sp, default_value: None },
            FieldDef { name: "ratio".into(), ty: Type::F32, span: sp, default_value: None },
            FieldDef { name: "ok".into(), ty: Type::Bool, span: sp, default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp,
    });
    module.add_enum(EnumDef {
        id: slime_mir::EnumId(0),
        name: "Event".into(),
        variants: vec![
            VariantDef { name: "Reset".into(), payload: vec![], span: sp },
            VariantDef { name: "Push".into(), payload: vec![Type::I64, Type::U32], span: sp },
        ],
        is_copy: true,
        span: sp,
    });

    let p = PropValue::Struct {
        name: "Packet".into(),
        fields: vec![
            ("id".into(), PropValue::U32(9)),
            ("delta".into(), PropValue::I32(-4)),
            ("ratio".into(), PropValue::F32(-0.0)),
            ("ok".into(), PropValue::Bool(true)),
        ],
    };
    let vm_val = p.to_vm_value(&module, true).expect("to_vm_value");
    let back = PropValue::from_vm_value(&vm_val, &sample_struct_ty(), &module).expect("from_vm_value");
    assert_eq!(back, p);

    let s = PropValue::String("héllo".into());
    let vm_s = s.to_vm_value(&module, true).expect("string to_vm_value");
    assert!(matches!(vm_s, Value::Array(_)));
    let back_s = PropValue::from_vm_value(&vm_s, &PropType::String, &module).expect("string from_vm_value");
    assert_eq!(back_s, s);
}

#[test]
fn render_regression_test_emits_standalone_slime_block() {
    let token = ReplayToken {
        version: REPLAY_TOKEN_VERSION,
        seed: 7,
        case_index: 3,
        module_path: "std/collections.slime".into(),
        test_name: "ring_bound".into(),
        args: vec![
            PropValue::Vec(vec![PropValue::I32(10), PropValue::I32(-2)]),
            PropValue::String("hi\n\"é\"".into()),
            PropValue::U64(42),
        ],
    };
    let rendered = render_regression_test(&token, &["items", "label", "seed"], "assert items.len() == 2usize\nassert seed == 42u64");
    assert!(rendered.starts_with("test \"regression ring_bound (seed 7, case 3)\" {\n"));
    assert!(rendered.contains("let mut items: Vec<i32> = Vec.new()"));
    assert!(rendered.contains("items.push(10)"));
    assert!(rendered.contains("items.push(-2)"));
    assert!(rendered.contains("let label: String = String.from(\"hi\\n\\\"é\\\"\")"));
    assert!(rendered.contains("let seed: u64 = 42u64"));
}
