//! Independent H08 review guard: split layout boundaries and exact behaviour of
//! the moved checker feature modules, without relying on the author's tests.

use std::fs;
use std::path::{Path, PathBuf};

use slime_check::check_module;
use slime_diagnostics::{Diagnostic, FileId, LabelStyle};
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

const REQUIRED_FOLDERS: &[&str] = &[
    "traits", "generics", "effects", "numeric", "errors", "iteration", "closures", "layout",
    "calls",
];

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("readable directory") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn split_layout_is_complete_and_within_line_limit() {
    let root = manifest_dir();
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    rust_files(&root.join("tests"), &mut files);
    assert!(!files.is_empty(), "no Rust files found under {}", root.display());

    let mut oversized = Vec::new();
    for path in &files {
        let text = fs::read_to_string(path).expect("readable source");
        let lines = text.lines().count();
        if lines > 1500 {
            oversized.push((path.display().to_string(), lines));
        }
    }
    assert!(oversized.is_empty(), "files over 1500 lines: {oversized:?}");

    let src = root.join("src");
    for name in REQUIRED_FOLDERS {
        let dir = src.join(name);
        assert!(dir.is_dir(), "missing required feature folder {name}/");
        let entry = dir.join("mod.rs");
        let tests = dir.join("tests.rs");
        assert!(entry.is_file(), "missing entry {name}/mod.rs");
        assert!(tests.is_file(), "missing tests {name}/tests.rs");
        let entry_text = fs::read_to_string(&entry).expect("readable entry");
        assert!(
            entry_text.contains("mod tests;"),
            "{name}/mod.rs does not wire its tests module"
        );
        let test_text = fs::read_to_string(&tests).expect("readable tests");
        assert!(
            test_text.contains("#[test]"),
            "{name}/tests.rs contains no #[test]"
        );
    }

    let dir = src.join("views");
    assert!(dir.join("mod.rs").is_file(), "missing views/mod.rs");
    let tests = dir.join("tests.rs");
    assert!(tests.is_file(), "missing views/tests.rs");
    let test_text = fs::read_to_string(&tests).expect("readable tests");
    assert!(
        test_text.contains("#[test]"),
        "views/tests.rs contains no #[test]"
    );
    for path in ["checker.rs", "views/mod.rs"] {
        let text = fs::read_to_string(src.join(path)).expect("readable split entry");
        assert!(text.lines().count() <= 1500, "{path} exceeds 1500 lines");
    }
}

#[test]
fn public_checker_surface_is_still_reexported() {
    #[allow(unused_imports)]
    use slime_check::{
        build_sig_cache, check_gpu_dispatches, check_module, check_module_for_target,
        check_module_for_target_with_edition, check_module_incremental,
        check_module_same_bindings_owned, check_module_tracking_calls, check_module_with_edition,
        check_module_with_options, infer_fn_return_loans, missing_argument, resolve_hir_type,
        try_check_module_incremental_owned, try_check_module_incremental_rekeyed,
        validate_embed_path, CheckResult, CheckSigCache, ClosureKind, ConstLen, DirectCalls,
        DirectSites, Edition, EmbedRequest, ExternLend, FloatTy, GpuDispatchSchedule, HirIdHasher,
        HirIdMap, InferKind, InferVar, IntTy, OwnedCheckOutcome, PointerWidth, ReturnLoanInfo, Ty,
        TypeCtx, VecElem,
    };
    assert!(std::any::type_name::<CheckResult>().contains("CheckResult"));
}

fn diagnostics(src: &str) -> Vec<Diagnostic> {
    let parsed = parse(FileId(0), src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse errors: {:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        !hir.diagnostics.has_errors(),
        "unexpected HIR errors: {:?}",
        hir.diagnostics
    );
    check_module(&hir).diagnostics.into_vec()
}

type RenderedDiagnostic = (Option<&'static str>, String, String, String, Vec<String>);
type ExpectedDiagnostic = (
    Option<&'static str>,
    &'static str,
    &'static str,
    &'static str,
    &'static [&'static str],
);

fn rendered(src: &str) -> Vec<RenderedDiagnostic> {
    diagnostics(src)
        .into_iter()
        .map(|d| {
            let primary = d
                .labels
                .iter()
                .find(|l| l.style == LabelStyle::Primary)
                .expect("diagnostic has a primary label");
            (
                d.code.map(|c| c.as_str()),
                d.message,
                src[primary.span.start as usize..primary.span.end as usize].to_owned(),
                primary.message.clone(),
                d.helps,
            )
        })
        .collect()
}

#[test]
fn moved_modules_keep_exact_diagnostics_messages_and_spans() {
    let cases: &[(&str, &str, Vec<ExpectedDiagnostic>)] = &[
        (
            "traits",
            "trait Tag { fn enabled(self) -> bool }\nstruct Flag { bit: bool }\nfn enabled<T: Tag>(x: T) -> bool { x.enabled() }\nfn run(x: Flag) -> bool { enabled(x) }",
            vec![(
                Some("E0318"),
                "type `Flag` does not satisfy trait bound `Tag` required by `enabled`",
                "enabled(x)",
                "`Flag` does not implement `Tag`",
                &["implement `impl Tag for Flag { ... }`"],
            )],
        ),
        (
            "generics",
            "fn identity<T>(x: T) -> T { x }\nfn main() -> bool { identity(7) }",
            vec![(
                Some("E0301"),
                "type mismatch: expected `bool`, found `i32`",
                "identity(7)",
                "expected `bool`",
                &[],
            )],
        ),
        (
            "effects",
            "pub fn pure() -> f32 { Clock.delta_secs() }",
            vec![(
                Some("E0315"),
                "public function `pure` requires explicit `uses { Clock }` at package boundary",
                "Clock.delta_secs()",
                "requires capability `Clock`",
                &["add `uses { Clock }` to `pub fn pure`"],
            )],
        ),
        (
            "numeric",
            "fn f() -> u8 { 256 }",
            vec![(
                Some("E0319"),
                "integer literal out of range for `u8`",
                "256",
                "value cannot be represented in this type",
                &[],
            )],
        ),
        (
            "errors",
            "fn f() -> bool { 1 }",
            vec![(
                Some("E0301"),
                "type mismatch: expected `bool`, found `i32`",
                "1",
                "expected `bool`",
                &[],
            )],
        ),
        (
            "missing_arg",
            "fn f(a: u32) -> u32 { a }\nfn g() -> u32 { f() }",
            vec![(
                Some("E0309"),
                "missing required argument `a` in call to `f`",
                "f()",
                "missing `a`",
                &[],
            )],
        ),
        (
            "iteration",
            "@copy\nstruct Particle { life: f32 }\nstruct Scene { particles: table<Particle> }\nfn step(mut scene: Scene) { for id, mut p in scene.particles { scene.particles.remove(id) } }",
            vec![(
                Some("E0403"),
                "Cannot call `remove` on `scene.particles` during mutable iteration.",
                "remove",
                "table is exclusively borrowed by loop iterator `p`",
                &["use `scene.particles.retain_mut(|mut p| ...)` to filter in place, or collect IDs into a buffer and remove them after the loop."],
            )],
        ),
        (
            "closures",
            "fn f() { let mut n = 0i32\nlet cb: Fn(i32) -> i32 = |x| { n = n + x; n }\nlet _ = cb(1i32) }",
            vec![(
                Some("E0405"),
                "`Fn` closure cannot mutably capture `n`",
                "n",
                "use `FnMut(...)` for mutable captures",
                &[],
            )],
        ),
        (
            "layout",
            "@copy\nstruct R { next: R }",
            vec![(
                Some("E0408"),
                "recursive value type `R` has infinite size (`R -> next -> R`)",
                "@copy\nstruct R { next: R }",
                "direct value-type cycle without indirection",
                &["break the cycle using `Id<T>` into a `table<T>`, or `Vec<T>`"],
            )],
        ),
        (
            "calls",
            "fn swap(mut a: i32, mut b: i32) {}\nfn f() { let mut x = 1\nswap(mut x, mut x) }",
            vec![
                (
                    Some("E0404"),
                    "Law of Exclusivity violation: mutable access to `x` overlaps with `x`",
                    "mut x",
                    "exclusive mutable access here",
                    &["split disjoint struct fields or copy scalar values into temporaries before the call"],
                ),
                (
                    Some("E0404"),
                    "Law of Exclusivity violation: mutable access to `x` overlaps with `x`",
                    "mut x",
                    "exclusive mutable access here",
                    &["split disjoint struct fields or copy scalar values into temporaries before the call"],
                ),
            ],
        ),
        (
            "views",
            "struct User { name: String }\nfn escalate(u: User) -> mut User { u }",
            vec![
                (
                    Some("E0405"),
                    "cannot return mutable view `mut User` from read-only parameter `u`",
                    "u: User",
                    "source parameter is not mutable",
                    &["declare parameter `u` as `mut`"],
                ),
                (
                    Some("E0405"),
                    "cannot return a mutable view of read-only binding `u`",
                    "u",
                    "cannot escalate shared/immutable access to `mut` view",
                    &["declare `u` as `mut` or return `view ...` instead"],
                ),
                (
                    Some("E0405"),
                    "cannot return mutable view derived from read-only parameter `u`",
                    "u",
                    "cannot escalate read-only source to `mut` view",
                    &["declare parameter `u` as `mut`"],
                ),
            ],
        ),
    ];

    for (name, src, expected) in cases {
        let expected: Vec<RenderedDiagnostic> = expected
            .iter()
            .map(|(code, message, span, label, helps)| {
                (
                    *code,
                    (*message).to_owned(),
                    (*span).to_owned(),
                    (*label).to_owned(),
                    helps.iter().map(|h| (*h).to_owned()).collect(),
                )
            })
            .collect();
        assert_eq!(rendered(src), expected, "case {name}");
    }
}

#[test]
fn clean_program_covering_all_moved_modules_checks_clean() {
    let src = r#"
trait Tag { fn enabled(self) -> bool }
struct Flag { bit: bool }
impl Tag for Flag { fn enabled(self) -> bool { self.bit } }
fn enabled<T: Tag>(x: T) -> bool { x.enabled() }
fn run(x: Flag) -> bool { enabled(x) }
fn identity<T>(x: T) -> T { x }
fn cap() -> f32 uses { Clock } { Clock.delta_secs() }
fn with_cap() -> f32 { with { Clock.Fixed(dt: 0.5) } { Clock.delta_secs() } }
fn byte() -> u8 { 255 }
@copy
struct Particle { life: f32 }
struct Scene { particles: table<Particle> }
fn step(scene: Scene) { for id, mut p in scene.particles { let _ = id; let _ = p.life } }
fn iter_sum() -> i32 {
    let xs = [1, 2, 3]
    let mut s = 0
    for x in xs { s = s + x }
    s
}
fn closure() {
    let mut n = 0i32
    let mut cb: FnMut(i32) -> i32 = |x| { n = n + x; n }
    let _ = cb(1i32)
}
enum Rec<T> { Leaf(T), Children(Vec<Rec<T>>) }
struct User { name: String }
fn shared(u: view User) -> view User { u }
fn inc(mut x: i32) { x += 1 }
fn call() {
    let mut x = 0
    inc(mut x)
}
"#;
    let errors: Vec<_> = diagnostics(src)
        .into_iter()
        .filter(|d| d.is_error())
        .collect();
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
}
