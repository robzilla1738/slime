//! L01 semantic-contract controls: canonical facts, provenance, cycles, package
//! boundaries, transformations, widening rejection, and independent MIR checks.

use slime_check::infer_hir_contracts;
use slime_diagnostics::FileId;
use slime_hir::{lower_module, HirModule, ModuleId};
use slime_mir::semantics::{
    contract_widens, infer_mir_contract, verify_semantic_contracts, AllocationFact, Certainty,
    ContractVisibility, FactOrigin, FunctionContract, SuspensionFact, TransferRequirement,
    TransferStatus,
};
use slime_pkg::{compile_package, compare_upgrade, CompilePkgOptions, PackageInterface, TargetKind};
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

fn contract<'a>(contracts: &'a BTreeMap<slime_hir::DefId, FunctionContract>, name: &str) -> &'a FunctionContract {
    contracts
        .values()
        .find(|contract| contract.function == name)
        .unwrap_or_else(|| panic!("missing contract for {name}"))
}

#[test]
fn canonical_facts_carry_spans_certainty_origin_and_cycle_fixed_point() {
    let src = r#"
fn tick() uses { Clock } { let _ = Clock.delta_secs() }
fn left(n: i32) -> i32 { if n <= 0i32 { 0i32 } else { right(n - 1i32) } }
fn right(n: i32) -> i32 { if n <= 0i32 { 0i32 } else { left(n - 1i32) } }
pub fn root(n: i32) -> i32 { left(n) }
pub fn timed(x: i32) -> i32 { tick()
x }
fn call_indirect(f: fn(i32) -> i32, x: i32) -> i32 { f(x) }
"#;
    let hir = hir_of(src);
    let contracts = infer_hir_contracts(&hir);
    assert!(contracts.values().all(|contract| contract.version == 1));
    assert!(contracts.values().all(|contract| {
        contract
            .effects
            .iter()
            .chain(&contract.reads)
            .chain(&contract.writes)
            .chain(&contract.consumed)
            .all(|fact| !fact.span.is_synthetic())
    }));

    let tick = contract(&contracts, "tick");
    assert_eq!(tick.visibility, ContractVisibility::Private);
    assert!(tick.effects.iter().any(|fact| {
        fact.value == "Clock"
            && fact.certainty == Certainty::Proven
            && fact.origin == FactOrigin::Declared
            && !fact.span.is_synthetic()
    }));

    let timed = contract(&contracts, "timed");
    assert!(timed.effects.iter().any(|fact| {
        fact.value == "Clock"
            && fact.certainty == Certainty::Proven
            && fact.origin == FactOrigin::PublicInference
    }));
    assert_eq!(timed.allocation.value, AllocationFact::Unknown);
    assert_eq!(timed.allocation.certainty, Certainty::Unknown);
    assert_eq!(timed.possible_suspension.value, SuspensionFact::NoSuspend);

    for name in ["left", "right", "root"] {
        let cyclic = contract(&contracts, name);
        assert_eq!(cyclic.allocation.value, AllocationFact::NoAlloc, "{name}");
        assert_eq!(
            cyclic.possible_suspension.value,
            SuspensionFact::NoSuspend,
            "{name}"
        );
    }

    let indirect = contract(&contracts, "call_indirect");
    assert_eq!(indirect.allocation.value, AllocationFact::Unknown);
    assert_eq!(indirect.allocation.certainty, Certainty::Unknown);
    assert_eq!(indirect.possible_suspension.value, SuspensionFact::Unknown);
    assert!(indirect.trap_behavior.iter().any(|fact| {
        fact.value == "unknown" && fact.certainty == Certainty::Unknown
    }));
    assert!(indirect
        .writes
        .iter()
        .any(|fact| fact.value == "unknown" && fact.certainty == Certainty::Unknown));

    // Canonical ordering and digest do not depend on insertion order.
    let mut reversed = timed.clone();
    reversed.effects.reverse();
    reversed.reads.reverse();
    reversed.transfer_obligations.reverse();
    assert_eq!(timed.canonical_json(), reversed.canonical_json());
    assert_eq!(timed.fingerprint(), reversed.fingerprint());
    assert!(timed.canonical_json().starts_with("{\"version\":1,"));
}

#[test]
fn ownership_facts_record_reads_writes_consumed_escaping_and_disjointness() {
    let src = r#"
struct Pair { a: i32, b: i32 }
struct User { score: i32 }
fn eat(take x: Pair) {}
fn edit(mut p: Pair, take q: Pair) -> i32 { p.a = 1i32
p.b = 2i32
eat(take q)
0i32 }
fn keep(u: User) -> view User { u }
"#;
    let contracts = infer_hir_contracts(&hir_of(src));
    let edit = contract(&contracts, "edit");
    assert!(edit.reads.iter().any(|fact| fact.value == "param:p.a"));
    assert!(edit.writes.iter().any(|fact| {
        fact.value == "param:p.a" && fact.certainty == Certainty::Proven
    }));
    assert!(edit.writes.iter().any(|fact| {
        fact.value == "param:p.b" && fact.certainty == Certainty::Proven
    }));
    assert!(edit.consumed.iter().any(|fact| {
        fact.value == "param:q" && fact.origin == FactOrigin::Declared
    }));
    assert!(edit.consumed.iter().any(|fact| {
        fact.value == "param:q" && fact.origin == FactOrigin::Body
    }));
    assert!(edit.disjointness.iter().any(|fact| {
        fact.value.left == "param:p.a" && fact.value.right == "param:p.b"
    }));
    let keep = contract(&contracts, "keep");
    assert!(keep.escaping_origins.iter().any(|fact| {
        fact.value == "return<-param:u:shared" && fact.certainty == Certainty::Proven
    }));
}

#[test]
fn widening_effects_allocation_and_suspension_is_detected() {
    let old = hir_of("pub fn work() -> i32 { 1i32 }");
    let new = hir_of(
        "pub fn work() -> i32 uses { Clock } { let _ = Clock.delta_secs()\n1i32 }",
    );
    let old_contract = contract(&infer_hir_contracts(&old), "work").clone();
    let new_contract = contract(&infer_hir_contracts(&new), "work").clone();
    let widened = contract_widens(&old_contract, &new_contract);
    assert!(widened.iter().any(|entry| entry == "effect `Clock`"), "{widened:?}");

    let old_alloc = hir_of("@no_alloc\npub fn clean() -> i32 { 1i32 }");
    let new_alloc = hir_of("pub fn clean() -> i32 { println(\"hi\")\n1i32 }");
    let old_alloc_contract = contract(&infer_hir_contracts(&old_alloc), "clean").clone();
    let new_alloc_contract = contract(&infer_hir_contracts(&new_alloc), "clean").clone();
    assert_eq!(old_alloc_contract.allocation.value, AllocationFact::NoAlloc);
    assert_eq!(new_alloc_contract.allocation.value, AllocationFact::MayAlloc);
    let widened = contract_widens(&old_alloc_contract, &new_alloc_contract);
    assert!(widened.iter().any(|entry| entry == "allocation"), "{widened:?}");
    assert!(widened.iter().any(|entry| entry == "effect `io`"), "{widened:?}");

    let old_suspend = hir_of("pub fn wait() -> i32 { 1i32 }");
    let new_suspend = hir_of(
        "pub fn wait(ch: Chan<i32>) -> i32 { let _ = ch.recv()\n1i32 }",
    );
    let old_suspend_contract = contract(&infer_hir_contracts(&old_suspend), "wait").clone();
    let new_suspend_contract = contract(&infer_hir_contracts(&new_suspend), "wait").clone();
    assert_eq!(
        old_suspend_contract.possible_suspension.value,
        SuspensionFact::NoSuspend
    );
    assert_eq!(
        new_suspend_contract.possible_suspension.value,
        SuspensionFact::MaySuspend
    );
    let widened = contract_widens(&old_suspend_contract, &new_suspend_contract);
    assert!(widened.iter().any(|entry| entry == "suspension"), "{widened:?}");
}

#[test]
fn transfer_obligations_survive_erasure_and_specialization() {
    let src = r#"
fn publish<T>(ch: Chan<T>, item: T) { let _ = ch.send(item) }
fn secret_value(x: Secret<i32>) { let lock = Lock.new(x) }
fn raw_value(x: str) { let lock = Lock.new(x) }
"#;
    let contracts = infer_hir_contracts(&hir_of(src));

    let publish = contract(&contracts, "publish");
    let send_required = publish
        .transfer_obligations
        .iter()
        .find(|fact| {
            fact.value.requirement == TransferRequirement::Send
                && fact.value.status == TransferStatus::Required
        })
        .expect("generic Send obligation");
    assert_eq!(send_required.value.subject, "type_param:T");

    let mut substitutions = BTreeMap::new();
    substitutions.insert("T".to_owned(), "i32".to_owned());
    let satisfied = publish.specialize("publish_i32", &substitutions);
    assert!(satisfied.transfer_obligations.iter().any(|fact| {
        fact.value.requirement == TransferRequirement::Send
            && fact.value.status == TransferStatus::Satisfied
            && fact.origin == FactOrigin::Specialization
    }));
    let mut bad = BTreeMap::new();
    bad.insert("T".to_owned(), "str".to_owned());
    let violated = publish.specialize("publish_str", &bad);
    assert!(violated.transfer_obligations.iter().any(|fact| {
        fact.value.requirement == TransferRequirement::Send
            && fact.value.status == TransferStatus::Violated
    }));

    let secret = contract(&contracts, "secret_value");
    let secret_send = secret
        .transfer_obligations
        .iter()
        .find(|fact| fact.value.requirement == TransferRequirement::Send)
        .expect("Secret Send obligation");
    assert_eq!(secret_send.value.status, TransferStatus::Satisfied);
    assert!(secret_send.value.detail.contains("Secret<i32>"));
    let erased = secret.erase_wrapper("Secret");
    let erased_send = erased
        .transfer_obligations
        .iter()
        .find(|fact| fact.value.requirement == TransferRequirement::Send)
        .expect("erased Send obligation");
    assert_eq!(erased_send.value.requirement, TransferRequirement::Send);
    assert_eq!(erased_send.value.status, TransferStatus::Satisfied);
    assert_eq!(erased_send.value.detail, "i32");
    assert_eq!(erased_send.origin, FactOrigin::Erasure);

    let raw = contract(&contracts, "raw_value");
    assert!(raw.transfer_obligations.iter().any(|fact| {
        fact.value.requirement == TransferRequirement::Send
            && fact.value.status == TransferStatus::Violated
            && fact.value.detail.contains("str")
    }));
}

#[test]
fn facts_survive_inlining_and_watch_edit() {
    let src = r#"
fn helper(x: i32) -> i32 uses { Clock } { let _ = Clock.delta_secs()
x }
pub fn caller(x: i32) -> i32 { helper(x) }
"#;
    let inlined = r#"
pub fn caller(x: i32) -> i32 uses { Clock } { let _ = Clock.delta_secs()
x }
"#;
    let called = infer_hir_contracts(&hir_of(src));
    let plain = infer_hir_contracts(&hir_of(inlined));
    let called = contract(&called, "caller");
    let plain = contract(&plain, "caller");
    assert_eq!(
        called.effects.iter().map(|f| &f.value).collect::<Vec<_>>(),
        plain.effects.iter().map(|f| &f.value).collect::<Vec<_>>()
    );
    assert_eq!(called.allocation.value, plain.allocation.value);
    assert_eq!(called.possible_suspension.value, plain.possible_suspension.value);
    assert_eq!(
        called.trap_behavior.iter().map(|f| &f.value).collect::<Vec<_>>(),
        plain.trap_behavior.iter().map(|f| &f.value).collect::<Vec<_>>()
    );
    assert!(called.effects.iter().any(|fact| fact.value == "Clock"));
    assert!(called.reads.iter().any(|fact| {
        fact.value == "param:x" && fact.origin == FactOrigin::Body
    }));

    let before = hir_of("pub fn edited(x: i32) -> i32 uses { Clock } { let _ = Clock.delta_secs()\nx }");
    let watched = before_source_with_blank_lines();
    let after = hir_of(&watched);
    let before_contract = contract(&infer_hir_contracts(&before), "edited").clone();
    let after_contract = contract(&infer_hir_contracts(&after), "edited").clone();
    assert!(before_contract.facts_equivalent(&after_contract));
    assert_ne!(before_contract.span_for_git_test(), after_contract.span_for_git_test());
    let effect = after_contract
        .effects
        .iter()
        .find(|fact| fact.value == "Clock")
        .expect("Clock effect");
    let slice = &watched[effect.span.start as usize..effect.span.end as usize];
    assert!(slice.contains("fn edited") || slice.contains("Clock"), "{slice}");
    let _ = slice;
}

fn before_source_with_blank_lines() -> String {
    "\n\n\npub fn edited(x: i32) -> i32 uses { Clock } { let _ = Clock.delta_secs()\nx }".to_owned()
}

trait ContractSpanProbe {
    fn span_for_git_test(&self) -> slime_mir::Span;
}

impl ContractSpanProbe for FunctionContract {
    fn span_for_git_test(&self) -> slime_mir::Span {
        self.effects
            .first()
            .map(|fact| fact.span)
            .unwrap_or_else(slime_mir::Span::synthetic)
    }
}

fn package(case: &str, name: &str, version: &str, options: &str, source: &str) -> PathBuf {
    let root = std::env::temp_dir()
        .join(format!("slime_l01_{case}_{}", std::process::id()))
        .join(name);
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
fn facts_survive_package_boundary_and_mir_rejects_mutated_facts() {
    let case = "mir_mutation";
    let dep = package(
        case,
        "mathpkg",
        "1.0.0",
        "",
        r#"
@no_alloc
pub fn pure_add(a: i32, b: i32) -> i32 { a + b }
pub fn touch(x: i32) -> i32 uses { Clock } { let _ = Clock.delta_secs()
x }
pub fn assert_pos(x: i32) -> i32 { assert x > 0i32
x }
pub fn maybe_wait(ch: Chan<i32>) -> i32 { let _ = ch.recv()

7i32 }
"#,
    );
    let app = package(
        case,
        "app",
        "1.0.0",
        "[dependencies]\nmathpkg = { path = \"../mathpkg\", capabilities = [\"Clock\"] }",
        "use mathpkg.{touch, pure_add}\npub fn run(x: i32) -> i32 uses { Clock } { touch(pure_add(x, 1i32)) }\n",
    );
    let compiled = compile_package(&app, &CompilePkgOptions::default()).expect("compile app");
    let iface = &compiled.interfaces["mathpkg"];
    let touch = iface
        .functions
        .iter()
        .find(|f| f.name == "touch")
        .expect("touch interface");
    assert_eq!(touch.contract.version, 1);
    assert!(touch.contract.effects.iter().any(|fact| {
        fact.value == "Clock" && fact.origin == FactOrigin::Declared && !fact.span.is_synthetic()
    }));
    assert_eq!(touch.contract.target_availability.len(), 2);
    let json = iface.to_json();
    assert!(json.contains("\"semantic_contract\":{\"version\":1,"));
    let probe = std::process::Command::new("python3")
        .arg("-c")
        .arg(
            "import json,sys; d=json.loads(sys.stdin.read()); \
             fs={f['name']:f for f in d['functions']}; \
             c=fs['touch']['semantic_contract']; \
             assert c['version']==1 and c['function']=='touch'; \
             assert any(e['value']=='Clock' and e['certainty']=='proven' and e['origin']=='declared' for e in c['effects']); \
             assert c['allocation']['value']=='unknown' and c['possible_suspension']['value']=='no_suspend'",
        )
        .stdin(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write as _;
            child
                .stdin
                .as_mut()
                .expect("stdin")
                .write_all(json.as_bytes())?;
            child.wait()
        })
        .expect("python3 validates contract JSON");
    assert!(probe.success(), "invalid iface JSON: {json}");

    // Package-boundary equality: a standalone build sees the same facts.
    let standalone = compile_package(&dep, &CompilePkgOptions::default()).expect("standalone dep");
    assert_eq!(standalone.interfaces["mathpkg"], compiled.interfaces["mathpkg"]);

    // Independent MIR verification of the published contract and one-fact mutations.
    let mir_touch = compiled
        .mir
        .functions
        .iter()
        .find(|f| f.name == "touch" || f.name.ends_with("__touch"))
        .expect("touch MIR");
    let touch_mir = infer_mir_contract(&compiled.mir, mir_touch);
    verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&touch_mir))
        .expect("unmutated MIR contract verifies");

    let mut mutated = touch_mir.clone();
    mutated.allocation.value = AllocationFact::MayAlloc;
    mutated.allocation.certainty = Certainty::Proven;
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("mutated allocation must reject");
    assert!(
        errors.iter().any(|e| e.code == "E_CONTRACT_MISMATCH"),
        "{errors:?}"
    );

    let mut mutated = touch_mir.clone();
    mutated.effects.retain(|fact| fact.value != "Clock");
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("removed effect must reject");
    assert!(
        errors.iter().any(|e| e.code == "E_CONTRACT_UNDERAPPROX"),
        "{errors:?}"
    );

    let mut mutated = touch_mir.clone();
    mutated.effects.push(slime_mir::semantics::Fact::proven(
        "Ghost".to_owned(),
        touch_mir.allocation.span,
        FactOrigin::Declared,
    ));
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("invented effect must reject");
    assert!(
        errors.iter().any(|e| e.code == "E_CONTRACT_MISMATCH"),
        "{errors:?}"
    );

    let mut mutated = touch_mir.clone();
    mutated.possible_suspension.value = SuspensionFact::MaySuspend;
    mutated.possible_suspension.certainty = Certainty::Proven;
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("mutated suspension must reject");
    assert!(errors.iter().any(|e| e.code == "E_CONTRACT_MISMATCH"), "{errors:?}");

    let mut mutated = touch_mir.clone();
    mutated.trap_behavior.push(slime_mir::semantics::Fact::proven(
        "Panic".to_owned(),
        touch_mir.allocation.span,
        FactOrigin::Body,
    ));
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("invented trap must reject");
    assert!(errors.iter().any(|e| e.code == "E_CONTRACT_MISMATCH"), "{errors:?}");

    let mut mutated = touch_mir.clone();
    mutated.reads.push(slime_mir::semantics::Fact::proven(
        "param:ghost".to_owned(),
        touch_mir.allocation.span,
        FactOrigin::Body,
    ));
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("invented read must reject");
    assert!(errors.iter().any(|e| e.code == "E_CONTRACT_MISMATCH"), "{errors:?}");

    let mut mutated = touch_mir.clone();
    for fact in &mut mutated.transfer_obligations {
        if fact.value.subject == "param:x" && fact.value.requirement == TransferRequirement::Send {
            fact.value.status = TransferStatus::Violated;
        }
    }
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("mutated transfer status must reject");
    assert!(errors.iter().any(|e| e.code == "E_CONTRACT_MISMATCH"), "{errors:?}");

    // Trap fact and unknown facts on other functions.
    let assert_mir = compiled
        .mir
        .functions
        .iter()
        .find(|f| f.name == "assert_pos" || f.name.ends_with("__assert_pos"))
        .map(|f| infer_mir_contract(&compiled.mir, f))
        .expect("assert MIR");
    assert!(assert_mir.trap_behavior.iter().any(|f| f.value == "AssertFailed"));
    let wait_mir = compiled
        .mir
        .functions
        .iter()
        .find(|f| f.name == "maybe_wait" || f.name.ends_with("__maybe_wait"))
        .map(|f| infer_mir_contract(&compiled.mir, f))
        .expect("wait MIR");
    assert!(wait_mir.possible_suspension.value == SuspensionFact::MaySuspend
        || wait_mir.possible_suspension.value == SuspensionFact::Unknown);

    let _ = fs::remove_dir_all(dep.parent().expect("case dir"));
    let _ = app;
}

#[test]
fn widened_body_invalidates_consumer_and_keeps_stricter_limit() {
    let case = "widened_consumer";
    let old = package(
        case,
        "mathpkg_old",
        "1.0.0",
        "",
        "@no_alloc\npub fn value() -> i32 { 1i32 }\n",
    );
    let new = package(
        case,
        "mathpkg_new",
        "2.0.0",
        "",
        "pub fn value() -> i32 uses { Clock } { let _ = Clock.delta_secs()\nprintln(\"x\")\n1i32 }\n",
    );
    // Share package name for upgrade comparison by rewriting manifests.
    fs::write(
        old.join("slime.toml"),
        "[package]\nname = \"math\"\nversion = \"1.0.0\"\n",
    )
    .expect("old manifest");
    fs::write(
        new.join("slime.toml"),
        "[package]\nname = \"math\"\nversion = \"2.0.0\"\n",
    )
    .expect("new manifest");
    let consumer = package(
        case,
        "consumer",
        "1.0.0",
        "[dependencies]\nmath = { path = \"../mathpkg_old\", capabilities = [\"Clock\"] }",
        "use math.value\n@no_alloc\npub fn run() -> i32 { value() }\n",
    );
    let old_c = compile_package(&old, &CompilePkgOptions::default()).expect("old math");
    let new_c = compile_package(&new, &CompilePkgOptions::default()).expect("new math");
    let old_contract = &old_c.interfaces["math"].functions[0].contract;
    let new_contract = &new_c.interfaces["math"].functions[0].contract;
    let widened = contract_widens(old_contract, new_contract);
    assert!(widened.iter().any(|entry| entry == "effect `Clock`"), "{widened:?}");
    assert!(widened.iter().any(|entry| entry == "allocation"), "{widened:?}");

    let report = compare_upgrade(&old, &new, &[consumer]).expect("upgrade report");
    assert!(report.breaking(), "{report:?}");
    assert!(report.changes.iter().any(|c| c.aspect == "requires" && c.breaking));
    assert!(report.consumers.iter().any(|c| !c.errors.is_empty()));
    assert!(
        report.consumers.iter().any(|c| c
            .errors
            .iter()
            .any(|e| e.contains("E0315") || e.contains("E0310") || e.contains("E_ALLOC_IN_NO_ALLOC"))),
        "{report:?}"
    );
    let _ = fs::remove_dir_all(old.parent().expect("case dir"));
}

#[test]
fn audio_callback_contract_declares_no_allocation_or_suspension() {
    let case = "audio_callback";
    let pkg = package(
        case,
        "dsp",
        "1.0.0",
        "",
        "@no_alloc\npub fn render(x: i32) -> i32 { x + 1i32 }\n",
    );
    let compiled = compile_package(&pkg, &CompilePkgOptions::default()).expect("compile dsp");
    let render = compiled.interfaces["dsp"]
        .functions
        .iter()
        .find(|f| f.name == "render")
        .expect("render contract");
    assert_eq!(render.contract.allocation.value, AllocationFact::NoAlloc);
    assert_eq!(
        render.contract.possible_suspension.value,
        SuspensionFact::NoSuspend
    );
    assert!(render
        .contract
        .effects
        .iter()
        .any(|fact| fact.value == "@no_alloc"));
    let mir_fn = compiled
        .mir
        .functions
        .iter()
        .find(|f| f.name == "render" || f.name.ends_with("__render"))
        .expect("render MIR");
    let mir_contract = infer_mir_contract(&compiled.mir, mir_fn);
    assert_eq!(mir_contract.allocation.value, AllocationFact::NoAlloc);
    assert_eq!(
        mir_contract.possible_suspension.value,
        SuspensionFact::NoSuspend
    );
    verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mir_contract))
        .expect("render MIR contract verifies");
    let _ = fs::remove_dir_all(pkg.parent().expect("case dir"));
}

#[test]
fn package_interface_contract_exposes_version_and_available_targets() {
    let src = "pub fn ping(x: i32) -> i32 { x }\n";
    let hir = hir_of(src);
    let mut public = std::collections::BTreeSet::new();
    public.insert("ping".to_owned());
    let iface = PackageInterface::from_hir(
        "demo",
        "0.1.0",
        &[TargetKind::Native, TargetKind::Web],
        &hir,
        &public,
    );
    let ping = iface.functions.iter().find(|f| f.name == "ping").expect("ping");
    assert_eq!(ping.contract.version, 1);
    assert!(ping
        .contract
        .target_availability
        .iter()
        .any(|f| f.value.target == "native" && f.value.available));
    assert!(ping
        .contract
        .target_availability
        .iter()
        .any(|f| f.value.target == "web" && f.value.available));
}
