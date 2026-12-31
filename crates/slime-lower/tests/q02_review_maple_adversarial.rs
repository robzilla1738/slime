//! Blind adversarial review tests for Q02's MIR Drop liveness reverification fix.

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_lower::{compile_to_mir_for_target, verify_mir, BuildProfile};
use slime_mir::cleanup::type_has_user_drop;
use slime_mir::{
    check_and_insert_drops, verify_all, ConstValue, EnumDef, FieldDef, Function, Module, Operand,
    Place, Projection, Statement, StructDef, StructId, Terminator, Type, VariantDef,
};
use slime_vm::Vm;

const LOOP_SRC: &str = r#"pub fn main() {
    let mut o: String = "alpha alpha alpha alpha alpha"
    let parts = o.split("zz")
    println(parts[0])
    let mut w = loop { break o }
    w.clear()
    w.push_str("omega omega omega omega omega")
    println(w)
}"#;

fn add_dummy_drop_fn(module: &mut Module, name: &str, self_ty: Type) -> slime_mir::FuncId {
    let sp = slime_mir::Span::synthetic();
    let mut f = Function::new(name, Type::Unit, sp);
    f.add_param(
        "self",
        Type::Ref {
            mutable: true,
            inner: Box::new(self_ty),
        },
        true,
        sp,
    );
    let bb = f.add_block();
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp,
    });
    module.add_function(f)
}

fn find_return_table_drop_info(module: &Module) -> (usize, usize, slime_mir::LocalId, slime_mir::ElemTypeId) {
    let main_fn = module.functions.iter().find(|f| f.name == "main").expect("main fn");
    for (bi, blk) in main_fn.blocks.iter().enumerate() {
        if !matches!(blk.terminator, Terminator::Return { .. }) {
            continue;
        }
        for (si, stmt) in blk.stmts.iter().enumerate() {
            if let Statement::Drop { place, .. } = stmt {
                if place.is_plain_local() {
                    if let Type::Table(eid) = main_fn.locals[place.local.index()].ty {
                        // Prefer the split-view table (`parts`, TableId(1)) whose element is a Slice borrowing `o`.
                        if matches!(module.table_types[eid.index()].elem_ty, Type::Slice { .. }) {
                            return (bi, si, place.local, eid);
                        }
                    }
                }
            }
        }
    }
    panic!("expected Return-block Statement::Drop on the split-view Table local in main");
}

#[test]
fn non_drop_table_drop_passes_reverification_but_user_drop_element_rejects() {
    let mut m = compile_to_mir_for_target("q02_adv_tbl", LOOP_SRC, BuildProfile::Dev, PointerWidth::W64)
        .expect("compile");
    verify_mir(&mut m).expect("first verify_mir");

    // Control: plain non-Drop Table passes second check_and_insert_drops.
    let mut m_plain = m.clone();
    check_and_insert_drops(&mut m_plain).expect("plain non-Drop Table should reverify cleanly");

    // Adversarial: give the split-view Table's element type a user-written Drop struct.
    // `compute_liveness_for_module` must treat Statement::Drop { place: parts } as a live read
    // and reject moving `o` across that Drop.
    let (_bi, _si, parts_local, eid) = find_return_table_drop_info(&m);
    let orig_elem_ty = m.table_types[eid.index()].elem_ty.clone();
    let sp = slime_mir::Span::synthetic();
    let guard = m.add_struct(StructDef {
        id: StructId(m.structs.len() as u32),
        name: "ElemGuard".into(),
        fields: vec![FieldDef {
            name: "s".into(),
            ty: orig_elem_ty,
            span: sp,
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span: sp,
    });
    let df = add_dummy_drop_fn(&mut m, "ElemGuard::drop", Type::Struct(guard));
    m.user_drops.struct_drops.insert(guard, df);
    m.table_types[eid.index()].elem_ty = Type::Struct(guard);

    let main_ty = m
        .functions
        .iter()
        .find(|f| f.name == "main")
        .expect("main")
        .locals[parts_local.index()]
        .ty
        .clone();
    assert!(
        type_has_user_drop(&m, &m.user_drops, &main_ty),
        "Table whose element owns user Drop must report type_has_user_drop == true"
    );
    let errs = check_and_insert_drops(&mut m)
        .expect_err("user Drop on Table element must keep borrowed loan live across Drop");
    assert!(
        errs.iter().any(|d| d.code == "E_ALIAS_CONFLICT"),
        "expected E_ALIAS_CONFLICT, got: {errs:?}"
    );
}

#[test]
fn non_drop_projected_drop_still_keeps_loan_live() {
    let mut m = compile_to_mir_for_target("q02_adv_proj", LOOP_SRC, BuildProfile::Dev, PointerWidth::W64)
        .expect("compile");
    verify_mir(&mut m).expect("first verify_mir");

    let (bi, si, parts_local, _eid) = find_return_table_drop_info(&m);
    let main_fn = m.functions.iter_mut().find(|f| f.name == "main").expect("main");
    let sp = slime_mir::Span::synthetic();
    let idx = main_fn.add_local("idx", Type::I32, false, sp);
    main_fn.blocks[bi].stmts[si] = Statement::Drop {
        place: Place {
            local: parts_local,
            projections: vec![Projection::Index(idx)],
        },
        span: sp,
    };
    let errs = check_and_insert_drops(&mut m)
        .expect_err("projected Drop must NOT skip on_read even without user Drop");
    assert!(
        errs.iter().any(|d| d.code == "E_ALIAS_CONFLICT"),
        "expected E_ALIAS_CONFLICT, got: {errs:?}"
    );
}

#[test]
fn type_has_user_drop_covers_all_containers_and_terminates_on_cycles() {
    let sp = slime_mir::Span::synthetic();
    let mut m = Module::new("transitive_drop_shapes");
    let guard = m.add_struct(StructDef {
        id: StructId(0),
        name: "Guard".into(),
        fields: vec![FieldDef {
            name: "x".into(),
            ty: Type::I32,
            span: sp,
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span: sp,
    });
    let wrap = m.add_struct(StructDef {
        id: StructId(1),
        name: "Wrap".into(),
        fields: vec![FieldDef {
            name: "g".into(),
            ty: Type::Struct(guard),
            span: sp,
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span: sp,
    });
    let en = m.add_enum(EnumDef {
        id: slime_mir::EnumId(0),
        name: "MaybeGuard".into(),
        variants: vec![
            VariantDef {
                name: "None".into(),
                payload: vec![],
                span: sp,
            },
            VariantDef {
                name: "Some".into(),
                payload: vec![Type::Struct(guard)],
                span: sp,
            },
        ],
        is_copy: false,
        span: sp,
    });
    let pure_rec = m.add_struct(StructDef {
        id: StructId(2),
        name: "PureRec".into(),
        fields: vec![],
        is_copy: false,
        is_world: false,
        span: sp,
    });
    let pure_elem = m.add_table_type("PureRecElem", Type::Struct(pure_rec));
    m.structs[pure_rec.index()].fields.push(FieldDef {
        name: "kids".into(),
        ty: Type::Table(pure_elem),
        span: sp,
        default_value: None,
    });

    let drop_rec = m.add_struct(StructDef {
        id: StructId(3),
        name: "DropRec".into(),
        fields: vec![],
        is_copy: false,
        is_world: false,
        span: sp,
    });
    let drop_elem = m.add_table_type("DropRecElem", Type::Struct(drop_rec));
    m.structs[drop_rec.index()].fields.push(FieldDef {
        name: "kids".into(),
        ty: Type::Table(drop_elem),
        span: sp,
        default_value: None,
    });
    m.structs[drop_rec.index()].fields.push(FieldDef {
        name: "w".into(),
        ty: Type::Struct(wrap),
        span: sp,
        default_value: None,
    });
    let df = add_dummy_drop_fn(&mut m, "Guard::drop", Type::Struct(guard));
    m.user_drops.struct_drops.insert(guard, df);

    assert!(!type_has_user_drop(&m, &m.user_drops, &Type::Struct(pure_rec)));
    assert!(!type_has_user_drop(&m, &m.user_drops, &Type::Table(pure_elem)));
    assert!(!type_has_user_drop(&m, &m.user_drops, &Type::Columns(pure_elem)));
    assert!(type_has_user_drop(&m, &m.user_drops, &Type::Struct(guard)));
    assert!(type_has_user_drop(&m, &m.user_drops, &Type::Struct(wrap)));
    assert!(type_has_user_drop(&m, &m.user_drops, &Type::Enum(en)));
    assert!(type_has_user_drop(
        &m,
        &m.user_drops,
        &Type::Tuple(vec![Type::I32, Type::Struct(wrap)])
    ));
    assert!(type_has_user_drop(
        &m,
        &m.user_drops,
        &Type::Array(Box::new(Type::Enum(en)), 3)
    ));
    assert!(type_has_user_drop(&m, &m.user_drops, &Type::Struct(drop_rec)));
    assert!(type_has_user_drop(&m, &m.user_drops, &Type::Table(drop_elem)));
    assert!(type_has_user_drop(&m, &m.user_drops, &Type::Columns(drop_elem)));
}

#[test]
fn vm_and_jit_agree_on_user_drop_and_plain_loop_last_use() {
    let src = r#"
trait Drop {
    fn drop(mut self)
}
struct Tick {
    id: i32
}
impl Drop for Tick {
    fn drop(mut self) uses { Console } {
        println(self.id)
    }
}
fn sum_last_use(n: i32) -> i32 uses { Console } {
    let mut acc = 0
    let mut i = 0
    while i < n {
        let t = Tick { id: i }
        acc = acc + t.id
        i = i + 1
    }
    acc
}
pub fn main() uses { Console } {
    let total = sum_last_use(4)
    println(total)
}
"#;
    let mut m_vm = compile_to_mir_for_target("q02_maple_drop", src, BuildProfile::Dev, PointerWidth::W64)
        .expect("vm compile");
    verify_mir(&mut m_vm).expect("vm verify_mir");
    let mut vm = Vm::new(&m_vm);
    vm.call_by_name("main", vec![]).expect("vm run");
    let vm_out = vm.take_stdout();

    let mut m_jit = compile_to_mir_for_target("q02_maple_drop", src, BuildProfile::Dev, PointerWidth::W64)
        .expect("jit compile");
    verify_all(&mut m_jit).expect("jit verify_all #1");
    let opts = JitOptions {
        verify_mode: VerifyMode::Full,
        ..JitOptions::default()
    };
    let mut jit = LiveSession::new(m_jit, opts).expect("jit session");
    jit.call_by_name("main", vec![]).expect("jit run");
    let jit_out = jit.take_stdout();

    assert_eq!(vm_out, "0\n1\n2\n3\n6\n", "unexpected VM output: {vm_out:?}");
    assert_eq!(jit_out, vm_out, "JIT output diverged from VM: {jit_out:?} vs {vm_out:?}");
}
