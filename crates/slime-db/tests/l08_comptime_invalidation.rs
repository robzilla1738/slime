//! Verifies `slime-db` selective invalidation for `comptime { ... }` blocks
//! and `HirVariant.attrs` hashing (`L08`).

use slime_db::hash::compute_def_fingerprints;
use slime_db::SlimeDb;
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::{parse_with_edition, Edition};

#[test]
fn comptime_block_and_variant_attr_invalidation_are_selective() {
    let src_v1 = r#"
enum Msg {
    Ping,
    Pong(i32),
}

fn factor() -> i32 {
    2i32
}

fn unrelated() -> i32 {
    100i32
}

pub fn computed() -> i32 {
    comptime {
        factor() * 7i32
    }
}
"#;
    let src_v2 = src_v1.replace("    Ping,\n", "    @copy\n    Ping,\n");
    let src_v3 = src_v1.replace("2i32", "3i32");

    let mut db = SlimeDb::new();
    let r1 = db.set_file_with_edition(
        "l08.slime",
        src_v1,
        slime_pkg::TargetKind::Native,
        Edition::V05,
    );
    assert!(db.diagnostics(r1.file).is_empty(), "{:?}", db.diagnostics(r1.file));
    let mut vm1 = slime_vm::Vm::new(db.verified_mir(r1.file).expect("mir1"));
    assert_eq!(
        vm1.call_by_name("computed", vec![]).expect("vm1"),
        slime_vm::Value::I32(14)
    );

    // Adding `@copy` on an enum variant must change only `variant:Msg.Ping`.
    let p1 = parse_with_edition(FileId(0), src_v1, Edition::V05);
    let p2 = parse_with_edition(FileId(0), &src_v2, Edition::V05);
    let h1 = lower_module(ModuleId(0), &p1.module);
    let h2 = lower_module(ModuleId(0), &p2.module);
    let fp1 = compute_def_fingerprints(&h1);
    let fp2 = compute_def_fingerprints(&h2);
    let changed_proj = fp1.diff_projections(&fp2);
    assert!(
        changed_proj.contains("variant:Msg.Ping"),
        "expected variant:Msg.Ping in {changed_proj:?}"
    );
    assert!(
        !changed_proj.contains("variant:Msg.Pong"),
        "unrelated variant must not invalidate: {changed_proj:?}"
    );

    // Changing `factor()` must invalidate `fn:computed` (comptime block caller)
    // while keeping `fn:unrelated` cached and producing the fresh value 21 (never stale 14).
    let r3 = db.set_file_with_edition(
        "l08.slime",
        &src_v3,
        slime_pkg::TargetKind::Native,
        Edition::V05,
    );
    assert!(db.diagnostics(r3.file).is_empty(), "{:?}", db.diagnostics(r3.file));
    assert!(r3.changed_bodies.iter().any(|n| n == "fn:factor"), "{r3:?}");
    assert!(r3.rechecked_defs.iter().any(|n| n == "fn:computed"), "{r3:?}");
    assert!(!r3.changed_bodies.iter().any(|n| n == "fn:unrelated"), "{r3:?}");
    assert!(!r3.changed_sigs.iter().any(|n| n == "fn:unrelated"), "{r3:?}");
    assert!(r3.reused_defs.iter().any(|n| n == "fn:unrelated"), "{r3:?}");
    let mut vm3 = slime_vm::Vm::new(db.verified_mir(r3.file).expect("mir3"));
    assert_eq!(
        vm3.call_by_name("computed", vec![]).expect("vm3"),
        slime_vm::Value::I32(21)
    );
}

#[test]
fn round2_comptime_method_edit_invalidates_caller() {
    let src_v1 = r#"
@copy
struct Calc {}
impl Calc {
    fn factor(self) -> i32 { 7i32 }
}
pub fn computed() -> i32 {
    comptime {
        let c = Calc {}
        c.factor() * 3i32
    }
}
"#;
    let src_v2 = src_v1.replace("7i32", "11i32");
    let mut db = SlimeDb::new();
    let r1 = db.set_file_with_edition(
        "m.slime",
        src_v1,
        slime_pkg::TargetKind::Native,
        Edition::V05,
    );
    assert!(db.diagnostics(r1.file).is_empty(), "{:?}", db.diagnostics(r1.file));
    let mut vm1 = slime_vm::Vm::new(db.verified_mir(r1.file).expect("mir1"));
    assert_eq!(vm1.call_by_name("computed", vec![]).expect("vm1"), slime_vm::Value::I32(21));

    let r2 = db.set_file_with_edition(
        "m.slime",
        &src_v2,
        slime_pkg::TargetKind::Native,
        Edition::V05,
    );
    assert!(db.diagnostics(r2.file).is_empty(), "{:?}", db.diagnostics(r2.file));
    assert!(r2.rechecked_defs.iter().any(|n| n == "fn:computed"), "{r2:?}");
    let mut vm2 = slime_vm::Vm::new(db.verified_mir(r2.file).expect("mir2"));
    assert_eq!(vm2.call_by_name("computed", vec![]).expect("vm2"), slime_vm::Value::I32(33));
}
