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
p.b += 2i32
eat(take q)
0i32 }
fn keep(u: User) -> view User { u }
"#;
    let contracts = infer_hir_contracts(&hir_of(src));
    let edit = contract(&contracts, "edit");
    // Plain assignment writes `param:p.a` without reading it; compound `+=` reads and writes `param:p.b`.
    assert!(!edit.reads.iter().any(|fact| fact.value == "param:p.a"));
    assert!(edit.reads.iter().any(|fact| fact.value == "param:p.b"));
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

    // Independent MIR verification of the UNMUTATED PUBLISHED HIR contracts
    // for every public function in `mathpkg`, plus one-fact mutations on them.
    for fn_name in ["pure_add", "touch", "assert_pos", "maybe_wait"] {
        let published = iface
            .functions
            .iter()
            .find(|f| f.name == fn_name)
            .unwrap_or_else(|| panic!("missing published contract for {fn_name}"))
            .contract
            .clone();
        verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&published))
            .unwrap_or_else(|errs| panic!("published HIR contract for `{fn_name}` failed MIR verify: {errs:?}"));
    }

    let touch_published = touch.contract.clone();
    let assert_published = iface
        .functions
        .iter()
        .find(|f| f.name == "assert_pos")
        .expect("assert_pos published")
        .contract
        .clone();
    let pure_published = iface
        .functions
        .iter()
        .find(|f| f.name == "pure_add")
        .expect("pure_add published")
        .contract
        .clone();

    let mut mutated = touch_published.clone();
    mutated.allocation.value = AllocationFact::MayAlloc;
    mutated.allocation.certainty = Certainty::Proven;
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("mutated allocation must reject");
    assert!(
        errors.iter().any(|e| e.code == "E_CONTRACT_MISMATCH"),
        "{errors:?}"
    );

    let mut mutated = touch_published.clone();
    mutated.effects.retain(|fact| fact.value != "Clock");
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("removed effect must reject");
    assert!(
        errors.iter().any(|e| e.code == "E_CONTRACT_UNDERAPPROX"),
        "{errors:?}"
    );

    let mut mutated = touch_published.clone();
    mutated.effects.push(slime_mir::semantics::Fact::proven(
        "Ghost".to_owned(),
        touch_published.allocation.span,
        FactOrigin::Declared,
    ));
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("invented effect must reject");
    assert!(
        errors.iter().any(|e| e.code == "E_CONTRACT_MISMATCH"),
        "{errors:?}"
    );

    let mut mutated = touch_published.clone();
    mutated.possible_suspension.value = SuspensionFact::MaySuspend;
    mutated.possible_suspension.certainty = Certainty::Proven;
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("mutated suspension must reject");
    assert!(errors.iter().any(|e| e.code == "E_CONTRACT_MISMATCH"), "{errors:?}");

    let mut mutated = touch_published.clone();
    mutated.trap_behavior.push(slime_mir::semantics::Fact::proven(
        "Panic".to_owned(),
        touch_published.allocation.span,
        FactOrigin::Body,
    ));
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("invented trap must reject");
    assert!(errors.iter().any(|e| e.code == "E_CONTRACT_MISMATCH"), "{errors:?}");

    let mut mutated = assert_published.clone();
    mutated.trap_behavior.retain(|fact| fact.value != "AssertFailed");
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("removed AssertFailed trap must reject");
    assert!(errors.iter().any(|e| e.code == "E_CONTRACT_UNDERAPPROX"), "{errors:?}");

    let mut mutated = pure_published.clone();
    mutated.trap_behavior.retain(|fact| fact.value != "IntegerOverflow");
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("removed IntegerOverflow trap must reject");
    assert!(errors.iter().any(|e| e.code == "E_CONTRACT_UNDERAPPROX"), "{errors:?}");

    let mut mutated = touch_published.clone();
    mutated.reads.push(slime_mir::semantics::Fact::proven(
        "param:ghost".to_owned(),
        touch_published.allocation.span,
        FactOrigin::Body,
    ));
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("invented read must reject");
    assert!(errors.iter().any(|e| e.code == "E_CONTRACT_MISMATCH"), "{errors:?}");

    let mut mutated = touch_published.clone();
    for fact in &mut mutated.transfer_obligations {
        if fact.value.subject == "param:x" && fact.value.requirement == TransferRequirement::Send {
            fact.value.status = TransferStatus::Violated;
        }
    }
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("mutated transfer status must reject");
    assert!(errors.iter().any(|e| e.code == "E_CONTRACT_MISMATCH"), "{errors:?}");

    let mut mutated = touch_published.clone();
    for fact in &mut mutated.target_availability {
        if fact.value.target == "native" {
            fact.value.available = false;
        }
    }
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("mutated target availability must reject");
    assert!(errors.iter().any(|e| e.code == "E_CONTRACT_MISMATCH"), "{errors:?}");

    let mut mutated = touch_published.clone();
    for fact in &mut mutated.target_availability {
        if fact.value.target == "web" {
            fact.value.available = false;
        }
    }
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("disabling available web target must reject");
    assert!(errors.iter().any(|e| e.code == "E_CONTRACT_MISMATCH"), "{errors:?}");

    let mut mutated = touch_published.clone();
    mutated.version = 999;
    let errors = verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&mutated))
        .expect_err("mutated contract version must reject");
    assert!(errors.iter().any(|e| e.code == "E_CONTRACT_VERSION"), "{errors:?}");

    // Trap fact and unknown facts on other functions.
    assert!(assert_published.trap_behavior.iter().any(|f| f.value == "AssertFailed"));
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
    verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&render.contract))
        .expect("published render HIR contract verifies against MIR");
    let _ = fs::remove_dir_all(pkg.parent().expect("case dir"));
}

#[test]
fn non_send_holder_survives_erasure_and_specialization_and_package_type_isolation() {
    let case = "holder_erasure";
    let dep = package(
        case,
        "dep",
        "1.0.0",
        "trusted = true",
        r#"
pub struct Holder { p: Ptr<i32> }
pub struct Pair { a: i32, b: i32 }
pub fn publish<T>(ch: Chan<T>, item: T) { let _ = ch.send(item) }
pub fn take_holder(h: Holder) -> i32 { 0i32 }
pub fn edit_pair(mut p: Pair, take q: Pair) -> i32 {
p.a = 1i32
p.b += 2i32
0i32
}
pub fn call_via_fn(f: fn(i32) -> i32, x: i32) -> i32 { f(x) }
pub fn wrap_indirect(f: fn(i32) -> i32, x: i32) -> i32 { call_via_fn(f, x) }
pub fn take_gen<T>(take x: T) -> i32 { 0i32 }
pub fn call_take_gen(take h: Holder) -> i32 { take_gen(take h) }
"#,
    );
    let app = package(
        case,
        "app",
        "1.0.0",
        "trusted = true\n[dependencies]\ndep = { path = \"../dep\", allow_trusted = true }",
        r#"
use dep.{take_holder, edit_pair, wrap_indirect}
pub struct AppOnly { p: Ptr<i32> }
pub fn run(h: dep.Holder, mut p: dep.Pair, take p2: dep.Pair, f: fn(i32) -> i32) -> i32 {
wrap_indirect(f, edit_pair(mut p, take p2) + take_holder(h))
}
"#,
    );
    let compiled_dep = compile_package(&dep, &CompilePkgOptions::default()).expect("compile dep");
    let dep_iface = &compiled_dep.interfaces["dep"];

    // Specialization with concrete non-Send struct `Holder { p: Ptr<i32> }` must be Violated (never Satisfied).
    let publish = dep_iface
        .functions
        .iter()
        .find(|f| f.name == "publish")
        .expect("publish contract")
        .contract
        .clone();
    let mut sub = BTreeMap::new();
    sub.insert("T".to_owned(), "Holder".to_owned());
    let spec_holder = publish.specialize("publish_holder", &sub);
    assert!(spec_holder.transfer_obligations.iter().any(|fact| {
        fact.value.requirement == TransferRequirement::Send
            && fact.value.status == TransferStatus::Violated
    }), "{:?}", spec_holder.transfer_obligations);
    assert!(spec_holder.transfer_obligations.iter().all(|fact| {
        !(fact.value.detail.contains("Holder")
            && fact.value.status == TransferStatus::Satisfied)
    }), "{:?}", spec_holder.transfer_obligations);

    // Wrapped non-Send Holder and Sync vs Send distinction for `str` / `view i32`.
    let mut opt_holder = BTreeMap::new();
    opt_holder.insert("T".to_owned(), "Option<Holder>".to_owned());
    let spec_opt_holder = publish.specialize("publish_opt_holder", &opt_holder);
    assert!(spec_opt_holder.transfer_obligations.iter().any(|fact| {
        fact.value.requirement == TransferRequirement::Send
            && fact.value.status == TransferStatus::Violated
    }));
    let mut str_sub = BTreeMap::new();
    str_sub.insert("T".to_owned(), "str".to_owned());
    let spec_str = publish.specialize("publish_str", &str_sub);
    assert!(spec_str.transfer_obligations.iter().any(|fact| {
        fact.value.requirement == TransferRequirement::Send
            && fact.value.status == TransferStatus::Violated
    }));
    assert!(spec_str.transfer_obligations.iter().any(|fact| {
        fact.value.requirement == TransferRequirement::Sync
            && fact.value.status == TransferStatus::Violated
    }), "Chan<str> requires Send even for Sync");

    // Unknown concrete type remains Unknown (never Satisfied).
    let mut unknown_sub = BTreeMap::new();
    unknown_sub.insert("T".to_owned(), "UnknownExternal".to_owned());
    let spec_unknown = publish.specialize("publish_unknown", &unknown_sub);
    assert!(spec_unknown.transfer_obligations.iter().any(|fact| {
        fact.value.detail == "UnknownExternal"
            && fact.value.status == TransferStatus::Unknown
    }), "{:?}", spec_unknown.transfer_obligations);

    // Non-Send Holder carried across MIR type erasure (`Ptr<i32>` -> `Type::U64`).
    let take_holder = dep_iface
        .functions
        .iter()
        .find(|f| f.name == "take_holder")
        .expect("take_holder contract")
        .contract
        .clone();
    assert!(take_holder.transfer_obligations.iter().any(|fact| {
        fact.value.subject == "param:h"
            && fact.value.requirement == TransferRequirement::Send
            && fact.value.status == TransferStatus::Violated
    }));
    verify_semantic_contracts(&compiled_dep.mir, std::slice::from_ref(&take_holder))
        .expect("published take_holder contract verifies against erased MIR");
    let mut forged = take_holder.clone();
    for fact in &mut forged.transfer_obligations {
        if fact.value.subject == "param:h" && fact.value.requirement == TransferRequirement::Send {
            fact.value.status = TransferStatus::Satisfied;
        }
    }
    assert!(
        verify_semantic_contracts(&compiled_dep.mir, std::slice::from_ref(&forged)).is_err(),
        "forging Satisfied for erased non-Send Holder must fail MIR verification"
    );

    // Disjointness, field reads/writes, `take` consumption, and indirect call unknowns.
    let edit_pair = dep_iface
        .functions
        .iter()
        .find(|f| f.name == "edit_pair")
        .expect("edit_pair published")
        .contract
        .clone();
    verify_semantic_contracts(&compiled_dep.mir, std::slice::from_ref(&edit_pair))
        .unwrap_or_else(|errs| panic!("published `edit_pair` failed MIR verify: {errs:?}"));
    let mut drop_disjoint = edit_pair.clone();
    drop_disjoint.disjointness.clear();
    assert!(
        verify_semantic_contracts(&compiled_dep.mir, std::slice::from_ref(&drop_disjoint))
            .is_err(),
        "dropping disjointness fact must fail MIR verification"
    );
    let mut drop_consumed = edit_pair.clone();
    drop_consumed.consumed.clear();
    assert!(
        verify_semantic_contracts(&compiled_dep.mir, std::slice::from_ref(&drop_consumed))
            .is_err(),
        "dropping `take` consumed fact must fail MIR verification"
    );
    for fn_name in ["call_via_fn", "wrap_indirect"] {
        let published = dep_iface
            .functions
            .iter()
            .find(|f| f.name == fn_name)
            .unwrap_or_else(|| panic!("missing {fn_name}"))
            .contract
            .clone();
        assert_eq!(published.allocation.value, AllocationFact::Unknown, "{fn_name}");
        assert_eq!(published.possible_suspension.value, SuspensionFact::Unknown, "{fn_name}");
        assert!(
            published
                .trap_behavior
                .iter()
                .any(|f| f.value == "unknown" && f.certainty == Certainty::Unknown),
            "{fn_name}: {:?}",
            published.trap_behavior
        );
    }

    // `app` defining `AppOnly` must not pollute `dep`'s published interface across the package boundary.
    let compiled_app = compile_package(&app, &CompilePkgOptions::default()).expect("compile app");
    assert_eq!(compiled_dep.interfaces["dep"], compiled_app.interfaces["dep"]);
    let app_dep_holder = compiled_app.interfaces["dep"]
        .functions
        .iter()
        .find(|f| f.name == "take_holder")
        .expect("app dep take_holder")
        .contract
        .clone();
    verify_semantic_contracts(&compiled_app.mir, std::slice::from_ref(&app_dep_holder))
        .expect("demangled dep contract still verifies against compiled app MIR");

    // `erase_wrapper("Secret")` must not touch `MySecret<i32>` and must keep `Violated` on `Secret<Ptr<i32>>`.
    let mut my_secret = take_holder.clone();
    my_secret.transfer_obligations.push(slime_mir::semantics::Fact::proven(
        slime_mir::semantics::TransferObligation {
            subject: "param:s".to_owned(),
            requirement: TransferRequirement::Send,
            status: TransferStatus::Satisfied,
            detail: "MySecret<i32>".to_owned(),
        },
        take_holder.allocation.span,
        FactOrigin::Body,
    ));
    my_secret.transfer_obligations.push(slime_mir::semantics::Fact::proven(
        slime_mir::semantics::TransferObligation {
            subject: "param:bad".to_owned(),
            requirement: TransferRequirement::Send,
            status: TransferStatus::Violated,
            detail: "Secret<Ptr<i32>>".to_owned(),
        },
        take_holder.allocation.span,
        FactOrigin::Body,
    ));
    let erased = my_secret.erase_wrapper("Secret");
    assert!(erased
        .transfer_obligations
        .iter()
        .any(|fact| fact.value.detail == "MySecret<i32>"));
    assert!(erased.transfer_obligations.iter().any(|fact| {
        fact.value.subject == "param:bad"
            && fact.value.status == TransferStatus::Violated
            && fact.value.detail == "Ptr<i32>"
    }));

    // Specialized generic function preserves `param_takes` and `carried_transfer` (populated in `mir_lower.rs`).
    let take_gen_mono = compiled_dep
        .mir
        .functions
        .iter()
        .find(|f| f.name.starts_with("__take_gen_mono_"))
        .expect("take_gen monomorphized MIR");
    assert_eq!(take_gen_mono.param_takes, vec![true]);
    assert!(take_gen_mono.carried_transfer.iter().any(|fact| {
        fact.value.subject == "param:x"
            && fact.value.requirement == TransferRequirement::Send
            && fact.value.status == TransferStatus::Violated
    }), "{:?}", take_gen_mono.carried_transfer);

    let _ = fs::remove_dir_all(dep.parent().expect("case dir"));
    let _ = app;
}

#[test]
fn review_regressions_transitive_effects_mut_borrow_cycles_nested_unknown_and_targets() {
    let case = "review_regs";
    let pkg = package(
        case,
        "regpkg",
        "1.0.0",
        "",
        r#"
pub struct Counter { n: i32 }
fn log_msg() { println("hi") }
pub fn io_caller() { log_msg() }
@no_alloc
fn pure_helper(x: i32) -> i32 { x }
pub fn alloc_caller(x: i32) -> i32 {
    println("alloc")
    pure_helper(x)
}
pub fn bump(mut c: Counter) { c.n += 1i32 }
pub fn bump_twice(mut c: Counter) {
    bump(mut c)
    bump(mut c)
}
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
pub fn fmt_msg(x: i32) -> String { "val={x}" }
pub fn pure_add(a: i32, b: i32) -> i32 { a + b }
"#,
    );
    let compiled = compile_package(&pkg, &CompilePkgOptions::default()).expect("compile regpkg");
    let iface = &compiled.interfaces["regpkg"];
    for name in [
        "io_caller",
        "alloc_caller",
        "bump",
        "bump_twice",
        "even_step",
        "odd_step",
        "fmt_msg",
        "pure_add",
    ] {
        let published = iface
            .functions
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("missing {name}"))
            .contract
            .clone();
        verify_semantic_contracts(&compiled.mir, std::slice::from_ref(&published))
            .unwrap_or_else(|errs| panic!("published `{name}` failed MIR verify: {errs:?}"));
    }
    let alloc_caller = iface
        .functions
        .iter()
        .find(|f| f.name == "alloc_caller")
        .expect("alloc_caller");
    assert!(!alloc_caller.contract.effects.iter().any(|f| f.value == "@no_alloc"));
    let even_step = iface
        .functions
        .iter()
        .find(|f| f.name == "even_step")
        .expect("even_step");
    assert!(even_step.contract.effects.iter().any(|f| f.value == "io"));
    assert!(even_step.contract.trap_behavior.iter().any(|f| f.value == "AssertFailed"));
    let fmt_msg = iface
        .functions
        .iter()
        .find(|f| f.name == "fmt_msg")
        .expect("fmt_msg");
    assert_eq!(fmt_msg.contract.allocation.value, AllocationFact::MayAlloc);

    // Target invariance for portable `pure_add`, and rejection on `targets = ["native"]`.
    let web = compile_package(
        &pkg,
        &CompilePkgOptions {
            target: TargetKind::Web,
            ..CompilePkgOptions::default()
        },
    )
    .expect("compile regpkg web");
    let n_pure = &compiled.interfaces["regpkg"]
        .functions
        .iter()
        .find(|f| f.name == "pure_add")
        .expect("native pure_add")
        .contract;
    let w_pure = &web.interfaces["regpkg"]
        .functions
        .iter()
        .find(|f| f.name == "pure_add")
        .expect("web pure_add")
        .contract;
    assert_eq!(n_pure.target_availability, w_pure.target_availability);

    let native_only = package(
        "native_only_reg",
        "natpkg",
        "1.0.0",
        "targets = [\"native\"]",
        "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
    );
    let nat = compile_package(&native_only, &CompilePkgOptions::default()).expect("compile natpkg");
    let mut enable_web = nat.interfaces["natpkg"].functions[0].contract.clone();
    for fact in &mut enable_web.target_availability {
        if fact.value.target == "web" {
            fact.value.available = true;
        }
    }
    assert!(verify_semantic_contracts(&nat.mir, std::slice::from_ref(&enable_web)).is_err());

    // Nested Error / Infer type args must never be marked Satisfied.
    let gen_hir = hir_of("pub fn send_box<T>(x: Option<T>) -> i32 { 0i32 }\n");
    let gen_fn = gen_hir.fns.values().find(|f| f.name == "send_box").expect("send_box");
    for arg in [
        slime_check::Ty::Error,
        slime_check::Ty::Infer(slime_check::InferVar {
            id: 0,
            kind: slime_check::InferKind::General,
        }),
    ] {
        let facts = slime_check::transfer_obligations_for_hir_fn(&gen_hir, gen_fn, &[arg]);
        assert!(
            facts
                .iter()
                .filter(|f| f.value.subject == "param:x")
                .all(|f| f.value.status == TransferStatus::Unknown),
            "{facts:?}"
        );
    }

    // Cross-package `use dep.Holder` and qualified `dep.Holder` forgery rejection.
    let dep = package(
        "cross_holder_reg",
        "dep",
        "1.0.0",
        "trusted = true",
        "pub struct Holder { p: Ptr<i32> }\n",
    );
    let app = package(
        "cross_holder_reg",
        "app",
        "1.0.0",
        "trusted = true\n[dependencies]\ndep = { path = \"../dep\", allow_trusted = true }",
        "use dep.Holder\npub fn take_dep(h: Holder) -> i32 { 0i32 }\npub fn take_dep_qual(h: dep.Holder) -> i32 { 0i32 }\n",
    );
    let cross = compile_package(&app, &CompilePkgOptions::default()).expect("compile cross app");
    for fn_name in ["take_dep", "take_dep_qual"] {
        let published = cross.interfaces["app"]
            .functions
            .iter()
            .find(|f| f.name == fn_name)
            .unwrap_or_else(|| panic!("missing {fn_name}"))
            .contract
            .clone();
        verify_semantic_contracts(&cross.mir, std::slice::from_ref(&published))
            .unwrap_or_else(|errs| panic!("cross-pkg `{fn_name}` failed MIR verify: {errs:?}"));
    }
    let mut forged_tt = cross.interfaces["app"]
        .functions
        .iter()
        .find(|f| f.name == "take_dep")
        .expect("take_dep")
        .contract
        .clone();
    let mut touched = false;
    for fact in &mut forged_tt.type_transfer {
        if fact.value.name.contains("Holder") && fact.value.requirement == TransferRequirement::Send {
            fact.value.status = TransferStatus::Satisfied;
            touched = true;
        }
    }
    assert!(touched);
    assert!(verify_semantic_contracts(&cross.mir, std::slice::from_ref(&forged_tt)).is_err());

    let _ = fs::remove_dir_all(pkg.parent().expect("case dir"));
    let _ = fs::remove_dir_all(native_only.parent().expect("case dir"));
    let _ = fs::remove_dir_all(dep.parent().expect("case dir"));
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
