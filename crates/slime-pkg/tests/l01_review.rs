//! Independent adversarial review tests for L01 (HIR/MIR/package semantic contracts).

use slime_check::{infer_hir_contracts, transfer_obligations_for_hir_fn, Ty};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, HirModule, ModuleId};
use slime_mir::semantics::{
    verify_semantic_contracts, Certainty, FunctionContract, TransferRequirement, TransferStatus,
};
use slime_pkg::{compile_package, CompilePkgOptions, TargetKind};
use slime_syntax::parse;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

fn hir_of(source: &str) -> HirModule {
    let parsed = parse(FileId(0), source);
    assert!(!parsed.diagnostics.has_errors(), "{source}: {:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{source}: {:?}", hir.diagnostics);
    hir
}

fn contract<'a>(
    contracts: &'a BTreeMap<slime_hir::DefId, FunctionContract>,
    name: &str,
) -> &'a FunctionContract {
    contracts
        .values()
        .find(|c| c.function == name)
        .unwrap_or_else(|| panic!("missing contract for {name}"))
}

fn package(case: &str, name: &str, version: &str, options: &str, source: &str) -> PathBuf {
    let root = std::env::temp_dir()
        .join(format!("slime_l01_review_{case}_{}", std::process::id()))
        .join(name);
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("fixture directory");
    fs::write(
        root.join("slime.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\n{options}\n"),
    )
    .expect("manifest");
    fs::write(root.join("lib.slime"), source).expect("source");
    root
}

#[test]
fn published_hir_contract_matches_mir_for_transitive_io_and_no_alloc_helper() {
    let case = "transitive_io_noalloc";
    let pkg = package(
        case,
        "iopkg",
        "1.0.0",
        "",
        r#"
fn log_msg() { println("hi") }
pub fn io_caller() { log_msg() }
@no_alloc
fn pure_helper(x: i32) -> i32 { x }
pub fn alloc_caller(x: i32) -> i32 {
    println("alloc")
    pure_helper(x)
}
"#,
    );
    let compiled = compile_package(&pkg, &CompilePkgOptions::default()).expect("compile iopkg");
    let iface = &compiled.interfaces["iopkg"];
    let mut errors = Vec::new();
    for name in ["io_caller", "alloc_caller"] {
        let published = iface
            .functions
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("missing {name}"))
            .contract
            .clone();
        if let Err(errs) = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&published)) {
            errors.push((name, errs));
        }
    }
    assert!(
        errors.is_empty(),
        "unmutated published HIR contracts failed MIR verify: {errors:#?}"
    );
    let _ = fs::remove_dir_all(pkg.parent().expect("case dir"));
}

#[test]
fn published_hir_contract_matches_mir_for_forwarded_mut_param() {
    let case = "forwarded_mut";
    let pkg = package(
        case,
        "mutpkg",
        "1.0.0",
        "",
        r#"
pub struct Counter { n: i32 }
pub fn bump(mut c: Counter) { c.n += 1i32 }
pub fn bump_twice(mut c: Counter) {
    bump(mut c)
    bump(mut c)
}
"#,
    );
    let compiled = compile_package(&pkg, &CompilePkgOptions::default()).expect("compile mutpkg");
    let iface = &compiled.interfaces["mutpkg"];
    for name in ["bump", "bump_twice"] {
        let published = iface
            .functions
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("missing {name}"))
            .contract
            .clone();
        verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&published)).unwrap_or_else(
            |errs| panic!("unmutated published HIR contract for `{name}` failed MIR verify: {errs:?}"),
        );
    }
    let _ = fs::remove_dir_all(pkg.parent().expect("case dir"));
}

#[test]
fn cycle_across_public_contracts_propagates_io_and_assert_and_matches_mir() {
    let case = "cycle_public";
    let pkg = package(
        case,
        "cycpkg",
        "1.0.0",
        "",
        r#"
pub fn even_step(n: i32) -> i32 {
    if n <= 0i32 { 0i32 } else { odd_step(n - 1i32) }
}
pub fn odd_step(n: i32) -> i32 {
    if n <= 0i32 {
        assert false
        0i32
    } else {
        println("tick")
        even_step(n - 1i32)
    }
}
"#,
    );
    let compiled = compile_package(&pkg, &CompilePkgOptions::default()).expect("compile cycpkg");
    let iface = &compiled.interfaces["cycpkg"];
    let even = iface
        .functions
        .iter()
        .find(|f| f.name == "even_step")
        .expect("even_step")
        .contract
        .clone();
    let odd = iface
        .functions
        .iter()
        .find(|f| f.name == "odd_step")
        .expect("odd_step")
        .contract
        .clone();
    assert!(
        even.effects.iter().any(|f| f.value == "io"),
        "even_step in cycle with odd_step must inherit `io` effect: {:?}",
        even.effects
    );
    assert!(
        even.trap_behavior.iter().any(|f| f.value == "AssertFailed"),
        "even_step in cycle with odd_step must inherit `AssertFailed`: {:?}",
        even.trap_behavior
    );
    verify_semantic_contracts(&compiled.mir, &[even.clone(), odd]).unwrap_or_else(|errs| {
        panic!("cyclic published contracts failed MIR verify: {errs:?}")
    });
    let mut omit_trap = even;
    omit_trap
        .trap_behavior
        .retain(|f| f.value != "AssertFailed");
    assert!(
        verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&omit_trap)).is_err(),
        "dropping AssertFailed from cyclic caller must fail MIR verification"
    );
    let _ = fs::remove_dir_all(pkg.parent().expect("case dir"));
}

#[test]
fn nested_error_or_infer_type_arg_is_never_marked_satisfied() {
    let hir = hir_of("pub fn send_box<T>(x: Option<T>) -> i32 { 0i32 }\n");
    let f = hir.fns.values().find(|f| f.name == "send_box").expect("send_box");
    let err_facts = transfer_obligations_for_hir_fn(&hir, f, &[Ty::Error]);
    assert!(
        err_facts
            .iter()
            .filter(|fact| fact.value.subject == "param:x")
            .all(|fact| fact.value.status != TransferStatus::Satisfied),
        "Option<Error> param must NEVER be marked Satisfied: {err_facts:?}"
    );
    assert!(
        err_facts
            .iter()
            .any(|fact| fact.value.subject == "return" && fact.value.status == TransferStatus::Satisfied),
        "concrete i32 return should remain Satisfied: {err_facts:?}"
    );
    let infer_facts = transfer_obligations_for_hir_fn(
        &hir,
        f,
        &[Ty::Infer(slime_check::InferVar {
            id: 0,
            kind: slime_check::InferKind::General,
        })],
    );
    assert!(
        infer_facts
            .iter()
            .filter(|fact| fact.value.subject == "param:x")
            .all(|fact| fact.value.status != TransferStatus::Satisfied),
        "Option<Infer> param must NEVER be marked Satisfied: {infer_facts:?}"
    );
}

#[test]
fn pure_function_target_availability_survives_across_targets() {
    let case = "target_invariance";
    let pkg = package(
        case,
        "purepkg",
        "1.0.0",
        "",
        "pub fn pure_add(a: i32, b: i32) -> i32 { a + b }\n",
    );
    let native = compile_package(
        &pkg,
        &CompilePkgOptions {
            target: TargetKind::Native,
            ..CompilePkgOptions::default()
        },
    )
    .expect("compile native");
    let web = compile_package(
        &pkg,
        &CompilePkgOptions {
            target: TargetKind::Web,
            ..CompilePkgOptions::default()
        },
    )
    .expect("compile web");
    let native_c = &native.interfaces["purepkg"].functions[0].contract;
    let web_c = &web.interfaces["purepkg"].functions[0].contract;
    assert_eq!(
        native_c.target_availability, web_c.target_availability,
        "portable pure_add must publish target-invariant target_availability across native ({:?}) and web ({:?})",
        native_c.target_availability, web_c.target_availability
    );
    let _ = fs::remove_dir_all(pkg.parent().expect("case dir"));
}

#[test]
fn single_fact_mutations_on_escaping_div_reads_writes_and_target_unknown() {
    let case = "extra_mutations";
    let pkg = package(
        case,
        "mut2",
        "1.0.0",
        "",
        r#"
pub struct User { score: i32 }
pub fn keep(u: User) -> view User { u }
pub fn div_pair(a: i32, b: i32) -> i32 { a / b }
"#,
    );
    let compiled = compile_package(&pkg, &CompilePkgOptions::default()).expect("compile mut2");
    let iface = &compiled.interfaces["mut2"];
    let keep = iface
        .functions
        .iter()
        .find(|f| f.name == "keep")
        .expect("keep")
        .contract
        .clone();
    let div_pair = iface
        .functions
        .iter()
        .find(|f| f.name == "div_pair")
        .expect("div_pair")
        .contract
        .clone();

    verify_semantic_contracts(&compiled.mir, &[keep.clone(), div_pair.clone()])
        .expect("unmutated keep and div_pair verify");

    let mut drop_escape = keep.clone();
    drop_escape.escaping_origins.clear();
    assert!(
        verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&drop_escape)).is_err(),
        "dropping escaping_origins must fail MIR verification"
    );

    let mut drop_div = div_pair.clone();
    drop_div.trap_behavior.retain(|f| f.value != "DivideByZero");
    assert!(
        verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&drop_div)).is_err(),
        "dropping DivideByZero while keeping IntegerOverflow must fail MIR verification"
    );

    let mut drop_read = div_pair.clone();
    drop_read.reads.retain(|f| f.value != "param:a");
    assert!(
        verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&drop_read)).is_err(),
        "dropping read param:a must fail MIR verification"
    );

    let mut unknown_target = div_pair;
    for fact in &mut unknown_target.target_availability {
        if fact.value.target == "native" {
            fact.value.available = false;
            fact.certainty = Certainty::Unknown;
        }
    }
    assert!(
        verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&unknown_target)).is_err(),
        "hiding native availability behind Certainty::Unknown must fail MIR verification"
    );

    let _ = fs::remove_dir_all(pkg.parent().expect("case dir"));
}

#[test]
fn cross_package_type_transfer_forgery_for_dep_holder_is_rejected() {
    let case = "cross_pkg_holder";
    let dep = package(
        case,
        "dep",
        "1.0.0",
        "trusted = true",
        "pub struct Holder { p: Ptr<i32> }\n",
    );
    let app = package(
        case,
        "app",
        "1.0.0",
        "trusted = true\n[dependencies]\ndep = { path = \"../dep\", allow_trusted = true }",
        "use dep.Holder\npub fn take_dep(h: Holder) -> i32 { 0i32 }\npub fn take_dep_qual(h: dep.Holder) -> i32 { 0i32 }\n",
    );
    let compiled = compile_package(&app, &CompilePkgOptions::default()).expect("compile app");
    let take_dep = compiled.interfaces["app"]
        .functions
        .iter()
        .find(|f| f.name == "take_dep")
        .expect("take_dep")
        .contract
        .clone();
    assert!(take_dep.transfer_obligations.iter().any(|f| {
        f.value.subject == "param:h"
            && f.value.requirement == TransferRequirement::Send
            && f.value.status == TransferStatus::Violated
    }), "{:?}", take_dep.transfer_obligations);

    verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&take_dep))
        .expect("unmutated cross-pkg take_dep verifies");

    // Mutate `type_transfer` entry for `dep.Holder` to `Satisfied`.
    let mut forged_tt = take_dep;
    let mut touched = false;
    for fact in &mut forged_tt.type_transfer {
        if fact.value.name.contains("Holder") && fact.value.requirement == TransferRequirement::Send {
            fact.value.status = TransferStatus::Satisfied;
            touched = true;
        }
    }
    assert!(touched, "app contract should carry type_transfer for Holder");
    assert!(
        verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&forged_tt)).is_err(),
        "forging Satisfied on cross-package dep.Holder type_transfer must fail MIR verification"
    );
    let _ = fs::remove_dir_all(dep.parent().expect("case dir"));
}

#[test]
fn diamond_call_graph_scales_without_exponential_blowup() {
    let mut src = String::from(
        "pub fn leaf(x: i32) -> i32 uses { Clock } { let _ = Clock.delta_secs()\nassert x >= 0i32\nx }\n",
    );
    for i in (0..20).rev() {
        let next = if i == 19 {
            "leaf".to_owned()
        } else {
            format!("node_{}", i + 1)
        };
        src.push_str(&format!(
            "pub fn node_{i}(x: i32) -> i32 {{ {next}(x) + {next}(x) }}\n"
        ));
    }
    let start = std::time::Instant::now();
    let hir = hir_of(&src);
    let contracts = infer_hir_contracts(&hir);
    let elapsed = start.elapsed();
    assert!(elapsed.as_secs() < 5, "diamond inference too slow: {elapsed:?}");
    let root = contract(&contracts, "node_0");
    assert!(root.effects.iter().any(|f| f.value == "Clock"));
    assert!(root.trap_behavior.iter().any(|f| f.value == "AssertFailed"));
}
