//! A scoped reader may borrow. A channel or lock can outlive the caller.
use slime_check::{check_module_with_options, CheckResult, Edition, IntTy, PointerWidth, Ty};
use slime_diagnostics::{Diagnostic, FileId};
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse_with_edition;

fn checked(source: &str, width: PointerWidth) -> CheckResult {
    let parsed = parse_with_edition(FileId(0), source, Edition::V05);
    assert!(
        !parsed.diagnostics.has_errors(),
        "{source}: {:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        !hir.diagnostics.has_errors(),
        "{source}: {:?}",
        hir.diagnostics
    );
    check_module_with_options(&hir, width, Edition::V05, None, true)
}

fn check(source: &str, width: PointerWidth) -> Vec<Diagnostic> {
    checked(source, width)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(Diagnostic::is_error)
        .collect()
}

fn expect(source: &str, error: Option<(&str, &str)>) {
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let errors = check(source, width);
        if let Some((code, call)) = error {
            assert_eq!(errors.len(), 1, "{source}: {errors:?}");
            assert_eq!(
                errors[0].code.map(|c| c.as_str()),
                Some(code),
                "{source}: {errors:?}"
            );
            let span = errors[0].primary_span().expect("specialization site");
            assert_eq!(
                &source[span.start as usize..span.end as usize],
                call,
                "{source}"
            );
        } else {
            assert!(errors.is_empty(), "{source}: {errors:?}");
        }
    }
}

#[test]
fn transfer_checks_the_concrete_payload_and_only_the_relevant_parameter() {
    for (payload, safe) in [
        ("i32", true),
        ("String", true),
        ("[u32; 4]", true),
        ("Option<i32>", true),
        ("str", false),
        ("[i32]", false),
        ("Option<str>", false),
        ("Result<i32, [i32]>", false),
        ("(u64, str)", false),
        ("Packet", false),
        ("Ptr<i32>", false),
        ("MutPtr<i32>", false),
    ] {
        for operation in [
            "let _ = ch.send(value)",
            "let _ = ch.recv()",
            "let lock = Lock.new(value)",
            "let out: Chan<T> = Chan.bounded(1usize)",
        ] {
            let src = format!(
                "// émission 🍵\r\nview struct Packet {{ label: str }}
fn run(ch: Chan<{payload}>, item: {payload}, tag: str) {{ relay(tag, ch, item) }}
fn relay<A, B>(tag: A, ch: Chan<B>, item: B) {{ transfer(ch, item, tag) }}
fn transfer<T, U>(ch: Chan<T>, value: T, tag: U) {{ {operation} }}"
            );
            expect(&src, (!safe).then_some(("E0425", "relay(tag, ch, item)")));
        }
    }
}

#[test]
fn requirements_propagate_through_recursive_calls_and_nested_types() {
    let src = "fn left<T>(ch: Chan<Option<T>>, x: T, flag: bool) {
        if flag { right(ch, x) }
    }
    fn right<U>(ch: Chan<Option<U>>, x: U) {
        if false { left(ch, x, false) }
        send(ch, Some(x))
    }
    fn send<V>(ch: Chan<V>, x: V) { let _ = ch.send(x) }
    fn run(ch: Chan<Option<str>>, x: str) { left(ch, x, true) }";
    expect(src, Some(("E0425", "left(ch, x, true)")));
    expect(&src.replace("str", "i32"), None);
}

#[test]
fn scoped_capture_is_distinct_from_send() {
    for (ty, code) in [
        ("str", None),
        ("[i32]", None),
        ("Option<str>", None),
        ("Ptr<i32>", Some("E0422")),
        ("Chan<Option<str>>", Some("E0422")),
    ] {
        let src = format!(
            "fn use_ref<T>(value: T) {{ }}
fn observe<U>(data: U) {{ tasks {{ spawn {{ use_ref(data) }} }} }}
fn run(x: {ty}) {{ observe(x) }}"
        );
        expect(&src, code.map(|c| (c, "observe(x)")));
    }
}

#[test]
fn unrelated_generic_calls_do_not_inherit_transfer_constraints() {
    expect(
        "fn store<T>(ch: Chan<T>, value: T) { let _ = ch.send(value) }
        fn read<T>(value: T) {}
        fn run(s: str, ch: Chan<i32>) { read(s)\nstore(ch, 7i32) }",
        None,
    );
}

#[test]
fn explicit_specialization_method_and_test_calls_use_their_own_locations() {
    let publish = "fn publish<T>(x: T) { let lock = Lock.new(x) }";
    expect(
        &format!("{publish}\nfn run(label: str) {{ publish.<str>(label) }}"),
        Some(("E0425", "publish.<str>(label)")),
    );
    expect(
        &format!("{publish}\ntest \"forward\" {{ publish(\"borrow\") }}"),
        Some(("E0425", "publish(\"borrow\")")),
    );
    expect(
        "struct Mailbox { id: i32 }
        impl Mailbox { fn put<T>(self, x: T) { let lock = Lock.new(x) } }
        fn run(boxed: Mailbox, label: str) { boxed.put(label) }",
        Some(("E0425", "boxed.put(label)")),
    );
}

#[test]
fn diagnostics_retain_the_transfer_origin_across_multiple_helpers() {
    let src = "// émission 🍵\r\nfn send<T>(ch: Chan<T>, x: T) { let _ = ch.send(x) }
        fn wrap<U>(ch: Chan<U>, x: U) { send(ch, x) }
        fn outer<V>(ch: Chan<V>, x: V) { wrap(ch, x) }
        fn run(ch: Chan<str>, s: str) { outer(ch, s) }";
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let errors = check(src, width);
        let [error] = errors.as_slice() else {
            panic!("{errors:?}")
        };
        let spans: Vec<_> = error
            .labels
            .iter()
            .map(|l| &src[l.span.start as usize..l.span.end as usize])
            .collect();
        assert_eq!(spans, ["outer(ch, s)", "ch.send(x)"]);
    }
}

#[test]
fn reused_calls_follow_a_rekeyed_view_type_and_a_changed_sender() {
    let module = |prefix: &str, operation: &str| {
        let src = format!(
            "{prefix}view struct Packet {{ label: str }}
fn publish<T>(ch: Chan<T>, x: T) {{ {operation} }}
fn relay<U>(ch: Chan<U>, x: U) {{ publish(ch, x) }}
fn run(ch: Chan<Packet>, value: Packet) {{ relay(ch, value) }}"
        );
        let parsed = parse_with_edition(FileId(0), &src, Edition::V05);
        assert!(!parsed.diagnostics.has_errors());
        let hir = lower_module(ModuleId(0), &parsed.module);
        assert!(!hir.diagnostics.has_errors());
        hir
    };
    let old = module("", "");
    let new = module(
        "// déplacé 🍵\r\nstruct Other { id: i32 }\n",
        "let _ = ch.send(x)",
    );
    let previous = slime_check::check_module(&old);
    assert!(!previous.diagnostics.has_errors());
    let mut remap = std::collections::HashMap::new();
    let mut reuse = Vec::new();
    for def in &old.defs {
        let dest = new
            .defs
            .iter()
            .find(|d| d.name == def.name)
            .expect("definition retained")
            .id;
        assert_ne!(def.id, dest);
        remap.insert(def.id, dest);
        if matches!(def.name.as_str(), "relay" | "run") {
            let before = old.fns[&def.id].node_ids.clone();
            let after = new.fns[&dest].node_ids.clone();
            assert_ne!(before, after);
            reuse.push((dest, before, after));
        }
    }
    assert_eq!(reuse.len(), 2);
    let warm = slime_check::try_check_module_incremental_rekeyed(&new, &previous, &reuse, &remap)
        .expect("reuse both callers without falling back");
    let fresh = slime_check::check_module(&new);
    let errors = fresh.diagnostics.clone().into_vec();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code.map(|code| code.as_str()), Some("E0425"));
    assert_eq!(warm.diagnostics, fresh.diagnostics);
    assert_eq!(warm.call_type_args, fresh.call_type_args);
}

#[test]
fn repeated_specializations_preserve_each_site_and_caller() {
    let src = "fn publish<T>(ch: Chan<T>, x: T) { let _ = ch.send(x) }
        fn relay<U>(ch: Chan<U>, x: U) {
            publish(ch, x)
            publish(ch, x)
        }
        fn run(ch: Chan<str>, s: str, numbers: Chan<i32>) {
            relay(ch, s)
            relay(ch, s)
            relay(numbers, 7i32)
            relay(numbers, 8i32)
            relay(ch, s)
        }
        fn other(ch: Chan<str>, s: str) { relay(ch, s) }";
    let calls: Vec<_> = src
        .match_indices("relay(ch, s)")
        .map(|(start, _)| start)
        .collect();
    assert_eq!(calls.len(), 4);
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let errors = check(src, width);
        assert_eq!(errors.len(), calls.len(), "{errors:?}");
        for (error, &start) in errors.iter().zip(&calls) {
            assert_eq!(error.code.map(|c| c.as_str()), Some("E0425"));
            let span = error.primary_span().expect("failed call");
            assert_eq!(span.start as usize, start);
            assert_eq!(&src[start..span.end as usize], "relay(ch, s)");
            let origin = error.labels[1].span;
            assert_eq!(
                &src[origin.start as usize..origin.end as usize],
                "ch.send(x)"
            );
        }
    }
}

#[test]
fn generic_function_values_retain_their_own_transfer_requirements() {
    let helpers = "fn publish<T>(ch: Chan<T>, x: T) -> bool { ch.send(x) }
fn inspect<T>(ch: Chan<T>, x: T) -> bool { true }
fn apply<U>(f: fn(Chan<U>, U) -> bool, ch: Chan<U>, x: U) -> bool { f(ch, x) }";
    for body in [
        "let f = publish\nf(ch, x)",
        "let f: fn(Chan<str>, str) -> bool = publish\nf(ch, x)",
        "let f = publish\nlet g = f\napply(g, ch, x)",
        "apply(publish, ch, x)",
        "let g = apply\nlet alias = g\nalias(publish, ch, x)",
        "let f = if flag { publish } else { inspect }\nf(ch, x)",
    ] {
        let src =
            format!("{helpers}\nfn run(ch: Chan<str>, x: str, flag: bool) -> bool {{ {body} }}");
        expect(&src, Some(("E0425", "publish")));
        expect(&src.replace("str", "i32"), None);
        expect(
            &src.replace(body, &body.replace("publish", "inspect")),
            None,
        );
    }
}

#[test]
fn callback_in_a_generic_relay_preserves_parameter_order_and_operation_span() {
    let source = "fn publish<A, B>(tag: A, value: B) -> i32 { let lock = Lock.new(value)\n42 }
fn apply<U, V>(f: fn(V, U) -> i32, x: U, tag: V) -> i32 { f(tag, x) }
fn relay<T>(x: T, label: str) -> i32 { apply(publish, x, label) }
fn run(x: Option<str>, label: str) -> i32 { relay(x, label) }";
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let errors = check(source, width);
        let [error] = errors.as_slice() else {
            panic!("{errors:?}")
        };
        assert_eq!(error.code.map(|code| code.as_str()), Some("E0425"));
        let labels: Vec<_> = error
            .labels
            .iter()
            .map(|label| &source[label.span.start as usize..label.span.end as usize])
            .collect();
        assert_eq!(labels, ["relay(x, label)", "Lock.new(value)"]);
    }
    expect(&source.replace("Option<str>", "Option<i32>"), None);
}

#[test]
fn scoped_generic_callback_accepts_shared_views_but_rejects_raw_pointers() {
    let source = "fn read<T>(x: T) {}
fn observe<T>(x: T) -> i32 { tasks { spawn { read(x) } }\n42 }
fn apply<U>(f: fn(U) -> i32, x: U) -> i32 { f(x) }
fn run(x: Ptr<i32>) -> i32 { apply(observe, x) }";
    expect(source, Some(("E0422", "observe")));
    expect(&source.replace("Ptr<i32>", "str"), None);
}

#[test]
fn bounded_function_values_are_checked_after_alias_and_callback_inference() {
    let apply = "fn apply<T>(f: fn(T) -> bool, x: T) -> bool { f(x) }";
    for (bound, invalid, valid) in [("Copy", "String", "u64"), ("Ord", "f32", "i32")] {
        let src = format!(
            "fn compare<T: {bound}>(x: T) -> bool {{ true }}
{apply}
fn run(x: {invalid}) -> bool {{ let f = compare\napply(f, x) }}"
        );
        expect(&src, Some(("E0318", "compare")));
        expect(&src.replace(invalid, valid), None);
    }
    let generic = "fn compare<T: Ord>(x: T) -> bool { true }
fn run<U>(x: U) -> bool { let f = compare\nf(x) }";
    expect(generic, Some(("E0318", "compare")));
    expect(&generic.replace("<U>", "<U: Ord>"), None);

    let custom = format!(
        "trait Tag {{ fn enabled(self) -> bool }}
struct Flag {{ bit: bool }}
fn enabled<T: Tag>(x: T) -> bool {{ x.enabled() }}
{apply}
fn run(x: Flag) -> bool {{ apply(enabled, x) }}"
    );
    expect(&custom, Some(("E0318", "enabled")));
    expect(
        &format!("{custom}\nimpl Tag for Flag {{ fn enabled(self) -> bool {{ self.bit }} }}"),
        None,
    );
}

#[test]
fn higher_order_aliases_record_both_specializations_and_check_both_bounds() {
    let source = "fn identity<T: Copy>(x: T) -> T { x }
fn apply<T: Ord, U>(f: fn(T) -> U, x: T) -> U { f(x) }
fn run(x: u64) -> u64 { let g = apply\nlet alias = g\nalias(identity, x) }";
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let result = checked(source, width);
        assert!(!result.diagnostics.has_errors(), "{:?}", result.diagnostics);
        let mut arguments: Vec<_> = result.call_type_args.into_values().collect();
        arguments.sort_by_key(Vec::len);
        let u64_ty = Ty::Int(IntTy::U64);
        assert_eq!(
            arguments,
            [vec![u64_ty.clone()], vec![u64_ty.clone(), u64_ty]]
        );
    }
    expect(&source.replace("u64", "f32"), Some(("E0318", "apply")));
    expect(
        &source.replace(": Ord", "").replace("u64", "String"),
        Some(("E0318", "identity")),
    );
}

#[test]
fn runtime_helper_selection_checks_both_branches_and_the_callback() {
    let source = "fn keep<T>(x: T) -> bool { true }
fn apply<T>(f: fn(T) -> bool, x: T) -> bool { f(x) }
fn invert<T>(f: fn(T) -> bool, x: T) -> bool { !f(x) }
fn run(flag: bool, x: f32) -> bool {
    let g = if flag { apply } else { invert }
    g(keep, x)
}";
    expect(source, None);
    for name in ["apply", "invert", "keep"] {
        let bounded = source.replace(&format!("{name}<T>"), &format!("{name}<T: Ord>"));
        expect(&bounded, Some(("E0318", name)));
    }
    let transfer = source.replace("f32", "str").replace(
        "!f(x)",
        "let result = !f(x)\n    let locked = Lock.new(x)\n    result",
    );
    expect(&transfer, Some(("E0425", "invert")));
    expect(&transfer.replace("str", "u64"), None);
}

#[test]
fn higher_order_aliases_enforce_call_arity_and_access_modes() {
    let source = "fn identity<T>(x: T) -> T { x }
fn apply<U>(f: fn(U) -> U, x: U) -> U { f(x) }
fn run(x: i32) -> i32 { let g = apply\ng(identity, x) }";
    for call in ["g(identity)", "g(identity, x, x)"] {
        expect(
            &source.replace("g(identity, x)", call),
            Some(("E0309", call)),
        );
    }
    for mode in ["mut", "take"] {
        expect(
            &source.replace("identity<T>(x", &format!("identity<T>({mode} x")),
            Some(("E0301", "identity")),
        );
    }
    let mutable = source
        .replace(", x: U", ", mut x: U")
        .replace("g(identity, x)", "g(identity, mut x)");
    expect(&mutable, Some(("E0405", "mut x")));
    expect(&mutable.replace("run(x", "run(mut x"), None);
    let consume = "fn read<T>(x: T) {}
fn apply<T>(f: fn(T), take x: T) { f(x) }
fn run(take x: String) { let g = apply\ng(read, x)\nread(x) }";
    expect(consume, Some(("E0407", "x")));
    expect(&consume.replace("String", "i32"), None);
}

#[test]
fn aliased_helper_cannot_erase_a_callbacks_capability_requirement() {
    let source = "fn timed<T>(x: T) -> f32 uses { Clock } { Clock.delta_secs() }
fn apply<T>(f: fn(T) -> f32, x: T) -> f32 { f(x) }
pub fn run(x: i32) -> f32 { let g = apply\ng(timed, x) }";
    expect(source, Some(("E0301", "timed")));
    expect(
        &source.replace(" uses { Clock }", ""),
        Some(("E0301", "timed")),
    );
    // Public HOF aliases must not emit a duplicate E0315 alongside E0301 for named callbacks.
    expect(
        &source
            .replace("fn apply<T>", "pub fn apply<T>")
            .replace(" uses { Clock }", ""),
        Some(("E0301", "timed")),
    );
    expect(
        &source.replace("fn apply<T>", "pub fn apply<T>"),
        Some(("E0301", "timed")),
    );
    // Closures still emit E0315 even when a return-type E0301 occurs at the same span.
    let closure_src = "pub fn pure_hof(cb: fn() -> i32) -> i32 { cb() }
pub fn caller() -> i32 uses { Clock } { pure_hof(|| Clock.delta_secs()) }";
    let parsed = slime_syntax::parse(slime_diagnostics::FileId(0), closure_src);
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    let codes: Vec<_> = slime_check::check_module(&hir)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| d.code.map(|c| c.as_str()))
        .collect();
    assert!(
        codes.contains(&Some("E0315")),
        "closure using Clock must still emit E0315 alongside return-type E0301, got {codes:?}"
    );
    let granted = source
        .replace("f32,", "f32 uses { Clock },")
        .replace("-> f32 {", "-> f32 uses { Clock } {");
    expect(&granted, None);
    expect(
        &granted.replace("uses { Clock } { Clock.delta_secs() }", "{ 0f32 }"),
        None,
    );
}

#[test]
fn private_aliases_infer_capabilities_at_invocation_and_propagate_to_boundaries() {
    let source = "fn timed<T>(x: T) -> f32 { Clock.delta_secs() }
fn apply<T>(f: fn(T) -> f32 uses { Clock }, x: T) -> f32 { let callback = f\ncallback(x) }
fn relay<T>(x: T) -> f32 { let g = apply\nlet alias = g\nalias(timed, x) }
pub fn result() -> f32 { relay(7i32) }";
    expect(source, Some(("E0315", "relay(7i32)")));
    expect(
        &source.replace("result() -> f32", "result() -> f32 uses { Clock }"),
        None,
    );
    for boundary in ["fn main", "@step\nfn tick"] {
        expect(
            &source.replace("pub fn result", boundary),
            Some(("E0315", "relay(7i32)")),
        );
    }
    expect(
        &source.replace(
            "relay(7i32)",
            "with { Clock.Fixed(dt: 0.5) } { relay(7i32) }",
        ),
        None,
    );
}

#[test]
fn aliased_capabilities_stay_local_to_their_provider_and_call_sites() {
    let source = "fn timed<T>(x: T) -> f32 { Clock.delta_secs() }
fn local(x: i32) -> f32 {
    let read = timed
    with { Clock.Fixed(dt: 0.5) } { read(x) }
}
pub fn result() -> f32 { local(7i32) }";
    expect(source, None);
    let scoped = "with { Clock.Fixed(dt: 0.5) } { read(x) }";
    expect(
        &source
            .replace("let read = timed", "")
            .replace("read(x)", "timed(x)"),
        None,
    );
    expect(
        &source.replace(scoped, &format!("{scoped}\nread(x)")),
        Some(("E0315", "local(7i32)")),
    );
    let unused = source
        .replace(
            "let read = timed",
            "let read: fn(i32) -> f32 uses { Clock } = timed",
        )
        .replace(scoped, "let read = 1f32\nread");
    expect(&unused, None);
    expect(
        &source.replace(
            "let read = timed",
            "let read: fn(i32) -> f32 uses { Clock } = timed",
        ),
        None,
    );
}

#[test]
fn explicit_export_requires_a_concrete_function_even_without_callers() {
    expect(
        "@export(\"probe\") pub fn probe<T>(x: T) -> T { x }",
        Some(("E0611", "T")),
    );
    expect(
        "@export fn phantom<const N: usize>(x: i32) -> i32 { x }",
        Some(("E0611", "const N: usize")),
    );
    expect(
        "pub fn id<T>(x: T) -> T { x } @export fn probe(x: i32) -> i32 { id(x) }",
        None,
    );
}

#[test]
fn a_unit_tail_drops_the_send_result_but_forwarding_it_does_not() {
    let src = r#"
fn drop_owned(ch: Chan<i32>) { ch.try_send_owned(1i32) }
fn drop_bool(ch: Chan<i32>) { ch.send(2i32); }
fn forward(ch: Chan<i32>) -> bool { ch.send(3i32) }
fn explicit(ch: Chan<i32>) { let _ = ch.send(4i32) }
"#;
    let result = checked(src, PointerWidth::W64);
    assert!(!result.diagnostics.has_errors());
    let warnings: Vec<_> = result
        .diagnostics
        .as_slice()
        .iter()
        .filter(|d| d.code.map(|c| c.as_str()) == Some("W0401"))
        .map(|d| {
            let span = d.primary_span().expect("discarded call");
            &src[span.start as usize..span.end as usize]
        })
        .collect();
    assert_eq!(warnings, ["ch.try_send_owned(1i32)", "ch.send(2i32)"]);
}
