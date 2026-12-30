//! S01 task semantics: legal scoped borrows, refused transfers, generated matrix.
#![allow(missing_docs)]

use slime_check::{check_module_with_options, CheckResult, Edition, PointerWidth};
use slime_diagnostics::{Diagnostic, FileId};
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse_with_edition;

fn checked(source: &str) -> CheckResult {
    let parsed = parse_with_edition(FileId(0), source, Edition::V05);
    assert!(
        !parsed.diagnostics.has_errors(),
        "parse failed: {source}\n{:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        !hir.diagnostics.has_errors(),
        "hir failed: {source}\n{:?}",
        hir.diagnostics
    );
    let w32 = check_module_with_options(&hir, PointerWidth::W32, Edition::V05, None, true);
    let w64 = check_module_with_options(&hir, PointerWidth::W64, Edition::V05, None, true);
    let sig = |r: &CheckResult| {
        r.diagnostics
            .as_slice()
            .iter()
            .filter(|d| d.is_error())
            .map(|d| format!("{:?} {}", d.code.map(|c| c.as_str()), d.message))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        sig(&w32),
        sig(&w64),
        "width-dependent behavior for {source}"
    );
    w64
}

fn errors(source: &str) -> Vec<Diagnostic> {
    checked(source)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(Diagnostic::is_error)
        .collect()
}

fn assert_ok(source: &str) {
    let errors = errors(source);
    assert!(errors.is_empty(), "expected accept: {source}\n{errors:?}");
}

fn assert_error(source: &str, code: &str, needle: &str) {
    let errors = errors(source);
    assert!(
        errors
            .iter()
            .any(|e| { e.code.is_some_and(|c| c.as_str() == code) && e.message.contains(needle) }),
        "expected {code} containing `{needle}`: {source}\n{errors:?}"
    );
}

#[test]
fn legal_scoped_borrows_and_owned_transfers_are_accepted() {
    for source in [
        r#"fn f(mut data: [i32; 2]) {
            let window = data.as_slice()
            let sum = AtomicU64.new(0u64)
            tasks {
                spawn { let _ = sum.fetch_add(window[0].to_u64()) }
                spawn { let _ = sum.fetch_add(window[1].to_u64()) }
            }
            data.fill(0)
        }"#,
        r#"fn f(label: str, xs: [i32]) {
            let ch: Chan<u64> = Chan.bounded(2usize)
            let lock: Lock<u64> = Lock.new(0u64)
            let shared = Shared.new(7i32)
            let atom = AtomicBool.new(false)
            tasks {
                spawn {
                    let _n = label.len().to_u64() + xs[0].to_u64()
                    let _s = shared.get()
                    let _ = atom.swap(true)
                    let _ = ch.send(xs[0].to_u64())
                }
                spawn { let _ = lock.with(|mut v| { v += 1u64; 0i64 }) }
            }
            let _ = ch.recv()
        }"#,
        r#"fn f() {
            let ch: Chan<String> = Chan.bounded(1usize)
            tasks { spawn { let owned = String.from("owned"); let _ = ch.send(owned) } }
        }"#,
        r#"view struct Packet { tag: i32, payload: str }
        fn f(p: Packet) {
            tasks { spawn { let _n = p.tag } }
        }"#,
        r#"struct Owned { tag: i32, label: String }
        fn f(ch: Chan<Owned>, value: Owned) { let _ = ch.send(value) }"#,
        r#"fn relay<T>(ch: Chan<T>, value: T) { let _ = ch.send(value) }
        fn run(ch: Chan<String>, value: String) { relay(ch, value) }"#,
        r#"fn f() {
            tasks {
                spawn {
                    let inner = |x: i32| x + 1i32
                    let _n = inner(41i32)
                }
            }
        }"#,
        r#"fn need() -> f32 uses { Clock } { Clock.delta_secs() }
        struct Fixed { delta: f32 }
        fn f(delta: Fixed) {
            with { Clock: delta } { tasks { spawn { let _ = need() } } }
        }"#,
        r#"fn f() {
            let data = [1i32, 2i32]
            let view = data.as_slice()
            tasks {
                tasks { spawn { let _n = view[0] } }
            }
            let _m = view[1]
        }"#,
    ] {
        assert_ok(source);
    }
}

#[test]
fn refusals_name_the_blocking_field_and_reject_erased_closures() {
    assert_error(
        "struct Outer { inner: Inner }\nstruct Inner { ok: i32, blocker: FnMut(i32) -> i32 }\nfn f() { let _c: Chan<Outer> = Chan.bounded(1usize) }",
        "E0425",
        "blocker",
    );
    assert_error(
        "struct Outer { inner: Inner }\nstruct Inner { ok: i32, blocker: FnMut(i32) -> i32 }\nfn f() { let _c: Chan<Outer> = Chan.bounded(1usize) }",
        "E0425",
        "inner",
    );
    assert_error(
        "enum Msg { Text(String), Raw(Ptr<i32>) }\nfn f() { let _c: Chan<Msg> = Chan.bounded(1usize) }",
        "E0425",
        "Raw",
    );
    assert_error(
        "struct Session { id: i32, sock: WsSession }\nfn f(s: Session) { tasks { spawn { let _n = s.id } } }",
        "E0422",
        "sock",
    );
    assert_error(
        "struct Session { id: i32, sock: WsSession }\nfn f() { let _c: Chan<Session> = Chan.bounded(1usize) }",
        "E0425",
        "sock",
    );
    assert_error(
        "view struct Packet { tag: i32, payload: str }\nfn f() { let _c: Chan<Packet> = Chan.bounded(1usize) }",
        "E0425",
        "payload",
    );
    assert_error(
        "struct Frame { label: i32, buffer: gpu_buf<f32> }\nfn f() { let _c: Chan<Frame> = Chan.bounded(1usize) }",
        "E0425",
        "buffer",
    );
    assert_error(
        "@!trusted\nfn f(p: Ptr<i32>) { let g: Fn(i32) -> i32 = |x| { let _q = p\nx }; let c: Chan<Fn(i32) -> i32> = Chan.bounded(1usize)\nlet _ = c.send(g) }",
        "E0425",
        "erased closure `Fn`",
    );
    assert_error(
        "fn f() { let g: Fn(i32) -> i32 = |x| x\ntasks { spawn { let _y = g } } }",
        "E0422",
        "erased closure `Fn`",
    );
    assert_error(
        "trait T { fn g(self) -> i32 }\nstruct S { v: i32 }\nimpl T for S { fn g(self) -> i32 { self.v } }\nfn f() { let s = S { v: 1i32 }; let d: dyn T = s\ntasks { spawn { let _n = d.g() } } }",
        "E0422",
        "erased trait object",
    );
    assert_error(
        "@!trusted\nstruct P { p: Ptr<i32> }\nfn need() -> f32 uses { Clock } { Clock.delta_secs() }\nfn f(p: P) { with { Clock: p } { tasks { spawn { let _ = need() } } } }",
        "E0425",
        "p",
    );
    assert_error(
        "@gpu(compute) @workgroup_size(1) pub fn k(b: gpu_buf<f32>) { tasks { spawn { let _x = b[0] } } }",
        "E0331",
        "GPU shader",
    );
    assert_error(
        "pub fn run_bad(b: gpu_buf<f32>) { tasks { spawn { let _x = b[0] } } }",
        "E0331",
        "GPU buffer",
    );
    assert_error(
        "struct Holder { ok: i32, blocked: File }\nfn f() { let _c: Chan<Holder> = Chan.bounded(1usize) }",
        "E0425",
        "blocked",
    );
    assert_error(
        "fn f(s: str) { let sh = Shared.new(s)\ntasks { spawn { let _n = sh.get().len() } } }",
        "E0422",
        "Shared",
    );
    assert_error(
        "fn f(file: File) { let sh = Shared.new(file)\ntasks { spawn { let _x = sh } } }",
        "E0422",
        "File",
    );
    assert_error(
        "@!trusted\nstruct P { p: Ptr<i32> }\nfn need() -> f32 uses { Clock } { Clock.delta_secs() }\nfn f(p: P) { with { Clock: p } { let _ = par for i in 0i64..2i64 { let _ = need(); i } } }",
        "E0425",
        "p",
    );
    assert_error(
        "struct Frame { label: i32, buffer: gpu_buf<f32> }\npub fn run_bad_struct(fr: Frame) { tasks { spawn { let _x = fr.label } } }",
        "E0331",
        "GPU buffer",
    );
    assert_error(
        "@!trusted\nstruct P { blocker: Ptr<i32> }\nfn need() -> f32 uses { Clock } { Clock.delta_secs() }\nfn f(p: P) -> i32 { let mut out = 0i32\nwith { Clock: p } { out = { tasks { spawn { let _ = need() } }; 1i32 } }\nout }",
        "E0425",
        "blocker",
    );
    assert_error(
        "@!trusted\nstruct P { blocker: Ptr<i32> }\nfn need() -> f32 uses { Clock } { Clock.delta_secs() }\nfn f(p: P, opt: Option<i32>) -> i32 { with { Clock: p } { let Some(v) = opt else { tasks { spawn { let _ = need() } }; return 0i32 }; v } }",
        "E0425",
        "blocker",
    );
    assert_error(
        "@!trusted\nstruct P { blocker: Ptr<i32> }\nfn need() -> f32 uses { Clock } { Clock.delta_secs() }\nfn f(p: P) -> i64 { let mut total = 0i64\nwith { Clock: p } { total = par for i in 0usize..4usize { let _ = need(); i.to_i64() } }\ntotal }",
        "E0425",
        "blocker",
    );
    assert_error(
        "fn f(file: File) { par for _i in 0usize..4usize { let _x = file } }",
        "E0422",
        "File",
    );
    assert_error(
        "struct Holder { keep: i32, fhandle: File }\nfn f(h: Holder) { par for _i in 0usize..4usize { let _x = h.keep } }",
        "E0422",
        "fhandle",
    );
    assert_error(
        "struct Holder { keep: i32, fhandle: File }\n@on_cancel\nfn f(h: Holder) { tasks { spawn { let _a = h.keep }; spawn { let _b = h.keep } } }",
        "E0422",
        "fhandle",
    );
    assert_error(
        "struct Holder { keep: i32, fhandle: File }\nfn f(h: Holder) { tasks { spawn { let _a = h.keep } } }",
        "E0423",
        "fhandle",
    );
}

struct TyCase {
    name: &'static str,
    ty: &'static str,
    send: bool,
    sync: bool,
    linear: bool,
}

fn type_cases() -> Vec<TyCase> {
    vec![
        TyCase {
            name: "i32",
            ty: "i32",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "u32",
            ty: "u32",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "bool",
            ty: "bool",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "f64",
            ty: "f64",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "char",
            ty: "char",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "String",
            ty: "String",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "array",
            ty: "[i32; 4]",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "Option",
            ty: "Option<i32>",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "Result",
            ty: "Result<i32, i32>",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "tuple",
            ty: "(i32, u32)",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "Vec",
            ty: "Vec<i32>",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "Map",
            ty: "Map<String, i32>",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "Set",
            ty: "Set<i32>",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "Secret",
            ty: "Secret<i32>",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "AtomicU64",
            ty: "AtomicU64",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "AtomicBool",
            ty: "AtomicBool",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "Chan",
            ty: "Chan<u64>",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "Lock",
            ty: "Lock<u64>",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "Shared",
            ty: "Shared<i32>",
            send: true,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "str",
            ty: "str",
            send: false,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "slice",
            ty: "[i32]",
            send: false,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "Ptr",
            ty: "Ptr<i32>",
            send: false,
            sync: false,
            linear: false,
        },
        TyCase {
            name: "MutPtr",
            ty: "MutPtr<i32>",
            send: false,
            sync: false,
            linear: false,
        },
        TyCase {
            name: "Fn",
            ty: "Fn(i32) -> i32",
            send: false,
            sync: false,
            linear: false,
        },
        TyCase {
            name: "FnMut",
            ty: "FnMut(i32) -> i32",
            send: false,
            sync: false,
            linear: false,
        },
        TyCase {
            name: "FnOnce",
            ty: "FnOnce(i32) -> i32",
            send: false,
            sync: false,
            linear: false,
        },
        TyCase {
            name: "fn",
            ty: "fn(i32) -> i32",
            send: false,
            sync: false,
            linear: false,
        },
        TyCase {
            name: "BoxDyn",
            ty: "Box<dyn TraitA>",
            send: false,
            sync: false,
            linear: false,
        },
        TyCase {
            name: "WsSession",
            ty: "WsSession",
            send: false,
            sync: false,
            linear: true,
        },
        TyCase {
            name: "DbConn",
            ty: "DbConn",
            send: false,
            sync: false,
            linear: true,
        },
        TyCase {
            name: "DbRows",
            ty: "DbRows",
            send: false,
            sync: false,
            linear: true,
        },
        TyCase {
            name: "DesktopWindow",
            ty: "DesktopWindow",
            send: false,
            sync: false,
            linear: true,
        },
        TyCase {
            name: "File",
            ty: "File",
            send: true,
            sync: false,
            linear: true,
        },
        TyCase {
            name: "TcpStream",
            ty: "TcpStream",
            send: true,
            sync: false,
            linear: true,
        },
        TyCase {
            name: "WsFrame",
            ty: "WsFrame",
            send: true,
            sync: false,
            linear: true,
        },
        TyCase {
            name: "Packet",
            ty: "Packet",
            send: false,
            sync: true,
            linear: false,
        },
        TyCase {
            name: "PointerHolder",
            ty: "PointerHolder",
            send: false,
            sync: false,
            linear: false,
        },
        TyCase {
            name: "ClosureHolder",
            ty: "ClosureHolder",
            send: false,
            sync: false,
            linear: false,
        },
        TyCase {
            name: "Msg",
            ty: "Msg",
            send: false,
            sync: false,
            linear: false,
        },
        TyCase {
            name: "gpu_buf",
            ty: "gpu_buf<f32>",
            send: false,
            sync: false,
            linear: false,
        },
    ]
}

const PRELUDE: &str = r#"
trait TraitA { fn run(self) -> i32 }
struct S { v: i32 }
impl TraitA for S { fn run(self) -> i32 { self.v } }
view struct Packet { tag: i32, payload: str }
struct PointerHolder { tag: i32, ptr: Ptr<i32> }
struct ClosureHolder { tag: i32, cb: FnMut(i32) -> i32 }
enum Msg { Text(String), Raw(Ptr<i32>) }
fn observe<T>(value: T) { }
"#;

#[test]
fn generated_type_and_sharing_pattern_matrix_accepts_zero_racy_programs() {
    let cases = type_cases();
    let mut generated = 0usize;
    let mut accepted = 0usize;
    let mut rejected = 0usize;
    for case in &cases {
        let channel_ok = case.send && !case.linear;
        let capture_ok = case.sync && !case.linear;
        let programs: Vec<(String, String, bool)> = vec![
            (
                "channel constructor".into(),
                format!(
                    "{PRELUDE}fn f() {{ let _c: Chan<{}> = Chan.bounded(1usize) }}",
                    case.ty
                ),
                channel_ok,
            ),
            (
                "channel send".into(),
                format!(
                    "{PRELUDE}fn f(ch: Chan<{}>, v: {}) {{ let _ = ch.send(v) }}",
                    case.ty, case.ty
                ),
                channel_ok,
            ),
            (
                "channel generic relay".into(),
                format!(
                    "{PRELUDE}fn relay<T>(ch: Chan<T>, value: T) {{ let _ = ch.send(value) }}\nfn f(ch: Chan<{}>, v: {}) {{ relay(ch, v) }}",
                    case.ty, case.ty
                ),
                channel_ok,
            ),
            (
                "lock payload".into(),
                format!(
                    "{PRELUDE}fn f(v: {}) {{ let _l = Lock.new(v) }}",
                    case.ty
                ),
                channel_ok,
            ),
            (
                "spawn shared capture".into(),
                format!(
                    "{PRELUDE}fn f(v: {}) {{ tasks {{ spawn {{ observe(v) }} }} }}",
                    case.ty
                ),
                capture_ok,
            ),
        ];
        for (pattern, source, want_accept) in programs {
            generated += 1;
            let errors = errors(&source);
            if want_accept {
                assert!(
                    errors.is_empty(),
                    "legal pattern `{}` on `{}` rejected: {errors:?}\n{source}",
                    pattern,
                    case.name
                );
                accepted += 1;
            } else {
                assert!(
                    !errors.is_empty(),
                    "racy pattern `{}` on `{}` was accepted\n{source}",
                    pattern,
                    case.name
                );
                rejected += 1;
            }
        }
        if !case.send && !case.linear && !matches!(case.ty, "str" | "[i32]" | "Packet") {
            let wrapped = format!(
                "{PRELUDE}struct Wrap {{ ok: i32, blocked: {} }}\nfn f() {{ let _c: Chan<Wrap> = Chan.bounded(1usize) }}",
                case.ty
            );
            generated += 1;
            let errors = errors(&wrapped);
            assert!(
                errors.iter().any(|e| e.message.contains("blocked")),
                "wrapper refusal did not name `blocked` for `{}`: {errors:?}",
                case.name
            );
            rejected += 1;
        }
    }
    eprintln!("generated={generated} accepted={accepted} rejected={rejected}");
    assert_eq!(accepted + rejected, generated);
    assert!(rejected > 0 && accepted > 0);
}

#[test]
fn generated_pair_matrix_refuses_every_non_send_pair_and_names_the_field() {
    let cases = type_cases();
    let mut generated = 0usize;
    let mut rejected = 0usize;
    for a in &cases {
        for b in &cases {
            let ok_a = a.send && !a.linear;
            let ok_b = b.send && !b.linear;
            let source = format!(
                "{PRELUDE}fn f() {{ let _c: Chan<({}, {})> = Chan.bounded(1usize) }}",
                a.ty, b.ty
            );
            generated += 1;
            let errors = errors(&source);
            if ok_a && ok_b {
                assert!(
                    errors.is_empty(),
                    "legal tuple `{}` + `{}` rejected: {errors:?}",
                    a.name,
                    b.name
                );
            } else {
                rejected += 1;
                assert!(
                    !errors.is_empty(),
                    "racy tuple `{}` + `{}` accepted",
                    a.name,
                    b.name
                );
                let expected = if !ok_a { "field 0" } else { "field 1" };
                assert!(
                    errors.iter().any(|e| e.message.contains(expected)),
                    "tuple refusal for `{}` + `{}` did not name `{expected}`: {errors:?}",
                    a.name,
                    b.name
                );
            }
        }
    }
    eprintln!("pair generated={generated} rejected={rejected}");
    assert!(generated >= 1600);
    assert!(rejected > 0);
}
