//! Generated Send/Sync matrix for the task contract reference classifier.

use slime_tasks::{ClosureKind, ForeignHandle, RefTy, Requirement};

fn named(name: &str, fields: Vec<(&str, RefTy)>) -> RefTy {
    RefTy::Named {
        name: name.to_owned(),
        fields: fields.into_iter().map(|(f, t)| (f.to_owned(), t)).collect(),
    }
}

fn standard_types() -> Vec<(&'static str, RefTy, bool, bool)> {
    use ClosureKind::{Fn, FnMut, FnOnce};
    use ForeignHandle::*;
    vec![
        ("unit", RefTy::Unit, true, true),
        ("bool", RefTy::Bool, true, true),
        ("i32", RefTy::Int, true, true),
        ("f64", RefTy::Float, true, true),
        ("char", RefTy::Char, true, true),
        ("String", RefTy::String, true, true),
        ("str", RefTy::Str, false, true),
        ("[i32; 4]", RefTy::Array(Box::new(RefTy::Int)), true, true),
        (
            "Vec<String>",
            RefTy::Vec(Box::new(RefTy::String)),
            true,
            true,
        ),
        (
            "Option<Ptr<i32>>",
            RefTy::Option(Box::new(RefTy::Ptr(Box::new(RefTy::Int)))),
            false,
            false,
        ),
        (
            "Result<i32, String>",
            RefTy::Result(Box::new(RefTy::Int), Box::new(RefTy::String)),
            true,
            true,
        ),
        (
            "(i32, u32)",
            RefTy::Tuple(vec![RefTy::Int, RefTy::Int]),
            true,
            true,
        ),
        (
            "(i32, MutPtr<i32>)",
            RefTy::Tuple(vec![RefTy::Int, RefTy::MutPtr(Box::new(RefTy::Int))]),
            false,
            false,
        ),
        (
            "Map<String, i32>",
            RefTy::Map(Box::new(RefTy::String), Box::new(RefTy::Int)),
            true,
            true,
        ),
        ("Set<i32>", RefTy::Set(Box::new(RefTy::Int)), true, true),
        ("table<i32>", RefTy::Table(Box::new(RefTy::Int)), true, true),
        (
            "columns<i32>",
            RefTy::Columns(Box::new(RefTy::Int)),
            true,
            true,
        ),
        ("columns view", RefTy::ColumnsView, false, false),
        (
            "Owned<String>",
            RefTy::Owned(Box::new(RefTy::String)),
            true,
            true,
        ),
        (
            "Shared<i32>",
            RefTy::Shared(Box::new(RefTy::Int)),
            true,
            true,
        ),
        (
            "Shared<Ptr<i32>>",
            RefTy::Shared(Box::new(RefTy::Ptr(Box::new(RefTy::Int)))),
            false,
            false,
        ),
        (
            "Shared<TcpStream>",
            RefTy::Shared(Box::new(RefTy::Foreign(TcpStream))),
            false,
            false,
        ),
        ("Box<i32>", RefTy::Boxed(Box::new(RefTy::Int)), true, true),
        (
            "Secret<i32>",
            RefTy::Secret(Box::new(RefTy::Int)),
            true,
            true,
        ),
        ("Id<i32>", RefTy::Id(Box::new(RefTy::Int)), true, true),
        ("Range<i32>", RefTy::Range(Box::new(RefTy::Int)), true, true),
        ("[i32]", RefTy::Slice(Box::new(RefTy::Int)), false, true),
        (
            "[Ptr<i32>]",
            RefTy::Slice(Box::new(RefTy::Ptr(Box::new(RefTy::Int)))),
            false,
            false,
        ),
        ("view i32", RefTy::View(Box::new(RefTy::Int)), false, true),
        (
            "mut i32",
            RefTy::MutView(Box::new(RefTy::Int)),
            false,
            false,
        ),
        ("Ptr<i32>", RefTy::Ptr(Box::new(RefTy::Int)), false, false),
        (
            "MutPtr<i32>",
            RefTy::MutPtr(Box::new(RefTy::Int)),
            false,
            false,
        ),
        ("dyn Trait", RefTy::DynTrait("Trait".into()), false, false),
        (
            "Box<dyn Trait>",
            RefTy::BoxDyn("Trait".into()),
            false,
            false,
        ),
        ("Fn(i32) -> i32", RefTy::Closure(Fn), false, false),
        ("FnMut(i32) -> i32", RefTy::Closure(FnMut), false, false),
        ("FnOnce(i32) -> i32", RefTy::Closure(FnOnce), false, false),
        ("fn(i32) -> i32", RefTy::FnPtr, false, false),
        (
            "Chan<String>",
            RefTy::Chan(Box::new(RefTy::String)),
            true,
            true,
        ),
        ("Chan<str>", RefTy::Chan(Box::new(RefTy::Str)), false, false),
        (
            "Lock<String>",
            RefTy::Lock(Box::new(RefTy::String)),
            true,
            true,
        ),
        (
            "Lock<MutPtr<i32>>",
            RefTy::Lock(Box::new(RefTy::MutPtr(Box::new(RefTy::Int)))),
            false,
            false,
        ),
        ("AtomicU64", RefTy::AtomicU64, true, true),
        ("AtomicBool", RefTy::AtomicBool, true, true),
        ("File", RefTy::Foreign(File), true, false),
        ("TcpListener", RefTy::Foreign(TcpListener), true, false),
        ("TcpStream", RefTy::Foreign(TcpStream), true, false),
        ("HttpReq", RefTy::Foreign(HttpReq), true, false),
        ("WsFrame", RefTy::Foreign(WsFrame), true, false),
        ("TlsServerCtx", RefTy::Foreign(TlsServerCtx), true, false),
        ("TlsClientCtx", RefTy::Foreign(TlsClientCtx), true, false),
        ("DbConn", RefTy::Foreign(DbConn), false, false),
        ("DbStmt", RefTy::Foreign(DbStmt), false, false),
        ("DbTx", RefTy::Foreign(DbTx), false, false),
        ("DbRows", RefTy::Foreign(DbRows), false, false),
        ("WsSession", RefTy::Foreign(WsSession), false, false),
        ("TlsStream", RefTy::Foreign(TlsStream), false, false),
        ("DesktopWindow", RefTy::Foreign(DesktopWindow), false, false),
        ("PickedFile", RefTy::Foreign(PickedFile), false, false),
        (
            "provider i32",
            RefTy::Provider {
                capability: "Clock".into(),
                state: Box::new(RefTy::Int),
            },
            true,
            true,
        ),
        (
            "provider Ptr",
            RefTy::Provider {
                capability: "Clock".into(),
                state: Box::new(RefTy::Ptr(Box::new(RefTy::Int))),
            },
            false,
            false,
        ),
        (
            "provider TcpStream",
            RefTy::Provider {
                capability: "Net".into(),
                state: Box::new(RefTy::Foreign(TcpStream)),
            },
            false,
            false,
        ),
        ("web worker handle", RefTy::WebWorker, true, false),
        ("gpu resource", RefTy::GpuResource, false, false),
        (
            "gpu_buf<f32>",
            RefTy::GpuBuffer(Box::new(RefTy::Float)),
            false,
            false,
        ),
        (
            "device submission String",
            RefTy::DeviceSubmission(Box::new(RefTy::String)),
            true,
            false,
        ),
        (
            "device submission gpu_buf",
            RefTy::DeviceSubmission(Box::new(RefTy::GpuBuffer(Box::new(RefTy::Float)))),
            false,
            false,
        ),
        (
            "foreign callback unsafe",
            RefTy::ForeignCallback {
                name: "tick".into(),
                thread_safe: false,
                context: None,
            },
            false,
            false,
        ),
        (
            "foreign callback safe",
            RefTy::ForeignCallback {
                name: "tick".into(),
                thread_safe: true,
                context: Some(Box::new(RefTy::Int)),
            },
            true,
            true,
        ),
        (
            "foreign callback Ptr context",
            RefTy::ForeignCallback {
                name: "tick".into(),
                thread_safe: true,
                context: Some(Box::new(RefTy::Ptr(Box::new(RefTy::Int)))),
            },
            false,
            false,
        ),
        ("map entry", RefTy::MapEntry, false, false),
        (
            "WaitEvent",
            RefTy::WaitEvent(Box::new(RefTy::Int)),
            false,
            false,
        ),
        ("iterator", RefTy::Iter(Box::new(RefTy::Int)), false, false),
        ("replay state", RefTy::Replay, false, false),
        ("generic T", RefTy::TypeParam(0), false, false),
        (
            "Packet { tag: i32, payload: str }",
            named("Packet", vec![("tag", RefTy::Int), ("payload", RefTy::Str)]),
            false,
            true,
        ),
        (
            "Packet { tag: i32, payload: Ptr }",
            named(
                "Packet",
                vec![
                    ("tag", RefTy::Int),
                    ("payload", RefTy::Ptr(Box::new(RefTy::Int))),
                ],
            ),
            false,
            false,
        ),
        (
            "enum Msg { Text(String), Raw(Ptr) }",
            RefTy::Enum {
                name: "Msg".into(),
                variants: vec![
                    ("Text".into(), vec![("text".into(), RefTy::String)]),
                    (
                        "Raw".into(),
                        vec![("raw".into(), RefTy::Ptr(Box::new(RefTy::Int)))],
                    ),
                ],
            },
            false,
            false,
        ),
    ]
}

fn outcome(ty: &RefTy) -> (bool, bool) {
    (ty.check_send().is_ok(), ty.check_sync().is_ok())
}

#[test]
fn every_standard_type_has_the_declared_send_and_sync_decision() {
    for (name, ty, want_send, want_sync) in standard_types() {
        let (got_send, got_sync) = outcome(&ty);
        assert_eq!(
            (got_send, got_sync),
            (want_send, want_sync),
            "wrong classification for {name}: send={:?} sync={:?}",
            ty.check_send().err().map(|r| r.to_string()),
            ty.check_sync().err().map(|r| r.to_string())
        );
    }
}

#[test]
fn every_pair_of_standard_types_composes_and_names_the_blocking_field() {
    let types = standard_types();
    assert!(types.len() >= 70, "standard type inventory shrank");
    let mut accepted = 0usize;
    let mut rejected = 0usize;
    for (a_name, a_ty, a_send, a_sync) in &types {
        for (b_name, b_ty, b_send, b_sync) in &types {
            let holder = named(
                "Holder",
                vec![("first", a_ty.clone()), ("second", b_ty.clone())],
            );
            let want_send = *a_send && *b_send;
            let want_sync = *a_sync && *b_sync;
            for (req, want, first_ok, _second_ok) in [
                (Requirement::Send, want_send, *a_send, *b_send),
                (Requirement::Sync, want_sync, *a_sync, *b_sync),
            ] {
                let check = match req {
                    Requirement::Send => holder.check_send(),
                    Requirement::Sync => holder.check_sync(),
                };
                if want {
                    assert!(
                        check.is_ok(),
                        "{a_name} + {b_name} unexpectedly refused for {}: {:?}",
                        req.name(),
                        check.err()
                    );
                    accepted += 1;
                } else {
                    let refusal = check.expect_err("must reject");
                    rejected += 1;
                    let text = refusal.to_string();
                    let blocking_field = if !first_ok { "first" } else { "second" };
                    assert!(
                        text.contains(blocking_field),
                        "{a_name} + {b_name} refusal did not name `{blocking_field}`: {text}"
                    );
                    assert!(
                        text.contains("Holder"),
                        "refusal did not name the owning struct: {text}"
                    );
                }
            }
        }
    }
    assert!(accepted > 0 && rejected > 0);
    eprintln!("pair matrix: accepted={accepted} rejected={rejected}");
}

#[test]
fn sharing_patterns_never_accept_a_racy_type() {
    let types = standard_types();
    let mut generated = 0usize;
    let mut accepted = 0usize;
    let mut rejected = 0usize;
    for (name, ty, send, sync) in &types {
        let patterns: Vec<(&str, RefTy, bool, bool)> = vec![
            ("move to task", ty.clone(), *send, *sync),
            ("share with task", ty.clone(), *send, *sync),
            (
                "channel payload",
                RefTy::Chan(Box::new(ty.clone())),
                *send,
                *send,
            ),
            (
                "lock payload",
                RefTy::Lock(Box::new(ty.clone())),
                *send,
                *send,
            ),
            (
                "provider state",
                RefTy::Provider {
                    capability: "Cap".into(),
                    state: Box::new(ty.clone()),
                },
                *send && *sync,
                *send && *sync,
            ),
            (
                "device submission",
                RefTy::DeviceSubmission(Box::new(ty.clone())),
                *send,
                false,
            ),
            (
                "foreign callback context",
                RefTy::ForeignCallback {
                    name: "cb".into(),
                    thread_safe: true,
                    context: Some(Box::new(ty.clone())),
                },
                *send && *sync,
                *send && *sync,
            ),
            (
                "shared value",
                RefTy::Shared(Box::new(ty.clone())),
                *send && *sync,
                *send && *sync,
            ),
            (
                "GPU transfer payload",
                RefTy::GpuBuffer(Box::new(ty.clone())),
                false,
                false,
            ),
            ("web worker endpoint", RefTy::WebWorker, true, false),
            (
                "erased closure environment",
                RefTy::Closure(ClosureKind::Fn),
                false,
                false,
            ),
        ];
        for (pattern, wrapped, want_send, want_sync) in patterns {
            generated += 1;
            let (got_send, got_sync) = outcome(&wrapped);
            if got_send || got_sync {
                accepted += 1;
            } else {
                rejected += 1;
            }
            assert_eq!(
                (got_send, got_sync),
                (want_send, want_sync),
                "pattern `{pattern}` on `{name}` produced wrong decision: send={:?} sync={:?}",
                wrapped.check_send().err().map(|r| r.to_string()),
                wrapped.check_sync().err().map(|r| r.to_string())
            );
        }
    }
    eprintln!("sharing matrix: generated={generated} accepted={accepted} rejected={rejected}");
    assert!(generated >= 700);
    assert_eq!(accepted + rejected, generated);
}

#[test]
fn refusals_name_the_blocking_field_at_any_depth_and_kind() {
    let nested = named(
        "Outer",
        vec![
            ("header", RefTy::Int),
            (
                "inner",
                named(
                    "Inner",
                    vec![
                        ("count", RefTy::Int),
                        ("blocker", RefTy::Closure(ClosureKind::Fn)),
                    ],
                ),
            ),
        ],
    );
    let text = nested.check_send().expect_err("nested Fn").to_string();
    assert!(text.contains("Outer"), "{text}");
    assert!(text.contains("inner"), "{text}");
    assert!(text.contains("Inner"), "{text}");
    assert!(text.contains("blocker"), "{text}");
    assert!(text.contains("erased closure `Fn`"), "{text}");

    let enum_ty = RefTy::Enum {
        name: "Event".into(),
        variants: vec![
            ("Ping".into(), vec![]),
            (
                "Data".into(),
                vec![
                    ("ok".to_owned(), RefTy::Int),
                    ("sock".to_owned(), RefTy::Foreign(ForeignHandle::WsSession)),
                ],
            ),
        ],
    };
    let text = enum_ty.check_send().expect_err("must reject").to_string();
    assert!(text.contains("variant `Data`"), "{text}");
    assert!(text.contains("field `sock`"), "{text}");
    assert!(text.contains("WsSession"), "{text}");

    let gpu = named(
        "Frame",
        vec![
            ("label", RefTy::String),
            ("buffer", RefTy::GpuBuffer(Box::new(RefTy::Float))),
        ],
    );
    let text = gpu.check_send().expect_err("must reject").to_string();
    assert!(text.contains("field `buffer`"), "{text}");
    assert!(text.contains("GPU buffer"), "{text}");

    let provider = named(
        "Context",
        vec![
            ("clock", RefTy::Foreign(ForeignHandle::TcpStream)),
            ("worker", RefTy::WebWorker),
        ],
    );
    let text = provider.check_sync().expect_err("must reject").to_string();
    assert!(text.contains("field `clock`"), "{text}");
    assert!(text.contains("TcpStream"), "{text}");
    assert!(text.contains("not Sync"), "{text}");

    let callback = RefTy::ForeignCallback {
        name: "on_frame".into(),
        thread_safe: true,
        context: Some(Box::new(RefTy::MutPtr(Box::new(RefTy::Int)))),
    };
    let text = callback.check_send().expect_err("must reject").to_string();
    assert!(text.contains("foreign callback `on_frame`"), "{text}");
    assert!(text.contains("field `context`"), "{text}");
    assert!(text.contains("MutPtr"), "{text}");
}
