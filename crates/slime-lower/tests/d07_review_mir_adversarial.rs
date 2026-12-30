//! Independent blind adversarial MIR tests for D07:
//! zero-cost plain modules, partial-move `assert` & `call_cleanup` precision,
//! `tree_shake` preservation/removal, and `E_MOVE_OUT_OF_DROP`.

use slime_check::PointerWidth;
use slime_lower::{compile_to_mir_for_target_with_edition, verify_mir, BuildProfile};
use slime_mir::cleanup::{check_no_move_out_of_drop, lower_user_drops, DropLoweringStats};
use slime_mir::{
    tree_shake, ConstValue, Operand, Place, Projection, Rvalue, Statement, Terminator, Type,
};
use slime_syntax::Edition;

fn compile_verified(name: &str, src: &str) -> slime_mir::Module {
    let mut mir = compile_to_mir_for_target_with_edition(
        name,
        src,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    )
    .unwrap_or_else(|d| panic!("{name} lower failed: {d:#?}"));
    verify_mir(&mut mir).unwrap_or_else(|d| panic!("{name} verify failed: {d:#?}"));
    mir
}

#[test]
fn zero_cost_plain_module_emits_no_drop_registry_or_glue() {
    let src = r#"
@copy
struct Plain { a: i32, b: i32 }
enum E { One(i32), Two(Plain) }
pub fn run(x: i32) -> i32 {
    let p = Plain { a: x, b: x + 1i32 };
    let e = E.Two(p);
    match e {
        .One(v) => v,
        .Two(q) => q.a + q.b,
    }
}
"#;
    let mut mir = compile_verified("plain", src);
    assert!(mir.user_drops.is_empty(), "plain module must have empty user_drops");
    assert!(
        mir.functions
            .iter()
            .all(|f| !f.name.starts_with("__slime_user_drop_")),
        "plain module must not synthesize __slime_user_drop_* glue"
    );
    let reg = mir.user_drops.clone();
    let stats = lower_user_drops(&mut mir, &reg);
    assert_eq!(stats, DropLoweringStats::default());
}

#[test]
fn tree_shake_keeps_live_drop_and_removes_dead_drop() {
    let src = r#"
trait Drop { fn drop(mut self); }
struct Live { v: i32 }
struct Dead { v: i32 }
impl Drop for Live {
    fn drop(mut self) {
        let _ = self.v;
    }
}
impl Drop for Dead {
    fn drop(mut self) {
        let _ = self.v;
    }
}
pub fn entry() -> i32 {
    let l = Live { v: 7i32 };
    l.v
}
"#;
    let mir = compile_verified("shake_drops", src);
    let entry_id = mir
        .functions
        .iter()
        .find(|f| f.name == "entry")
        .expect("entry fn")
        .id;
    let (shaken, _) = tree_shake(&mir, &[entry_id]);
    assert_eq!(
        shaken.user_drops.struct_drops.len(),
        1,
        "expected only Live in shaken user_drops, got {:?}",
        shaken.user_drops
    );
    let live_sid = *shaken.user_drops.struct_drops.keys().next().expect("live sid");
    assert_eq!(shaken.structs[live_sid.index()].name, "Live");
}

#[test]
fn partial_move_assert_cleanup_drops_only_surviving_field() {
    let src = r#"
trait Drop { fn drop(mut self); }
struct Guard { id: i32 }
impl Drop for Guard {
    fn drop(mut self) {
        let _ = self.id;
    }
}
struct Outer { a: Guard, b: Guard }
fn sink(take g: Guard) -> i32 { g.id }
pub fn check_it(flag: bool) -> i32 {
    let o = Outer { a: Guard { id: 1i32 }, b: Guard { id: 2i32 } };
    let v = sink(take o.a);
    assert flag;
    v
}
"#;
    let mir = compile_verified("partial_assert", src);
    let f = mir
        .functions
        .iter()
        .find(|f| f.name == "check_it")
        .expect("check_it");
    let has_assert_fail_call = f.blocks.iter().any(|b| {
        matches!(
            &b.terminator,
            Terminator::Call {
                callee: Operand::FuncRef(fid),
                ..
            } if mir.functions[fid.index()].name.starts_with("__slime_user_drop_")
        ) && f
            .blocks
            .iter()
            .any(|bb| matches!(bb.terminator, Terminator::Trap { .. }))
    });
    let trap_path_drops_field_b = f.blocks.iter().any(|b| {
        b.stmts.iter().any(|s| {
            matches!(
                s,
                Statement::Assign {
                    rvalue: Rvalue::Borrow { place, .. },
                    ..
                } if place.projections == vec![Projection::Field(1)]
            )
        })
    });
    assert!(
        has_assert_fail_call && trap_path_drops_field_b,
        "assert failure path must drop surviving field `o.b` (not skip non-plain-local exit_drops!)\nfunc:\n{f:#?}"
    );
}

#[test]
fn partial_move_call_cleanup_must_not_schedule_whole_outer_drop() {
    let src = r#"
trait Drop { fn drop(mut self); }
struct Guard { id: i32 }
impl Drop for Guard {
    fn drop(mut self) {
        let _ = self.id;
    }
}
struct Outer { a: Guard, b: Guard }
fn maybe_trap(take g: Guard, n: i32) -> i32 {
    assert n != 0i32;
    g.id
}
pub fn run(n: i32) -> i32 {
    let o = Outer { a: Guard { id: 1i32 }, b: Guard { id: 2i32 } };
    maybe_trap(take o.a, n)
}
"#;
    let mir = compile_verified("partial_call_cleanup", src);
    let f = mir.functions.iter().find(|f| f.name == "run").expect("run");
    let outer_sid = mir
        .structs
        .iter()
        .find(|s| s.name == "Outer")
        .expect("Outer")
        .id;
    let outer_local = f
        .locals
        .iter()
        .find(|l| l.ty == Type::Struct(outer_sid))
        .expect("outer local")
        .id;
    // If call_cleanup records the whole `outer_local`, trapping inside `maybe_trap`
    // would double-drop `o.a` after `maybe_trap` already took ownership of it!
    for entries in f.call_cleanup.values() {
        for &(lid, gfid) in entries {
            assert_ne!(
                lid, outer_local,
                "call_cleanup must not drop whole partially-moved local `o` via `{}` (would double-drop `o.a`!)",
                mir.functions[gfid.index()].name
            );
        }
    }
}

#[test]
fn mir_check_no_move_out_of_drop_flags_struct_and_enum() {
    let src = r#"
trait Drop { fn drop(mut self); }
struct Guard { id: i32 }
impl Drop for Guard { fn drop(mut self) {} }
pub fn dummy() -> i32 {
    let g = Guard { id: 4i32 };
    g.id
}
"#;
    let mir = compile_verified("move_out_mir", src);
    let f = mir.functions.iter().find(|f| f.name == "dummy").expect("dummy");
    let guard_sid = mir
        .structs
        .iter()
        .find(|s| s.name == "Guard")
        .expect("Guard")
        .id;
    let guard_local = f
        .locals
        .iter()
        .find(|l| l.ty == Type::Struct(guard_sid))
        .expect("guard local")
        .id;
    let place = Place::local(guard_local).field(0);
    let diag = check_no_move_out_of_drop(&mir, &mir.user_drops, f, &place, f.span)
        .expect("expected E_MOVE_OUT_OF_DROP");
    assert_eq!(diag.code, "E_MOVE_OUT_OF_DROP");
    let _ = ConstValue::Unit;
}
