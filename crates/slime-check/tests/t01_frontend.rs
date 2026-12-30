//! Ticket T01 frontend checks: strict capability validation (500 invalid calls),
//! runtime provider availability in entry points, integer/unsigned vector lane & swizzle
//! typing, and Edition::V04 `W0101` string interpolation brace warnings.

use slime_check::{check_module, check_module_with_edition, Edition};
use slime_diagnostics::{Diagnostic, Severity, SourceMap};
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse_with_edition;

fn check_with_edition(src: &str, edition: Edition) -> Vec<Diagnostic> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("case.slime", src);
    let parsed = parse_with_edition(file, src, edition);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse errors in:\n{src}\n{:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        !hir.diagnostics.has_errors(),
        "unexpected HIR errors in:\n{src}\n{:?}",
        hir.diagnostics
    );
    check_module_with_edition(&hir, edition)
        .diagnostics
        .into_vec()
}

fn check_errors(src: &str) -> Vec<Diagnostic> {
    check_with_edition(src, Edition::V04)
        .into_iter()
        .filter(|d| d.is_error())
        .collect()
}

#[test]
fn rejects_500_generated_invalid_capability_calls_with_e0310_and_suggestions() {
    const CAPS: &[&str] = &[
        "Gpu", "Clock", "Input", "Window", "Audio", "Fs", "Net", "Random",
    ];
    const PREFIXES: &[&str] = &[
        "banana", "launch", "delta", "helds", "disptch", "read_all", "open_sock", "next_u",
        "draw_box", "teleport",
    ];

    let mut checked = 0usize;
    for i in 0..500usize {
        let cap = CAPS[i % CAPS.len()];
        let prefix = PREFIXES[(i / CAPS.len()) % PREFIXES.len()];
        let method = format!("{prefix}_{i}");
        let arg = if i % 3 == 0 {
            ""
        } else if i % 3 == 1 {
            "1"
        } else {
            "\"x\", 2"
        };
        let src = format!("fn probe() uses {{ {cap} }} {{ {cap}.{method}({arg}) }}");
        let errors = check_errors(&src);
        assert!(
            errors.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0310")
                && d.helps.iter().any(|h| !h.is_empty())),
            "case {i} ({cap}.{method}): expected E0310 with non-empty suggestion, got {errors:?}"
        );
        checked += 1;
    }
    assert_eq!(checked, 500);
}

#[test]
fn capability_typos_providers_arity_and_user_caps() {
    let typo_cases = [
        ("fn f() uses { Clock } { Clock.delta() }", "Clock.delta_secs"),
        ("fn f() uses { Clock } { Clock.bananas(1) }", "Clock.delta_secs"),
        ("fn f() uses { Input } { Input.hld(1) }", "Input.held"),
        ("fn f() uses { Gpu } { Gpu.disptch() }", "Gpu.dispatch"),
        ("fn f() uses { Net } { Net.launch() }", "providers: Net.Mock"),
        ("fn f() uses { Net } { Net.launch() }", "Net.tcp_listen"),
        ("fn f() uses { Fs } { Fs.read(\"a\") }", "providers: Fs.Memory"),
        ("fn f() uses { Fs } { Fs.read(\"a\") }", "Fs.stat"),
        ("fn f() { with { Clock.Memory() } {} }", "Clock.delta_secs"),
        ("fn f() { with { Gpu.Bogus } {} }", "Gpu.Null"),
    ];
    for (src, expected_hint) in typo_cases {
        let errors = check_errors(src);
        let diag = errors
            .iter()
            .find(|d| d.code.map(|c| c.as_str()) == Some("E0310"))
            .unwrap_or_else(|| panic!("expected E0310 for `{src}`, got {errors:?}"));
        assert!(
            diag.helps.iter().any(|h| h.contains(expected_hint)),
            "expected help mentioning `{expected_hint}` for `{src}`, got `{:?}`",
            diag.helps
        );
    }

    // Missing call parens on capability method and provider constructor.
    let no_parens = check_errors("fn f() uses { Clock } { let _ = Clock.delta_secs }");
    assert!(
        no_parens.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0310")
            && d.helps.iter().any(|h| h.contains("Clock.delta_secs()"))),
        "got {no_parens:?}"
    );
    for (src, expected_hint) in [
        ("fn f() { with { Clock.Fixed } {} }", "Clock.Fixed(...)"),
        ("fn f() { with { Input.Scripted } {} }", "Input.Scripted(...)"),
        ("fn f() { with { Window.Virtual } {} }", "Window.Virtual(...)"),
        ("fn f() { with { Random.Seeded } {} }", "Random.Seeded(...)"),
    ] {
        let errs = check_errors(src);
        assert!(
            errs.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0310")
                && d.helps.iter().any(|h| h.contains(expected_hint))),
            "expected `{expected_hint}` for `{src}`, got {errs:?}"
        );
    }

    // Arity checks on known capability methods.
    assert!(
        check_errors("fn f() uses { Clock } { Clock.delta_secs(1) }")
            .iter()
            .any(|d| d.code.map(|c| c.as_str()) == Some("E0309"))
    );
    assert!(
        check_errors("fn f() uses { Input } { Input.held() }")
            .iter()
            .any(|d| d.code.map(|c| c.as_str()) == Some("E0309"))
    );

    // Unknown capability operation reports E0310 even without `uses`.
    assert!(
        check_errors("fn f() { Clock.bananas(1) }")
            .iter()
            .any(|d| d.code.map(|c| c.as_str()) == Some("E0310"))
    );

    // User-defined capability checks names, arity, types, and suggests nearest match.
    let user_ok = "capability Mail {\n    fn send(code: i32) -> bool\n}\nfn f() -> bool uses { Mail } { Mail.send(7) }";
    assert!(check_errors(user_ok).is_empty(), "{:?}", check_errors(user_ok));

    let user_typo = "capability Mail {\n    fn send(code: i32) -> bool\n}\nfn f() -> bool uses { Mail } { Mail.sends(7) }";
    let typo_errs = check_errors(user_typo);
    assert!(
        typo_errs.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0310")
            && d.helps.iter().any(|h| h.contains("Mail.send"))),
        "got {typo_errs:?}"
    );

    let user_arity = "capability Mail {\n    fn send(code: i32) -> bool\n}\nfn f() -> bool uses { Mail } { Mail.send() }";
    assert!(
        check_errors(user_arity)
            .iter()
            .any(|d| d.code.map(|c| c.as_str()) == Some("E0309"))
    );

    let user_type = "capability Mail {\n    fn send(code: i32) -> bool\n}\nfn f() -> bool uses { Mail } { Mail.send(\"bad\") }";
    assert!(
        check_errors(user_type)
            .iter()
            .any(|d| d.code.map(|c| c.as_str()) == Some("E0301"))
    );
}

#[test]
fn rejects_unimplemented_capability_providers_in_main_and_tests() {
    let cases = [
        "capability Mail { fn send() -> bool }\nfn main() -> bool uses { Mail } { Mail.send() }",
        "capability Mail { fn send() -> bool }\ntest \"mail\" uses { Mail } { let _ = Mail.send() }",
        "capability Mail { fn send() -> bool }\nfn main() uses { Mail } {}",
    ];
    for src in cases {
        let errs = check_errors(src);
        assert!(
            errs.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0315")
                && d.message.contains("no runtime provider")),
            "expected E0315 unavailable provider for:\n{src}\ngot {errs:?}"
        );
    }

    // L06 activates Input, Window, and Audio alongside Clock, Fs, Net, Random, Env, Args, and Gpu.
    let newly_active_ok = [
        "enum Key { Space }\nfn read() -> bool uses { Input } { Input.held(Key.Space) }\nfn main() -> bool { with { Input.Scripted([]) } { read() } }",
        "fn w() uses { Window } {}\nfn main() { with { Window.Virtual(width: 800, height: 600) } { w() } }",
        "fn a() uses { Audio } {}\ntest \"audio\" { with { Audio.Capture } { a() } }",
    ];
    for src in newly_active_ok {
        assert!(check_errors(src).is_empty(), "expected active cap to check:\n{src}\ngot {:?}", check_errors(src));
    }

    // Missing `uses { Input }` (or `with { Input.Scripted(...) }`) still fails E0315.
    for src in [
        "enum Key { Space }\nfn read() -> bool uses { Input } { Input.held(Key.Space) }\nfn main() -> bool { read() }",
        "enum Key { Space }\nfn read() -> bool uses { Input } { Input.held(Key.Space) }\ntest \"input\" { let _ = read() }",
    ] {
        let errs = check_errors(src);
        assert!(
            errs.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0315")),
            "expected E0315 missing Input:\n{src}\ngot {errs:?}"
        );
    }

    // Clock, Fs, Net, Random, Env, Args, and Gpu remain runtime_active.
    let active_ok = "fn main() -> f32 { with { Clock.Fixed(dt: 0.5) } { Clock.delta_secs() } }\ntest \"clock\" { with { Clock.Fixed(dt: 0.5) } { let _ = Clock.delta_secs() } }";
    assert!(check_errors(active_ok).is_empty(), "{:?}", check_errors(active_ok));

    let lib_ok = "fn dt() -> f32 uses { Clock } { Clock.delta_secs() }\nfn run() -> f32 { with { Clock.Fixed(dt: 0.5) } { dt() } }";
    assert!(check_errors(lib_ok).is_empty(), "{:?}", check_errors(lib_ok));

    let gpu_ok = "fn draw() uses { Gpu } {}\nfn main() { with { Gpu.Null } { draw() } }\ntest \"gpu\" { with { Gpu.Null } { draw() } }";
    assert!(check_errors(gpu_ok).is_empty(), "{:?}", check_errors(gpu_ok));

    let empty_with_ok = "fn main() { with { Clock.Fixed(dt: 0.5) } {} }";
    assert!(check_errors(empty_with_ok).is_empty(), "{:?}", check_errors(empty_with_ok));
}

#[test]
fn integer_and_unsigned_vector_lanes_and_swizzles_keep_scalar_type() {
    let valid = r#"
fn check_lanes() {
    let a = vec2i(1i32, 2i32)
    let b = vec3i(1i32, 2i32, 3i32)
    let c = vec4i(1i32, 2i32, 3i32, 4i32)
    let u2 = vec2u(1u32, 2u32)
    let u3 = vec3u(1u32, 2u32, 3u32)
    let u4 = vec4u(1u32, 2u32, 3u32, 4u32)

    let ax: i32 = a.x
    let ay: i32 = a.g
    let bi: i32 = b[2usize]
    let byz: vec2i = b.yz
    let bzyx: vec3i = b.zyx
    let cw: i32 = c.w
    let crgb: vec3i = c.rgb
    let cbgra: vec4i = c.bgra

    let u2x: u32 = u2.x
    let u3x: u32 = u3.x
    let u3r: u32 = u3.r
    let u3i: u32 = u3[1usize]
    let u3xy: vec2u = u3.xy
    let u3yzx: vec3u = u3.yzx
    let u4a: u32 = u4.a
    let u4zw: vec2u = u4.zw
    let u4xyzw: vec4u = u4.xyzw

    let _ = (ax, ay, bi, byz, bzyx, cw, crgb, cbgra, u2x, u3x, u3r, u3i, u3xy, u3yzx, u4a, u4zw, u4xyzw)
}
"#;
    let errs = check_errors(valid);
    assert!(errs.is_empty(), "unexpected errors: {errs:?}");

    for (src, code) in [
        ("fn f() { let x: f32 = vec3u(1u32, 2u32, 3u32).x }", "E0301"),
        ("fn f() { let x: f32 = vec2i(1i32, 2i32).y }", "E0301"),
        ("fn f() { let x: vec2 = vec3u(1u32, 2u32, 3u32).xy }", "E0301"),
        ("fn f() { let x: vec2 = vec3i(1i32, 2i32, 3i32).yz }", "E0301"),
        ("fn f() { let x = vec3u(1u32, 2u32, 3u32).dot(vec3u(1u32, 2u32, 3u32)) }", "E0310"),
        ("fn f() { let x = dot(vec3u(1u32, 2u32, 3u32), vec3u(1u32, 2u32, 3u32)) }", "E0301"),
        ("fn f() { let x = cross(vec3i(1i32, 2i32, 3i32), vec3i(1i32, 2i32, 3i32)) }", "E0301"),
    ] {
        let errs = check_errors(src);
        assert!(
            errs.iter().any(|d| d.code.map(|c| c.as_str()) == Some(code)),
            "expected {code} for `{src}`, got {errs:?}"
        );
    }

    // Default `check_module` entry point keeps Edition::V04 behavior.
    let mut sources = SourceMap::new();
    let file = sources.add_file("v04.slime", "fn f(name: String) -> str { \"hi {name}\" }");
    let parsed = parse_with_edition(file, "fn f(name: String) -> str { \"hi {name}\" }", Edition::V04);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(check_module(&hir)
        .diagnostics
        .as_slice()
        .iter()
        .any(|d| d.severity == Severity::Warning && d.code.map(|c| c.as_str()) == Some("W0101")));
}

#[test]
fn edition_v04_warns_w0101_only_for_in_scope_bindings_and_not_in_v05() {
    let cases = [
        "fn f(name: str) -> str { \"hello {name}\" }",
        "fn f() -> str { let score = 10\n\"score={score}\" }",
        "const LIMIT: i32 = 5\nfn f() -> str { \"max={LIMIT}\" }",
        "fn f(opt: Option<i32>) -> str { match opt { Some(v) => \"{v}\", None => \"none\" } }",
        "fn f() -> str { let x = 1\n\"{{{x}}}\" }",
    ];
    for src in cases {
        let v04 = check_with_edition(src, Edition::V04);
        assert!(!v04.iter().any(|d| d.is_error()), "unexpected error in `{src}`: {v04:?}");
        let w: Vec<_> = v04
            .iter()
            .filter(|d| d.severity == Severity::Warning && d.code.map(|c| c.as_str()) == Some("W0101"))
            .collect();
        assert_eq!(w.len(), 1, "expected 1 W0101 in v04 for `{src}`, got {v04:?}");

        let v05 = check_with_edition(src, Edition::V05);
        assert!(
            !v05.iter().any(|d| d.code.map(|c| c.as_str()) == Some("W0101")),
            "unexpected W0101 in v05 for `{src}`: {v05:?}"
        );
    }

    // Deduplicates repeated `{x}` inside one string literal.
    let dup = check_with_edition("fn f(x: i32) -> str { \"{x} + {x}\" }", Edition::V04);
    assert_eq!(
        dup.iter().filter(|d| d.code.map(|c| c.as_str()) == Some("W0101")).count(),
        1,
        "got {dup:?}"
    );

    // Negative cases: no W0101 warning.
    let clean_cases = [
        "fn f(x: i32) -> str { \"{{x}}\" }",
        "fn f() -> str { \"{missing}\" }",
        "fn f() -> str { let x = \"{x}\"\n\"ok\" }",
        "fn f() -> str { let x = 1\n\"{\\\"x\\\": 1}\" }",
        "fn f() -> str { if true { let inner = 1 } else { }\n\"{inner}\" }",
        "fn f(opt: Option<i32>) -> str { match opt { Some(v) => \"ok\", None => \"{v}\" } }",
        "fn f(xs: [i32]) -> str { for item in xs { }\n\"{item}\" }",
        "fn f() -> str { let c = |tmp: i32| tmp\n\"{tmp}\" }",
        "fn f(x: i32) -> str { r\"{x}\" }",
    ];
    for src in clean_cases {
        let diags = check_with_edition(src, Edition::V04);
        assert!(
            !diags.iter().any(|d| d.code.map(|c| c.as_str()) == Some("W0101")),
            "unexpected W0101 for `{src}`: {diags:?}"
        );
    }
}

#[test]
fn fixed_clock_requires_one_f32_delta_and_accepts_legacy_zero() {
    for argument in ["dt: 0.5", "1.0 / 60.0", "dt: delta", "0", "dt: 0", "0f32"] {
        let src = format!(
            "fn tick(delta: f32) -> f32 {{ with {{ Clock.Fixed({argument}) }} {{ Clock.delta_secs() }} }}"
        );
        let errors = check_errors(&src);
        assert!(errors.is_empty(), "{src}: {errors:?}");
    }

    for (argument, code) in [
        ("", "E0309"),
        ("dt: 0.5, dt: 0.6", "E0309"),
        ("step: 0.5", "E0309"),
        ("mut delta", "E0309"),
        ("true", "E0301"),
        ("dt: 0.125f64", "E0301"),
        ("0i32", "E0301"),
        ("1", "E0301"),
    ] {
        let src = format!("fn tick(mut delta: f32) {{ with {{ Clock.Fixed({argument}) }} {{}} }}");
        let errors = check_errors(&src);
        assert_eq!(errors.len(), 1, "{src}: {errors:?}");
        assert_eq!(errors[0].code.map(|c| c.as_str()), Some(code), "{src}: {errors:?}");
    }
}
