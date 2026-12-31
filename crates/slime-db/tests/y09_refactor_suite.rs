//! Comprehensive Y09 verification: refactors, migrations, stale checks, and 10,000-try rename fuzz.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use slime_db::{
    apply_refactor_plan_checked, MigrationStep, RefactorPlan, SlimeDb,
};
use slime_diagnostics::{apply_non_overlapping_edits, Suggestion};
use slime_lower::{compile_to_mir_for_target_with_edition, BuildProfile};
use slime_pkg::TargetKind;
use slime_syntax::{format_source_with_edition, Edition};
use slime_vm::{NullCapabilities, Value, Vm};

fn apply_plan_in_mem(src: &str, plan: &RefactorPlan) -> String {
    let edits: Vec<Suggestion> = plan
        .edits
        .iter()
        .map(|e| Suggestion::safe(&plan.kind, e.span, e.new_text.clone()))
        .collect();
    let (out, accepted) = apply_non_overlapping_edits(src, &edits);
    assert_eq!(accepted.len(), edits.len(), "plan `{}` had overlapping edits", plan.kind);
    out
}

fn eval_main(src: &str, ed: Edition) -> Result<Value, String> {
    let mir = compile_to_mir_for_target_with_edition(
        "y09_eval",
        src,
        BuildProfile::Dev,
        TargetKind::Native.pointer_width(),
        ed,
    )
    .map_err(|ds| {
        ds.iter()
            .map(|d| d.message.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    })?;
    let main_id = mir.func_by_name("main").ok_or("missing main")?.id;
    let mut vm = Vm::new(&mir);
    let mut caps = NullCapabilities;
    vm.call(main_id, Vec::new(), &mut caps, None)
        .map_err(|e| e.to_string())
}

fn temp_ws(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_y09_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp ws");
    dir
}

#[test]
fn extract_function_and_inline_preserve_vm_behavior() {
    let src = concat!(
        "fn compute(a: i32, b: i32) -> i32 {\n",
        "    let doubled = a + b\n",
        "    doubled * 2\n",
        "}\n",
        "pub fn main() -> i32 { compute(6, 9) }\n",
    );
    let before = eval_main(src, Edition::V04).expect("baseline main");
    assert_eq!(before, Value::I32(30));

    let mut db = SlimeDb::new();
    let rep = db.set_file("ex.slime", src);
    let start = src.find("a + b").expect("start") as u32;
    let end = start + 5;
    let plan = db
        .plan_extract_function(rep.file, start, end, "sum_pair")
        .expect("extract");
    let extracted = apply_plan_in_mem(src, &plan);
    assert!(extracted.contains("fn sum_pair("), "got:\n{extracted}");
    assert!(extracted.contains("sum_pair(a, b)"), "got:\n{extracted}");
    assert_eq!(eval_main(&extracted, Edition::V04).expect("extracted main"), before);

    // Inline local variable `doubled`.
    let inline_off = src.find("doubled * 2").expect("local use") as u32;
    let inl_local = db.plan_inline(rep.file, inline_off, false).expect("inline local");
    let inl_src = apply_plan_in_mem(src, &inl_local);
    assert!(!inl_src.contains("let doubled"), "got:\n{inl_src}");
    assert!(inl_src.contains("(a + b) * 2"), "precedence lost:\n{inl_src}");
    assert_eq!(eval_main(&inl_src, Edition::V04).expect("inlined local main"), before);

    // Inline single-expression function call `add_k(x, y)`.
    let fn_src = concat!(
        "fn add_k(x: i32, y: i32) -> i32 { x + y }\n",
        "pub fn main() -> i32 { add_k(10, 20) * 2 }\n",
    );
    let mut db2 = SlimeDb::new();
    let r2 = db2.set_file("inl_fn.slime", fn_src);
    let call_off = fn_src.find("add_k(10").expect("call") as u32;
    let inl_fn = db2.plan_inline(r2.file, call_off, false).expect("inline fn");
    let inl_fn_src = apply_plan_in_mem(fn_src, &inl_fn);
    assert_eq!(eval_main(&inl_fn_src, Edition::V04).expect("inlined fn"), Value::I32(60));
}

#[test]
fn organize_imports_and_missing_match_arms_and_explain_type() {
    let imp_src = concat!(
        "// Keep this comment\n",
        "use alpha.{zeta, unused_a, beta}\n",
        "use std.io\n",
        "use alpha.beta\n",
        "use dead_pkg.nope\n",
        "pub use reexport.Thing\n",
        "pub fn main() -> i32 { beta() + zeta() + io.len() }\n",
    );
    let mut db = SlimeDb::new();
    let r = db.set_file("imp.slime", imp_src);
    let org = db.plan_organize_imports(r.file).expect("organize imports");
    let out = apply_plan_in_mem(imp_src, &org);
    assert!(out.contains("// Keep this comment"), "comment dropped:\n{out}");
    assert!(out.contains("use std.io"), "std import missing:\n{out}");
    assert!(out.contains("use alpha.{beta, zeta}"), "sort/prune failed:\n{out}");
    assert!(!out.contains("unused_a"), "unused kept:\n{out}");
    assert!(!out.contains("dead_pkg"), "dead kept:\n{out}");
    assert!(out.contains("pub use reexport.Thing"), "pub use dropped:\n{out}");

    let match_src = concat!(
        "enum Color { Red, Green(i32), Blue { shade: i32 } }\n",
        "fn code(c: Color) -> i32 {\n",
        "    match c {\n",
        "        Color.Red => 1,\n",
        "    }\n",
        "}\n",
    );
    let r2 = db.set_file("match.slime", match_src);
    let m_off = match_src.find("match c").expect("match") as u32;
    let arms_plan = db.plan_missing_match_arms(r2.file, m_off).expect("missing arms");
    let arms_out = apply_plan_in_mem(match_src, &arms_plan);
    assert!(arms_out.contains("Color.Green(v0)"), "got:\n{arms_out}");
    assert!(arms_out.contains("Color.Blue { shade }"), "got:\n{arms_out}");

    let ty_src = "fn double_val(n: i32) -> i32 { let res = n * 2\n res }\n";
    let r3 = db.set_file("ty.slime", ty_src);
    let t_off = ty_src.find("res =").expect("res") as u32;
    let ex = db.explain_inferred_type(r3.file, t_off).expect("explain type");
    assert_eq!(ex.type_str, "i32");
    assert!(!ex.reasons.is_empty());
}

#[test]
fn cross_pkg_enum_migration_move_generic_method_and_stale_guard() {
    let root = temp_ws("migration");
    let core_dir = root.join("core_pkg");
    let extra_dir = root.join("extra_pkg");
    let untouched_dir = root.join("untouched_pkg");
    let app_dir = root.join("app_pkg");
    for d in [&core_dir, &extra_dir, &untouched_dir, &app_dir] {
        fs::create_dir_all(d.join("src")).expect("mkdir src");
    }
    fs::write(
        core_dir.join("slime.toml"),
        "[package]\nname = \"core_pkg\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("core toml");
    let core_src = concat!(
        "/// Core status enum.\n",
        "pub enum Status {\n",
        "    Idle,\n",
        "    Active(i32),\n",
        "}\n",
        "/// Preserved comment above generic helper.\n",
        "/// Links `core_pkg.pick_first`.\n",
        "pub fn pick_first<T>(a: T, b: T) -> T { a }\n",
    );
    fs::write(core_dir.join("src/lib.slime"), core_src).expect("core src");

    fs::write(
        extra_dir.join("slime.toml"),
        "[package]\nname = \"extra_pkg\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("extra toml");
    fs::write(
        extra_dir.join("src/lib.slime"),
        "pub fn existing() -> i32 { 1 }\n",
    )
    .expect("extra src");

    fs::write(
        untouched_dir.join("slime.toml"),
        "[package]\nname = \"untouched_pkg\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("untouched toml");
    fs::write(
        untouched_dir.join("src/lib.slime"),
        "pub fn stable_id() -> i32 { 99 }\n",
    )
    .expect("untouched src");

    fs::write(
        app_dir.join("slime.toml"),
        "[package]\nname = \"app_pkg\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[lib]\npath = \"src/lib.slime\"\n[dependencies]\ncore_pkg = { path = \"../core_pkg\" }\nextra_pkg = { path = \"../extra_pkg\" }\nuntouched_pkg = { path = \"../untouched_pkg\" }\n",
    )
    .expect("app toml");
    fs::write(
        app_dir.join("src/lib.slime"),
        concat!(
            "use core_pkg.{Status, pick_first}\n",
            "use untouched_pkg.stable_id\n",
            "pub fn main() -> i32 {\n",
            "    let s = Status.Active(pick_first(7, 3))\n",
            "    match s {\n",
            "        Status.Idle => 0,\n",
            "        Status.Active(v) => v + stable_id(),\n",
            "    }\n",
            "}\n",
        ),
    )
    .expect("app src");

    let mut db = SlimeDb::new();
    db.load_workspace(&app_dir, TargetKind::Native)
        .expect("load workspace");
    let core_entry = fs::canonicalize(core_dir.join("src/lib.slime")).expect("canon");
    let core_fid = db.file_id(&core_entry.to_string_lossy()).expect("core fid");
    let untouched_before = db
        .workspace()
        .expect("ws")
        .packages
        .get("untouched_pkg")
        .expect("untouched")
        .pub_iface_hash
        .0;

    let move_off = core_src.find("pub fn pick_first").expect("pick_first") as u32 + 7;
    let plan = db
        .plan_api_migration(&[
            MigrationStep::RenameEnumVariant {
                file: core_fid,
                enum_name: "Status".to_owned(),
                old_variant: "Active".to_owned(),
                new_variant: "Running".to_owned(),
            },
            MigrationStep::AddEnumVariant {
                file: core_fid,
                enum_name: "Status".to_owned(),
                variant_decl: "Paused".to_owned(),
                default_arm: "Status.Paused => 0".to_owned(),
            },
            MigrationStep::MoveMethod {
                file: core_fid,
                offset: move_off,
                target_pkg: "extra_pkg".to_owned(),
                target_type: None,
            },
        ])
        .expect("migration plan");

    assert!(plan.untouched_packages.contains(&"untouched_pkg".to_owned()));
    assert!(plan.preserved_build_identities.contains_key("untouched_pkg"));
    assert!(plan.preview_diff.contains("Running"));
    assert!(plan.preview_diff.contains("Paused"));
    assert!(plan.preview_diff.contains("pick_first"));

    // Stale editor SHA-256 must fail closed before writing a single byte.
    let mut bad_sha = BTreeMap::new();
    bad_sha.insert(core_entry.to_string_lossy().into_owned(), "0".repeat(64));
    assert!(apply_refactor_plan_checked(&plan, Some(&bad_sha)).is_err());

    // Apply cleanly and verify disk changes preserve comments, doc links, and untouched package hash.
    apply_refactor_plan_checked(&plan, None).expect("apply migration");
    let extra_after = fs::read_to_string(extra_dir.join("src/lib.slime")).expect("extra after");
    assert!(extra_after.contains("Preserved comment above generic helper."));
    assert!(extra_after.contains("pub fn pick_first<T>(a: T, b: T) -> T"));
    let app_after = fs::read_to_string(app_dir.join("src/lib.slime")).expect("app after");
    assert!(app_after.contains("Status.Running"));
    assert!(app_after.contains("Status.Paused => 0"));

    let mut db_after = SlimeDb::new();
    db_after
        .load_workspace(&app_dir, TargetKind::Native)
        .expect("reload after");
    let untouched_after = db_after
        .workspace()
        .expect("ws after")
        .packages
        .get("untouched_pkg")
        .expect("untouched after")
        .pub_iface_hash
        .0;
    assert_eq!(untouched_before, untouched_after, "untouched build identity changed");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn rename_never_changes_meaning_in_10000_tries() {
    let templates = [
        "fn helper(x: i32, y: i32) -> i32 { let t = x + y\n t * 2 }\npub fn main() -> i32 { helper(4, 5) }\n",
        "struct Pair { a: i32, b: i32 }\nfn mk(a: i32, b: i32) -> Pair { Pair { a, b } }\npub fn main() -> i32 { let p = mk(3, 7)\n p.a + p.b }\n",
        "enum State { Off, On(i32) }\nfn run(s: State) -> i32 { match s { State.Off => 0, State.On(n) => n + 1 } }\npub fn main() -> i32 { run(State.On(11)) }\n",
        "fn outer(v: i32) -> i32 { let z = 10\n let r = { let z = v + 1\n z * 2 }\n r + z }\npub fn main() -> i32 { outer(6) }\n",
        "/// Doc for `scale`.\nfn scale(n: i32) -> i32 { n * 3 }\npub fn main() -> i32 { scale(7) }\n",
    ];
    let target_offsets: Vec<Vec<usize>> = vec![
        vec![10, 18, 40, 3],
        vec![14, 22, 37, 74],
        vec![13, 18, 35, 76],
        vec![9, 32, 54],
        vec![24, 30],
    ];
    let candidate_names = [
        "alpha", "beta", "gamma", "delta", "eps", "x", "y", "a", "b", "t", "z", "n",
        "helper", "mk", "run", "fn", "match", "let", "On", "Off", "State", "Pair", "main",
        "v_1", "v_2", "renamed_sym",
    ];
    let expected_vals = [
        Value::I32(18),
        Value::I32(10),
        Value::I32(12),
        Value::I32(24),
        Value::I32(21),
    ];

    let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next_u64 = || -> u64 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };

    let mut accepted = 0usize;
    let mut rejected = 0usize;
    let mut db = SlimeDb::new();
    for trial in 0..10_000usize {
        let t_idx = (next_u64() as usize) % templates.len();
        let src = templates[t_idx];
        let offsets = &target_offsets[t_idx];
        let off = offsets[(next_u64() as usize) % offsets.len()] as u32;
        let new_name = candidate_names[(next_u64() as usize) % candidate_names.len()];
        let rep = db.set_file("fuzz.slime", src);
        match db.plan_rename(rep.file, off, new_name) {
            Ok(plan) => {
                let edits: Vec<Suggestion> = plan
                    .edits
                    .iter()
                    .map(|e| Suggestion::safe("fuzz-rename", e.span, e.new_text.clone()))
                    .collect();
                let (rewritten, applied) = apply_non_overlapping_edits(src, &edits);
                assert_eq!(applied.len(), edits.len(), "trial {trial}: overlapping edits");
                let got = eval_main(&rewritten, Edition::V04).unwrap_or_else(|err| {
                    panic!(
                        "trial {trial}: accepted rename `{}` -> `{new_name}` broke compile/run: {err}\nsrc:\n{rewritten}",
                        plan.old_name
                    )
                });
                assert_eq!(
                    got, expected_vals[t_idx],
                    "trial {trial}: rename `{}` -> `{new_name}` changed meaning!\n{rewritten}",
                    plan.old_name
                );
                accepted += 1;
            }
            Err(_) => {
                rejected += 1;
            }
        }
    }
    assert!(accepted > 1000 && rejected > 500, "skewed fuzz: accepted={accepted} rejected={rejected}");
}

#[test]
fn formatter_is_idempotent_and_preserves_meaning_on_random_programs() {
    let mut rng: u64 = 0xD1B5_4A32_D192_ED03;
    let mut next_u64 = || -> u64 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let ops = ["+", "-", "*"];
    for i in 0..250usize {
        let a = ((next_u64() % 20) as i32) - 10;
        let b = ((next_u64() % 20) as i32) - 10;
        let c = ((next_u64() % 10) as i32) + 1;
        let op1 = ops[(next_u64() as usize) % ops.len()];
        let op2 = ops[(next_u64() as usize) % ops.len()];
        let src = format!(
            "// random program {i}\nfn  calc( x : i32 , y:i32 )->i32{{  let  t = ({a} {op1} x) {op2} (y + {c})\n  if t > 0 {{ t }} else {{ 0 - t }}  }}\npub fn main()->i32{{ calc({a}, {b}) }}\n"
        );
        let once = format_source_with_edition(&src, Edition::V04).expect("fmt once");
        let twice = format_source_with_edition(&once, Edition::V04).expect("fmt twice");
        assert_eq!(once, twice, "formatter unstable on program {i}");
        assert_eq!(
            eval_main(&src, Edition::V04).expect("orig"),
            eval_main(&once, Edition::V04).expect("formatted"),
            "formatter changed meaning on program {i}"
        );
    }
}

#[test]
fn test_explorer_and_profile_summary_report_real_metadata() {
    let src = concat!(
        "fn helper(n: i32) -> i32 {\n",
        "    let mut acc = 0\n",
        "    for i in 0..n {\n",
        "        for j in 0..n {\n",
        "            acc += i + j\n",
        "        }\n",
        "    }\n",
        "    acc\n",
        "}\n",
        "test \"check helper\" { assert helper(3) == 18 }\n",
    );
    let mut db = SlimeDb::new();
    let r = db.set_file("prof.slime", src);
    let tests = db.test_explorer(Some(r.file));
    assert_eq!(tests.len(), 1);
    assert_eq!(tests[0].name, "check helper");
    let prof = db.profile_summary(r.file);
    let h = prof.iter().find(|p| p.fn_name == "helper").expect("helper");
    assert_eq!(h.growth, "O(n^2)");
    assert_eq!(h.max_nesting, 2);
}

#[test]
fn inline_local_refuses_mutation_shadowing_and_side_effects_and_pub_fn_delete() {
    // 1. Free variable mutated between `let t = v + 1` and use of `t` (2 -> 11 bug).
    let mut_src = "fn g() -> i32 {\n    let mut v = 1\n    let t = v + 1\n    v = 10\n    t\n}\n";
    let mut db = SlimeDb::new();
    let r = db.set_file("mut_dep.slime", mut_src);
    let t_off = mut_src.rfind('t').expect("use of t") as u32;
    assert!(
        db.plan_inline(r.file, t_off, false).is_err(),
        "must refuse inlining `t` across mutation of `v`"
    );

    // 2. Free variable shadowed between declaration and use.
    let sh_src = "fn g() -> i32 {\n    let v = 1\n    let t = v + 1\n    let v = 10\n    t\n}\n";
    let mut db2 = SlimeDb::new();
    let r2 = db2.set_file("sh_dep.slime", sh_src);
    let t2_off = sh_src.rfind('t').expect("use of t") as u32;
    assert!(
        db2.plan_inline(r2.file, t2_off, false).is_err(),
        "must refuse inlining `t` across shadowing of `v`"
    );

    // 3. Single-use side-effectful initializer.
    let fx_src = "fn side() -> i32 { 7 }\nfn g() -> i32 {\n    let t = side()\n    let y = 3\n    y + t\n}\n";
    let mut db3 = SlimeDb::new();
    let r3 = db3.set_file("fx.slime", fx_src);
    let t3_off = fx_src.rfind('t').expect("use of t") as u32;
    assert!(
        db3.plan_inline(r3.file, t3_off, false).is_err(),
        "must refuse inlining side-effectful call even when used once"
    );

    // 4. `inline-fn` wraps `if` argument and refuses `remove_def` on `pub fn`.
    let pub_src = "pub fn dbl(x: i32) -> i32 { x * 2 }\npub fn main() -> i32 { dbl(if true { 3 } else { 4 }) }\n";
    let mut db4 = SlimeDb::new();
    let r4 = db4.set_file("pub_inl.slime", pub_src);
    let c_off = pub_src.find("dbl(if").expect("call") as u32;
    let plan = db4.plan_inline(r4.file, c_off, true).expect("inline pub fn call");
    let out = apply_plan_in_mem(pub_src, &plan);
    assert!(out.contains("pub fn dbl("), "must not remove pub fn def:\n{out}");
    assert_eq!(eval_main(&out, Edition::V04).expect("eval"), Value::I32(6));
}
