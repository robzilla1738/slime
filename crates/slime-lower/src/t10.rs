//! T10 MIR lowering: acyclic `Shared<T>`, borrowed `dyn Trait`, owned `Box<dyn Trait>`,
//! stored/returned `Fn` / `FnMut` / `FnOnce` closures, and deterministic scope-exit drops.

use std::collections::{HashMap, HashSet};

use slime_check::{ClosureKind, Ty};
use slime_hir::{DefId, HirCallArg, HirExpr, HirExprKind, HirId, HirPattern, HirType, LocalId as HirLocal, Resolution};
use slime_mir::{
    AggregateKind, BinOp, ConstValue, EnumId, FatPtrDef, FieldDef, FuncId, Function, LocalId,
    MirIntrinsic, Module, Operand, Place, Rvalue, Span as MirSpan, Statement, StructDef, StructId,
    Terminator, TrapCode, Type, VtableDef, VtableId,
};
use slime_syntax::ast::ParamMode;

use super::{
    collect_free_locals_expr, collect_mut_free_locals_expr, collect_pattern_locals,
    BodyCtx, MirLowerCtx,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum SharedOp {
    New,
    Clone,
    Get,
    RefCount,
    Drop,
    WeakDowngrade,
    WeakClone,
    WeakUpgrade,
    WeakStrongCount,
    WeakWeakCount,
    WeakDrop,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum SlotKey {
    TraitMethod { trait_id: DefId, method_idx: usize },
    ClosureCall { params: Vec<Type>, ret: Type },
}

#[derive(Default)]
pub(super) struct T10State {
    shared_structs: HashMap<Type, StructId>,
    weak_structs: HashMap<Type, StructId>,
    shared_stubs: HashMap<(StructId, SharedOp), FuncId>,
    pub(super) fat_structs: HashMap<(DefId, bool), StructId>,
    closure_structs: HashMap<(Vec<Type>, Type), StructId>,
    trait_vtables: HashMap<(DefId, Type), VtableId>,
    slot_map: HashMap<SlotKey, (u32, Vec<Type>, Type)>,
    slot_order: Vec<SlotKey>,
    slot_trap_fns: HashMap<u32, FuncId>,
    fat_make_stubs: HashMap<(StructId, VtableId, bool), FuncId>,
    fat_call_stubs: HashMap<(StructId, u32, bool), FuncId>,
    fat_drop_stubs: HashMap<StructId, FuncId>,
    drop_fns: HashMap<Type, FuncId>,
    pub(super) trait_self_override: Option<(DefId, Ty)>,
    default_trait_methods: HashMap<(DefId, DefId, Type), FuncId>,
    pub(super) generators: HashMap<DefId, (StructId, FuncId, Type, Option<FuncId>)>,
}

/// Returns `true` if `ty` is or transitively contains a `T10` owned heap handle
/// (`Shared<T>`, `Box<dyn Trait>`, or stored closure `Fn`/`FnMut`/`FnOnce`).
pub(super) fn t10_owned_contains(module: &Module, ty: &Type) -> bool {
    let mut visited_s = HashSet::new();
    let mut visited_e = HashSet::new();
    owned_contains_inner(module, ty, &mut visited_s, &mut visited_e)
}

fn owned_contains_inner(
    module: &Module,
    ty: &Type,
    vs: &mut HashSet<StructId>,
    ve: &mut HashSet<EnumId>,
) -> bool {
    match ty {
        Type::Struct(sid) => {
            if module.shared_structs.contains_key(sid)
                || module.fat_ptr_structs.get(sid).is_some_and(|d| d.owned)
            {
                return true;
            }
            if !vs.insert(*sid) {
                return false;
            }
            let found = module.structs[sid.index()]
                .fields
                .iter()
                .any(|f| owned_contains_inner(module, &f.ty, vs, ve));
            vs.remove(sid);
            found
        }
        Type::Enum(eid) => {
            if !ve.insert(*eid) {
                return false;
            }
            let found = module.enums[eid.index()]
                .variants
                .iter()
                .flat_map(|v| v.payload.iter())
                .any(|pt| owned_contains_inner(module, pt, vs, ve));
            ve.remove(eid);
            found
        }
        Type::Tuple(ts) => ts.iter().any(|t| owned_contains_inner(module, t, vs, ve)),
        Type::Array(inner, _) => owned_contains_inner(module, inner, vs, ve),
        Type::Table(etid) => module
            .table_types
            .get(etid.index())
            .is_some_and(|et| owned_contains_inner(module, &et.elem_ty, vs, ve)),
        _ => false,
    }
}

/// Normalizes a closure/trait parameter MIR type into the ABI param type used by vtable stubs.
pub(super) fn abi_param_ty(module: &Module, mode: ParamMode, mut inner: Type) -> Type {
    // Match ordinary functions: a mutable slice parameter borrows both the
    // descriptor and its elements exclusively.
    if let (ParamMode::Mut, Type::Slice { mutable, .. }) = (mode, &mut inner) {
        *mutable = true;
    }
    if mode == ParamMode::Mut || (mode == ParamMode::Read && !module.is_type_copy(&inner)) {
        Type::Ref {
            mutable: mode == ParamMode::Mut,
            inner: Box::new(inner),
        }
    } else {
        inner
    }
}

/// Registers `local` in `bc`'s current scope if its type carries `T10` or user `Drop` ownership.
pub(super) fn track_owned_local(module: &Module, bc: &mut BodyCtx, local: LocalId) {
    let ty = &bc.func.locals[local.index()].ty;
    if slime_mir::cleanup::type_has_user_drop(module, &module.user_drops, ty) {
        if let Some((_, drops)) = bc.scope_drop_locals.last_mut() {
            drops.push(local);
        }
        return;
    }
    if !t10_owned_contains(module, ty) {
        return;
    }
    if let Some(scope) = bc.owned_scopes.last_mut() {
        scope.push(local);
    }
}

/// Marks a plain local as moved so scope-exit/return cleanup will not drop it again.
pub(super) fn mark_moved_local(bc: &mut BodyCtx, local: LocalId) {
    bc.moved_owned.insert(local);
}

/// Marks the source local of `expr` as moved when `expr` is a direct `Resolution::Local` path.
pub(super) fn mark_moved_expr(bc: &mut BodyCtx, expr: &HirExpr) {
    if let HirExprKind::Path {
        res: Resolution::Local(hl),
        ..
    } = &expr.kind
    {
        if let Some(&ml) = bc.locals.get(hl) {
            if !bc.is_ref_param.get(&ml).copied().unwrap_or(false) {
                bc.moved_owned.insert(ml);
            }
        }
    }
}

/// Merges `moved_owned` after an `if`/`else` split.
pub(super) fn merge_moved_branches(
    bc: &mut BodyCtx,
    then_moved: HashSet<LocalId>,
    then_term: bool,
    else_moved: HashSet<LocalId>,
    else_term: bool,
) {
    bc.moved_owned = match (then_term, else_term) {
        (true, false) => else_moved,
        (false, true) => then_moved,
        _ => then_moved.union(&else_moved).copied().collect(),
    };
}

impl<'a> MirLowerCtx<'a> {
    pub(super) fn ensure_shared_struct(&mut self, inner_ty: Type) -> StructId {
        if let Some(&sid) = self.t10.shared_structs.get(&inner_ty) {
            return sid;
        }
        let idx = self.t10.shared_structs.len();
        let sid = self.module.add_struct(StructDef {
            id: StructId(0),
            name: format!("__Shared_{idx}"),
            fields: vec![FieldDef {
                name: "ptr".into(),
                ty: Type::U64,
                span: MirSpan::new(0, 0, 0),
                default_value: None,
            }],
            is_copy: false,
            is_world: false,
            span: MirSpan::new(0, 0, 0),
        });
        self.module.shared_structs.insert(sid, inner_ty.clone());
        self.t10.shared_structs.insert(inner_ty, sid);
        sid
    }

    pub(super) fn ensure_weak_struct(&mut self, inner_ty: Type) -> StructId {
        if let Some(&sid) = self.t10.weak_structs.get(&inner_ty) {
            return sid;
        }
        let idx = self.t10.weak_structs.len();
        let sid = self.module.add_struct(StructDef {
            id: StructId(0),
            name: format!("__Weak_{idx}"),
            fields: vec![FieldDef {
                name: "ptr".into(),
                ty: Type::U64,
                span: MirSpan::new(0, 0, 0),
                default_value: None,
            }],
            is_copy: false,
            is_world: false,
            span: MirSpan::new(0, 0, 0),
        });
        self.module.shared_structs.insert(sid, inner_ty.clone());
        self.t10.weak_structs.insert(inner_ty, sid);
        sid
    }

    pub(super) fn ensure_shared_stub(&mut self, inner_ty: &Type, op: SharedOp) -> FuncId {
        let sid = self.ensure_shared_struct(inner_ty.clone());
        let is_weak = matches!(
            op,
            SharedOp::WeakClone
                | SharedOp::WeakUpgrade
                | SharedOp::WeakStrongCount
                | SharedOp::WeakWeakCount
                | SharedOp::WeakDrop
        );
        let key_sid = if is_weak {
            self.ensure_weak_struct(inner_ty.clone())
        } else {
            sid
        };
        if let Some(&fid) = self.t10.shared_stubs.get(&(key_sid, op)) {
            return fid;
        }
        let s_ty = Type::Struct(sid);
        let sp = MirSpan::new(0, 0, 0);
        let fid = match op {
            SharedOp::New => {
                let mut f = Function::new(format!("__shared_new_{}", sid.0), s_ty, sp);
                f.add_param("v", inner_ty.clone(), false, sp);
                f.intrinsic = Some(MirIntrinsic::SharedNew {
                    inner_ty: inner_ty.clone(),
                    shared_struct: sid,
                });
                self.module.add_function(f)
            }
            SharedOp::Clone => {
                let mut f = Function::new(format!("__shared_clone_{}", sid.0), s_ty.clone(), sp);
                f.add_param("s", s_ty, false, sp);
                f.intrinsic = Some(MirIntrinsic::SharedClone { shared_struct: sid });
                self.module.add_function(f)
            }
            SharedOp::Get => {
                let ret_ty = if self.module.is_type_copy(inner_ty) {
                    inner_ty.clone()
                } else {
                    Type::Ref {
                        mutable: false,
                        inner: Box::new(inner_ty.clone()),
                    }
                };
                let mut f = Function::new(format!("__shared_get_{}", sid.0), ret_ty, sp);
                f.add_param("s", s_ty, false, sp);
                f.intrinsic = Some(MirIntrinsic::SharedGet {
                    inner_ty: inner_ty.clone(),
                    shared_struct: sid,
                });
                self.module.add_function(f)
            }
            SharedOp::RefCount => {
                let mut f = Function::new(format!("__shared_rc_{}", sid.0), Type::U64, sp);
                f.add_param("s", s_ty, false, sp);
                f.intrinsic = Some(MirIntrinsic::SharedRefCount { shared_struct: sid });
                self.module.add_function(f)
            }
            SharedOp::Drop => {
                let drop_fn = self.ensure_t10_drop_fn(inner_ty);
                let mut f = Function::new(format!("__shared_drop_{}", sid.0), Type::Unit, sp);
                f.add_param("s", s_ty, false, sp);
                f.intrinsic = Some(MirIntrinsic::SharedDrop {
                    inner_ty: inner_ty.clone(),
                    shared_struct: sid,
                    drop_fn,
                });
                self.module.add_function(f)
            }
            SharedOp::WeakDowngrade => {
                let wid = self.ensure_weak_struct(inner_ty.clone());
                let w_ty = Type::Struct(wid);
                let mut f = Function::new(format!("__weak_downgrade_{}", wid.0), w_ty, sp);
                f.add_param("s", s_ty, false, sp);
                f.intrinsic = Some(MirIntrinsic::WeakDowngrade {
                    shared_struct: sid,
                    weak_struct: wid,
                });
                self.module.add_function(f)
            }
            SharedOp::WeakClone => {
                let w_ty = Type::Struct(key_sid);
                let mut f = Function::new(format!("__weak_clone_{}", key_sid.0), w_ty.clone(), sp);
                f.add_param("w", w_ty, false, sp);
                f.intrinsic = Some(MirIntrinsic::WeakClone { weak_struct: key_sid });
                self.module.add_function(f)
            }
            SharedOp::WeakUpgrade => {
                let w_ty = Type::Struct(key_sid);
                let mut f = Function::new(format!("__weak_upgrade_{}", key_sid.0), Type::U64, sp);
                f.add_param("w", w_ty, false, sp);
                f.intrinsic = Some(MirIntrinsic::WeakUpgrade { weak_struct: key_sid });
                self.module.add_function(f)
            }
            SharedOp::WeakStrongCount => {
                let w_ty = Type::Struct(key_sid);
                let mut f = Function::new(format!("__weak_strong_rc_{}", key_sid.0), Type::U64, sp);
                f.add_param("w", w_ty, false, sp);
                f.intrinsic = Some(MirIntrinsic::WeakStrongCount { weak_struct: key_sid });
                self.module.add_function(f)
            }
            SharedOp::WeakWeakCount => {
                let w_ty = Type::Struct(key_sid);
                let mut f = Function::new(format!("__weak_weak_rc_{}", key_sid.0), Type::U64, sp);
                f.add_param("w", w_ty, false, sp);
                f.intrinsic = Some(MirIntrinsic::WeakWeakCount { weak_struct: key_sid });
                self.module.add_function(f)
            }
            SharedOp::WeakDrop => {
                let w_ty = Type::Struct(key_sid);
                let mut f = Function::new(format!("__weak_drop_{}", key_sid.0), Type::Unit, sp);
                f.add_param("w", w_ty, false, sp);
                f.intrinsic = Some(MirIntrinsic::WeakDrop { weak_struct: key_sid });
                self.module.add_function(f)
            }
        };
        self.t10.shared_stubs.insert((key_sid, op), fid);
        fid
    }

    pub(super) fn ensure_fat_struct(&mut self, trait_id: DefId, owned: bool) -> StructId {
        if let Some(&sid) = self.t10.fat_structs.get(&(trait_id, owned)) {
            return sid;
        }
        let tname = self.hir.traits.get(&trait_id).map_or("Trait", |t| t.name.as_str());
        let prefix = if owned { "BoxDyn" } else { "Dyn" };
        let sp = MirSpan::new(0, 0, 0);
        let sid = self.module.add_struct(StructDef {
            id: StructId(0),
            name: format!("__{prefix}_{tname}_{}", trait_id.0),
            fields: vec![
                FieldDef { name: "data".into(), ty: Type::U64, span: sp, default_value: None },
                FieldDef { name: "vtable".into(), ty: Type::U64, span: sp, default_value: None },
            ],
            is_copy: !owned,
            is_world: false,
            span: sp,
        });
        self.module.fat_ptr_structs.insert(sid, FatPtrDef { owned });
        self.t10.fat_structs.insert((trait_id, owned), sid);
        sid
    }

    pub(super) fn ensure_closure_struct(&mut self, param_tys: Vec<Type>, ret_ty: Type) -> StructId {
        let key = (param_tys, ret_ty);
        if let Some(&sid) = self.t10.closure_structs.get(&key) {
            return sid;
        }
        let idx = self.t10.closure_structs.len();
        let sp = MirSpan::new(0, 0, 0);
        let sid = self.module.add_struct(StructDef {
            id: StructId(0),
            name: format!("__Closure_{idx}"),
            fields: vec![
                FieldDef { name: "data".into(), ty: Type::U64, span: sp, default_value: None },
                FieldDef { name: "vtable".into(), ty: Type::U64, span: sp, default_value: None },
            ],
            is_copy: false,
            is_world: false,
            span: sp,
        });
        self.module.fat_ptr_structs.insert(sid, FatPtrDef { owned: true });
        self.t10.closure_structs.insert(key, sid);
        sid
    }

    fn alloc_slot(&mut self, key: SlotKey, params: Vec<Type>, ret: Type) -> u32 {
        if let Some(&(slot, _, _)) = self.t10.slot_map.get(&key) {
            return slot;
        }
        let slot = self.t10.slot_order.len() as u32;
        self.t10.slot_order.push(key.clone());
        self.t10.slot_map.insert(key, (slot, params, ret));
        slot
    }

    fn ensure_slot_trap_fn(&mut self, slot: u32) -> FuncId {
        if let Some(&fid) = self.t10.slot_trap_fns.get(&slot) {
            return fid;
        }
        let key = self.t10.slot_order[slot as usize].clone();
        let (_, params, ret) = self.t10.slot_map[&key].clone();
        let sp = MirSpan::new(0, 0, 0);
        let mut f = Function::new(format!("__vt_trap_{slot}"), ret, sp);
        f.add_param("_env", Type::Ref { mutable: false, inner: Box::new(Type::U32) }, true, sp);
        for (i, pty) in params.into_iter().enumerate() {
            let is_ref = matches!(pty, Type::Ref { .. });
            f.add_param(format!("_p{i}"), pty, is_ref, sp);
        }
        let bb = f.add_block();
        f.entry_block = bb;
        f.block_mut(bb).set_term(Terminator::Trap { code: TrapCode::InvalidEnumTag, span: sp });
        let fid = self.module.add_function(f);
        self.t10.slot_trap_fns.insert(slot, fid);
        fid
    }

    fn ensure_fat_make_stub(&mut self, fat_sid: StructId, vtable: VtableId, data_ty: &Type, owned: bool) -> FuncId {
        if let Some(&fid) = self.t10.fat_make_stubs.get(&(fat_sid, vtable, owned)) {
            return fid;
        }
        let sp = MirSpan::new(0, 0, 0);
        let param_ty = if owned {
            data_ty.clone()
        } else {
            Type::Ref { mutable: false, inner: Box::new(data_ty.clone()) }
        };
        let mut f = Function::new(
            format!("__fat_make_{}_{}_{}", fat_sid.0, vtable.0, u8::from(owned)),
            Type::Struct(fat_sid),
            sp,
        );
        f.add_param("data", param_ty, !owned, sp);
        f.intrinsic = Some(MirIntrinsic::FatPtrMake {
            fat_struct: fat_sid,
            vtable,
            data_ty: data_ty.clone(),
            owned,
        });
        let fid = self.module.add_function(f);
        self.t10.fat_make_stubs.insert((fat_sid, vtable, owned), fid);
        fid
    }

    fn ensure_fat_call_stub(
        &mut self,
        fat_sid: StructId,
        slot: u32,
        param_tys: &[Type],
        ret_ty: &Type,
        consumes: bool,
    ) -> FuncId {
        if let Some(&fid) = self.t10.fat_call_stubs.get(&(fat_sid, slot, consumes)) {
            return fid;
        }
        let sp = MirSpan::new(0, 0, 0);
        let mut f = Function::new(
            format!("__fat_call_{}_{}_{}", fat_sid.0, slot, u8::from(consumes)),
            ret_ty.clone(),
            sp,
        );
        f.add_param("self", Type::Struct(fat_sid), false, sp);
        for (i, pty) in param_tys.iter().enumerate() {
            let is_ref = matches!(pty, Type::Ref { .. });
            f.add_param(format!("p{i}"), pty.clone(), is_ref, sp);
        }
        f.intrinsic = Some(MirIntrinsic::FatPtrCall {
            fat_struct: fat_sid,
            method_index: slot,
            consumes,
        });
        let fid = self.module.add_function(f);
        self.t10.fat_call_stubs.insert((fat_sid, slot, consumes), fid);
        fid
    }

    fn ensure_fat_drop_stub(&mut self, fat_sid: StructId) -> FuncId {
        if let Some(&fid) = self.t10.fat_drop_stubs.get(&fat_sid) {
            return fid;
        }
        let sp = MirSpan::new(0, 0, 0);
        let mut f = Function::new(format!("__fat_drop_{}", fat_sid.0), Type::Unit, sp);
        f.add_param("d", Type::Struct(fat_sid), false, sp);
        f.intrinsic = Some(MirIntrinsic::FatPtrDrop { fat_struct: fat_sid });
        let fid = self.module.add_function(f);
        self.t10.fat_drop_stubs.insert(fat_sid, fid);
        fid
    }

    /// Creates a shared drop helper `fn(p: &T) -> Unit` if `T` owns any `T10` resources.
    pub(super) fn ensure_t10_drop_fn(&mut self, ty: &Type) -> Option<FuncId> {
        let has_user_drop =
            slime_mir::cleanup::type_has_user_drop(&self.module, &self.module.user_drops, ty);
        if !t10_owned_contains(&self.module, ty) && !has_user_drop {
            return None;
        }
        if let Some(&fid) = self.t10.drop_fns.get(ty) {
            return Some(fid);
        }
        let idx = self.t10.drop_fns.len();
        let sp = MirSpan::new(0, 0, 0);
        let mut f = Function::new(format!("__t10_drop_{idx}"), Type::Unit, sp);
        let p_ml = f.add_param(
            "p",
            Type::Ref {
                mutable: has_user_drop,
                inner: Box::new(ty.clone()),
            },
            true,
            sp,
        );
        let bb = f.add_block();
        f.entry_block = bb;
        let fid = self.module.add_function(f);
        // Insert before recursing so self-referential enum/struct types terminate cleanly.
        self.t10.drop_fns.insert(ty.clone(), fid);
        let func = self.module.functions[fid.index()].clone();
        let mut bc = BodyCtx::empty(func, bb);
        bc.is_ref_param.insert(p_ml, true);
        self.emit_t10_drop_place(&mut bc, Place::local(p_ml).deref(), ty, sp);
        if !bc.terminated {
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::Unit),
                span: sp,
            });
        }
        self.module.functions[fid.index()] = bc.func;
        Some(fid)
    }

    /// Materializes a non-consuming copy of a `Shared<T>` (1 x `u64`) or fat pointer (2 x `u64`)
    /// carrier struct from its `Copy` scalar fields so `verify_module` sees neither `E_COPY_NON_COPY`
    /// nor `E_USE_AFTER_MOVE`.
    pub(super) fn copy_carrier(
        &self,
        bc: &mut BodyCtx,
        place: &Place,
        sid: StructId,
        span: MirSpan,
    ) -> Operand {
        let field_count = self.module.structs[sid.index()].fields.len();
        let ops: Vec<Operand> = (0..field_count)
            .map(|i| Operand::Copy(place.clone().field(i as u32)))
            .collect();
        let tmp = bc.new_temp(Type::Struct(sid), span);
        bc.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(sid),
                operands: ops,
            },
            span,
        });
        Operand::Move(Place::local(tmp))
    }

    /// Emits `SharedDrop` / `FatPtrDrop` recursively for any `T10` resources stored at `place`.
    pub(super) fn emit_t10_drop_place(&mut self, bc: &mut BodyCtx, place: Place, ty: &Type, span: MirSpan) {
        if slime_mir::cleanup::type_has_user_drop(&self.module, &self.module.user_drops, ty) {
            bc.emit(Statement::Drop { place, span });
            return;
        }
        if !t10_owned_contains(&self.module, ty) {
            return;
        }
        match ty {
            Type::Struct(sid) if self.module.shared_structs.contains_key(sid) => {
                let inner_ty = self.module.shared_structs[sid].clone();
                let op = if self.module.structs[sid.index()].name.starts_with("__Weak_") {
                    SharedOp::WeakDrop
                } else {
                    SharedOp::Drop
                };
                let stub = self.ensure_shared_stub(&inner_ty, op);
                let carrier = self.copy_carrier(bc, &place, *sid, span);
                let next_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                    callee: Operand::FuncRef(stub),
                    args: vec![carrier],
                    dst: None,
                    next: next_bb,
                    span,
                });
                bc.cur_block = next_bb;
            }
            Type::Struct(sid) if self.module.fat_ptr_structs.get(sid).is_some_and(|d| d.owned) => {
                let stub = self.ensure_fat_drop_stub(*sid);
                let carrier = self.copy_carrier(bc, &place, *sid, span);
                let next_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                    callee: Operand::FuncRef(stub),
                    args: vec![carrier],
                    dst: None,
                    next: next_bb,
                    span,
                });
                bc.cur_block = next_bb;
            }
            Type::Struct(sid) => {
                let fields: Vec<(u32, Type)> = self.module.structs[sid.index()]
                    .fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| (i as u32, f.ty.clone()))
                    .collect();
                for (i, fty) in fields {
                    if t10_owned_contains(&self.module, &fty) {
                        self.emit_t10_drop_place(bc, place.clone().field(i), &fty, span);
                    }
                }
            }
            Type::Tuple(ts) => {
                for (i, tty) in ts.iter().enumerate() {
                    if t10_owned_contains(&self.module, tty) {
                        self.emit_t10_drop_place(bc, place.clone().field(i as u32), tty, span);
                    }
                }
            }
            Type::Array(inner, len) => {
                let i_ml = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(i_ml),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                    span,
                });
                let head = bc.func.add_block();
                let body = bc.func.add_block();
                let done = bc.func.add_block();
                bc.jumps(head);
                bc.cur_block = head;
                let cond = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Lt,
                        lhs: Operand::copy_local(i_ml),
                        rhs: Operand::Const(ConstValue::U32(*len)),
                    },
                    span,
                );
                bc.fork(cond, body, done, span);
                bc.cur_block = body;
                self.emit_t10_drop_place(bc, place.index(i_ml), inner, span);
                let next = bc.value(
                    Type::U32,
                    Rvalue::BinaryOp {
                        op: BinOp::WrapAdd,
                        lhs: Operand::copy_local(i_ml),
                        rhs: Operand::Const(ConstValue::U32(1)),
                    },
                    span,
                );
                bc.emit(Statement::Assign {
                    place: Place::local(i_ml),
                    rvalue: Rvalue::Use(next),
                    span,
                });
                bc.jumps(head);
                bc.cur_block = done;
            }
            Type::Table(etid) => {
                let elem_ty = self.module.table_types[etid.index()].elem_ty.clone();
                if !t10_owned_contains(&self.module, &elem_ty) {
                    return;
                }
                let n = bc.value(Type::U32, Rvalue::TableLen { table: place.clone() }, span);
                let view = self.buffer_view(bc, place, false, span);
                let i_ml = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(i_ml),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                    span,
                });
                let head = bc.func.add_block();
                let body = bc.func.add_block();
                let done = bc.func.add_block();
                bc.jumps(head);
                bc.cur_block = head;
                let cond = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Lt,
                        lhs: Operand::copy_local(i_ml),
                        rhs: n,
                    },
                    span,
                );
                bc.fork(cond, body, done, span);
                bc.cur_block = body;
                if let Some(df) = self.ensure_t10_drop_fn(&elem_ty) {
                    let ref_ty = Type::Ref {
                        mutable: false,
                        inner: Box::new(elem_ty.clone()),
                    };
                    let rtmp = bc.new_temp(ref_ty, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(rtmp),
                        rvalue: Rvalue::Borrow {
                            mutable: false,
                            place: Place::local(view).index(i_ml),
                        },
                        span,
                    });
                    let call_next = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                        callee: Operand::FuncRef(df),
                        args: vec![Operand::Move(Place::local(rtmp))],
                        dst: None,
                        next: call_next,
                        span,
                    });
                    bc.cur_block = call_next;
                }
                let next = bc.value(
                    Type::U32,
                    Rvalue::BinaryOp {
                        op: BinOp::WrapAdd,
                        lhs: Operand::copy_local(i_ml),
                        rhs: Operand::Const(ConstValue::U32(1)),
                    },
                    span,
                );
                bc.emit(Statement::Assign {
                    place: Place::local(i_ml),
                    rvalue: Rvalue::Use(next),
                    span,
                });
                bc.jumps(head);
                bc.cur_block = done;
            }
            Type::Enum(eid) => {
                let variants: Vec<(u32, Vec<Type>)> = self.module.enums[eid.index()]
                    .variants
                    .iter()
                    .enumerate()
                    .filter_map(|(vi, v)| {
                        let has = v.payload.iter().any(|p| t10_owned_contains(&self.module, p));
                        has.then(|| (vi as u32, v.payload.clone()))
                    })
                    .collect();
                if variants.is_empty() {
                    return;
                }
                let tag = bc.value(Type::U32, Rvalue::EnumTag(place.clone()), span);
                let done = bc.func.add_block();
                let mut targets = Vec::with_capacity(variants.len());
                let mut arms = Vec::with_capacity(variants.len());
                for (vi, payload) in variants {
                    let arm_bb = bc.func.add_block();
                    targets.push((u64::from(vi), arm_bb));
                    arms.push((vi, arm_bb, payload));
                }
                bc.func.block_mut(bc.cur_block).set_term(Terminator::SwitchInt {
                    discr: tag,
                    targets,
                    otherwise: done,
                    span,
                });
                for (vi, arm_bb, payload) in arms {
                    bc.cur_block = arm_bb;
                    for (fi, pty) in payload.iter().enumerate() {
                        if t10_owned_contains(&self.module, pty) {
                            self.emit_t10_drop_place(
                                bc,
                                place.clone().downcast(vi).field(fi as u32),
                                pty,
                                span,
                            );
                        }
                    }
                    bc.jumps(done);
                }
                bc.cur_block = done;
            }
            _ => {}
        }
    }

    /// Drops unmoved `T10` locals in the top lexical scope frame.
    pub(super) fn emit_pop_owned_scope(&mut self, bc: &mut BodyCtx, span: MirSpan) {
        let Some(locals) = bc.owned_scopes.pop() else { return };
        if bc.terminated {
            return;
        }
        for ml in locals.into_iter().rev() {
            if !bc.moved_owned.contains(&ml) && !self.emit_conc_drop_local(bc, ml, span) {
                let ty = bc.func.locals[ml.index()].ty.clone();
                self.emit_t10_drop_place(bc, Place::local(ml), &ty, span);
            }
        }
    }

    /// Drops all unmoved `T10` locals across every active scope frame (for early `return` / `?`).
    pub(super) fn emit_all_owned_drops(&mut self, bc: &mut BodyCtx, span: MirSpan) {
        let frames: Vec<Vec<LocalId>> = bc.owned_scopes.iter().rev().cloned().collect();
        for frame in frames {
            for ml in frame.into_iter().rev() {
                if !bc.moved_owned.contains(&ml) && !self.emit_conc_drop_local(bc, ml, span) {
                    let ty = bc.func.locals[ml.index()].ty.clone();
                    self.emit_t10_drop_place(bc, Place::local(ml), &ty, span);
                }
            }
        }
    }

    fn trait_method_sig(&mut self, trait_id: DefId, method_idx: usize) -> (Vec<Type>, Type) {
        let tr = self.hir.traits[&trait_id].clone();
        let mid = tr.methods[method_idx];
        let mfn = self.hir.fns[&mid].clone();
        let params: Vec<Type> = mfn
            .params
            .iter()
            .filter(|p| p.name != "self")
            .map(|p| {
                let inner = p.ty.as_ref().map(|t| self.lower_hir_type(t)).unwrap_or(Type::Unit);
                abi_param_ty(&self.module, p.mode, inner)
            })
            .collect();
        let ret = mfn.ret.as_ref().map(|t| self.lower_hir_type(t)).unwrap_or(Type::Unit);
        (params, ret)
    }

    fn ensure_trait_vtable(&mut self, trait_id: DefId, concrete_ty: &Ty) -> VtableId {
        let mir_concrete = self.lower_checked_ty(concrete_ty);
        if let Some(&vt) = self.t10.trait_vtables.get(&(trait_id, mir_concrete.clone())) {
            return vt;
        }
        let Ty::Named(conc_did, _) = concrete_ty else {
            panic!("dyn Trait coercion expects nominal concrete type");
        };
        let tr = self.hir.traits[&trait_id].clone();
        let mut implemented: Vec<(u32, FuncId)> = Vec::new();
        let mut max_slot = 0u32;
        for (mi, &t_mid) in tr.methods.iter().enumerate() {
            let mname = self.hir.fns[&t_mid].name.clone();
            let (slot_params, slot_ret) = self.trait_method_sig(trait_id, mi);
            let slot = self.alloc_slot(
                SlotKey::TraitMethod { trait_id, method_idx: mi },
                slot_params.clone(),
                slot_ret.clone(),
            );
            max_slot = max_slot.max(slot);
            let impl_fid = self
                .hir
                .all_trait_impl_methods
                .get(&(*conc_did, mname))
                .and_then(|cands| cands.iter().find(|c| c.trait_id == trait_id))
                .and_then(|c| self.lookup_func(&c.fn_id))
                .or_else(|| {
                    let tfn = self.hir.fns.get(&t_mid)?.clone();
                    tfn.body.as_ref()?;
                    Some(self.lower_default_trait_method(trait_id, &tfn, concrete_ty))
                })
                .expect("trait impl method must be lowered");
            let wrap_fid = self.build_trait_method_wrapper(
                trait_id,
                mi,
                &mir_concrete,
                impl_fid,
                &slot_params,
                &slot_ret,
            );
            implemented.push((slot, wrap_fid));
        }
        let mut methods: Vec<FuncId> = Vec::with_capacity(max_slot as usize + 1);
        for s in 0..=max_slot {
            if let Some(&(_, wf)) = implemented.iter().find(|(sl, _)| *sl == s) {
                methods.push(wf);
            } else {
                methods.push(self.ensure_slot_trap_fn(s));
            }
        }
        let drop_fn = self.ensure_t10_drop_fn(&mir_concrete);
        let vt_id = self.module.add_vtable(VtableDef {
            id: VtableId(0),
            concrete_ty: mir_concrete.clone(),
            drop_fn,
            methods,
        });
        self.t10.trait_vtables.insert((trait_id, mir_concrete), vt_id);
        vt_id
    }

    pub(super) fn lower_default_trait_method(
        &mut self,
        trait_id: DefId,
        tfn: &slime_hir::HirFn,
        concrete_ty: &Ty,
    ) -> FuncId {
        let mir_concrete = self.lower_checked_ty(concrete_ty);
        let key = (trait_id, tfn.def_id, mir_concrete.clone());
        if let Some(&fid) = self.t10.default_trait_methods.get(&key) {
            return fid;
        }
        let saved_self = self
            .t10
            .trait_self_override
            .replace((trait_id, concrete_ty.clone()));
        let next_id = FuncId(self.module.functions.len() as u32);
        let mut mfn = self.build_fn_header(self.hir, tfn, next_id);
        mfn.name = format!(
            "__default_{}_{}_{}",
            trait_id.0, tfn.name, self.synth_counter
        );
        self.synth_counter += 1;
        let fid = self.module.add_function(mfn);
        self.t10.default_trait_methods.insert(key, fid);
        if let Some(body) = &tfn.body {
            self.lower_fn_body(tfn, fid, body);
        }
        self.t10.trait_self_override = saved_self;
        fid
    }

    fn build_trait_method_wrapper(
        &mut self,
        trait_id: DefId,
        method_idx: usize,
        concrete_ty: &Type,
        impl_fid: FuncId,
        slot_params: &[Type],
        slot_ret: &Type,
    ) -> FuncId {
        let sp = MirSpan::new(0, 0, 0);
        let impl_self_ty = self.module.functions[impl_fid.index()]
            .locals
            .first()
            .map(|l| l.ty.clone());
        let self_mut = matches!(impl_self_ty, Some(Type::Ref { mutable: true, .. }));
        let mut f = Function::new(
            format!("__vt_wrap_{}_{}_{}", trait_id.0, method_idx, self.synth_counter),
            slot_ret.clone(),
            sp,
        );
        self.synth_counter += 1;
        let self_ml = f.add_param(
            "self",
            Type::Ref { mutable: self_mut, inner: Box::new(concrete_ty.clone()) },
            true,
            sp,
        );
        let mut call_args = Vec::with_capacity(1 + slot_params.len());
        let self_arg = match impl_self_ty {
            Some(Type::Ref { mutable: true, .. }) => Operand::Move(Place::local(self_ml)),
            Some(Type::Ref { .. }) => Operand::Copy(Place::local(self_ml)),
            _ => self.read_place_op(&f, Place::local(self_ml).deref()),
        };
        call_args.push(self_arg);
        for (i, pty) in slot_params.iter().enumerate() {
            let is_ref = matches!(pty, Type::Ref { .. });
            let pl = f.add_param(format!("p{i}"), pty.clone(), is_ref, sp);
            call_args.push(self.read_place_op(&f, Place::local(pl)));
        }
        let bb = f.add_block();
        let next_bb = f.add_block();
        f.entry_block = bb;
        let dst = (*slot_ret != Type::Unit).then(|| f.add_local("ret", slot_ret.clone(), true, sp));
        f.block_mut(bb).set_term(Terminator::Call {
            callee: Operand::FuncRef(impl_fid),
            args: call_args,
            dst: dst.map(Place::local),
            next: next_bb,
            span: sp,
        });
        let ret_val = dst
            .map(|d| self.read_place_op(&f, Place::local(d)))
            .unwrap_or(Operand::Const(ConstValue::Unit));
        f.block_mut(next_bb).set_term(Terminator::Return { value: ret_val, span: sp });
        self.module.add_function(f)
    }

    pub(super) fn lower_dyn_coerce(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        trait_id: DefId,
        owned: bool,
        span: MirSpan,
    ) -> Operand {
        let concrete_ty = self
            .check
            .expr_types
            .get(&expr.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
            .unwrap_or(Ty::Error);
        let mir_concrete = self.lower_checked_ty(&concrete_ty);
        let fat_sid = self.ensure_fat_struct(trait_id, owned);
        let vt_id = self.ensure_trait_vtable(trait_id, &concrete_ty);
        let make_fid = self.ensure_fat_make_stub(fat_sid, vt_id, &mir_concrete, owned);
        let arg = if owned {
            let v = self.lower_expr(bc, expr);
            mark_moved_expr(bc, expr);
            v
        } else {
            let place = self.materialize_place(bc, expr, false, span);
            bc.value(
                Type::Ref { mutable: false, inner: Box::new(mir_concrete) },
                Rvalue::Borrow { mutable: false, place },
                span,
            )
        };
        let dst = bc.new_temp(Type::Struct(fat_sid), span);
        let next_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(make_fid),
            args: vec![arg],
            dst: Some(Place::local(dst)),
            next: next_bb,
            span,
        });
        bc.cur_block = next_bb;
        self.read_place_op(&bc.func, Place::local(dst))
    }
}

/// Borrowed closure signature bundle shared across value lowering and fat-pointer call emission.
#[derive(Clone, Copy)]
pub(super) struct ClosureSig<'a> {
    pub kind: ClosureKind,
    pub params: &'a [(ParamMode, Ty)],
    pub ret: &'a Ty,
}

impl<'a> MirLowerCtx<'a> {
    /// Emits a `FatPtrCall` for a stored closure using either a materialized place or a consumed operand.
    pub(super) fn emit_closure_call(
        &mut self,
        bc: &mut BodyCtx,
        sig: ClosureSig<'_>,
        recv_src: Result<Place, Operand>,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let slot_params: Vec<Type> = sig
            .params
            .iter()
            .map(|(m, t)| {
                let inner = self.lower_checked_ty(t);
                abi_param_ty(&self.module, *m, inner)
            })
            .collect();
        let slot_ret = self.lower_checked_ty(sig.ret);
        let fat_sid = self.ensure_closure_struct(slot_params.clone(), slot_ret.clone());
        let slot = self.alloc_slot(
            SlotKey::ClosureCall { params: slot_params.clone(), ret: slot_ret.clone() },
            slot_params.clone(),
            slot_ret.clone(),
        );
        let consumes = sig.kind == ClosureKind::FnOnce;
        let stub = self.ensure_fat_call_stub(fat_sid, slot, &slot_params, &slot_ret, consumes);
        let recv = match recv_src {
            Ok(place) => self.copy_carrier(bc, &place, fat_sid, span),
            Err(op) => op,
        };
        let mut call_args = Vec::with_capacity(1 + args.len());
        call_args.push(recv);
        call_args.extend(self.lower_function_arguments(bc, &slot_params, args, span));
        self.emit_direct_call(bc, stub, call_args, span)
    }

    /// Lowers `Shared.new(val)`, `Box.new(val)`, `s.clone()`, `s.get()`, `s.ref_count()`,
    /// `dyn Trait` / `Box<dyn Trait>` method dispatch, and callable struct fields (`btn.on_click(x)`).
    pub(super) fn lower_t10_method(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        call_hir_id: HirId,
        span: MirSpan,
    ) -> Option<Operand> {
        let base_chk = self
            .check
            .expr_types
            .get(&base.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))?;
        if let Ty::Named(did, ref sargs) = base_chk {
            let has_method = self.resolve_method_def_id(did, method, call_hir_id).is_some();
            if !has_method {
                if let Some((fi, Ty::Closure { kind, params, ret, .. })) = self
                    .hir
                    .structs
                    .get(&did)
                    .and_then(|s| {
                        s.fields.iter().enumerate().find(|(_, f)| f.name == method).map(|(i, f)| {
                            (i as u32, slime_check::ty::subst_ty(&slime_check::resolve_hir_type(self.hir, &f.ty), sargs))
                        })
                    })
                {
                    let base_place = self.materialize_place(bc, base, kind == ClosureKind::FnMut, span);
                    return Some(self.emit_closure_call(
                        bc,
                        ClosureSig { kind, params: &params, ret: &ret },
                        Ok(base_place.field(fi)),
                        args,
                        span,
                    ));
                }
            }
        }
        let base_chk = match base_chk {
            Ty::View(inner) | Ty::MutView(inner)
                if matches!(inner.as_ref(), Ty::Box(_) | Ty::Shared(_) | Ty::Weak(_)) =>
            {
                *inner
            }
            other => other,
        };
        match (&base_chk, method) {
            (Ty::TypeRef(inner), "new") if matches!(inner.as_ref(), Ty::Shared(_)) && args.len() == 1 => {
                let val_op = self.lower_expr(bc, &args[0].value);
                mark_moved_expr(bc, &args[0].value);
                let inner_ty = self.operand_ty(&bc.func, &val_op);
                let sid = self.ensure_shared_struct(inner_ty.clone());
                let stub = self.ensure_shared_stub(&inner_ty, SharedOp::New);
                let dst = bc.new_temp(Type::Struct(sid), span);
                let next_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                    callee: Operand::FuncRef(stub),
                    args: vec![val_op],
                    dst: Some(Place::local(dst)),
                    next: next_bb,
                    span,
                });
                bc.cur_block = next_bb;
                Some(self.read_place_op(&bc.func, Place::local(dst)))
            }
            (Ty::TypeRef(inner), "new") if matches!(inner.as_ref(), Ty::BoxDyn(_)) && args.len() == 1 => {
                let call_ty = self
                    .check
                    .expr_types
                    .get(&call_hir_id)
                    .map(|t| slime_check::ty::subst_ty(t, &self.type_args));
                if let Some(Ty::Box(elem_chk)) = call_ty {
                    let elem = self.lower_checked_ty(&elem_chk);
                    let (etid, tid) = self.buffer_for_elem(elem.clone());
                    let tmp = bc.new_temp(Type::Table(etid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::TableNew {
                            table_id: tid,
                            capacity: Operand::Const(ConstValue::U32(1)),
                        },
                        span,
                    });
                    let val = self.lower_expr_coerced(bc, &args[0].value, &elem, span);
                    mark_moved_expr(bc, &args[0].value);
                    let _ = bc.value(
                        Type::Handle(tid),
                        Rvalue::TableInsert {
                            table: Place::local(tmp),
                            value: val,
                        },
                        span,
                    );
                    return Some(Operand::Move(Place::local(tmp)));
                }
                let Some(Ty::BoxDyn(trait_id)) = call_ty else {
                    return Some(Operand::Const(ConstValue::Unit));
                };
                Some(self.lower_dyn_coerce(bc, &args[0].value, trait_id, true, span))
            }
            (Ty::Box(inner_chk), "get" | "get_mut") if args.is_empty() => {
                let mutable = method == "get_mut";
                let box_place = self.materialize_place(bc, base, mutable, span);
                let view = self.buffer_view(bc, box_place, mutable, span);
                let idx0 = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(idx0),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                    span,
                });
                let elem_place = Place::local(view).index(idx0);
                let inner_ty = self.lower_checked_ty(inner_chk);
                if !mutable && self.module.is_type_copy(&inner_ty) {
                    Some(self.read_place_op(&bc.func, elem_place))
                } else {
                    let ref_ty = Type::Ref {
                        mutable,
                        inner: Box::new(inner_ty),
                    };
                    let rtmp = bc.new_temp(ref_ty, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(rtmp),
                        rvalue: Rvalue::Borrow { mutable, place: elem_place },
                        span,
                    });
                    Some(Operand::Move(Place::local(rtmp)))
                }
            }
            (Ty::Box(inner_chk), "replace" | "set") if args.len() == 1 => {
                let box_place = self.materialize_place(bc, base, true, span);
                let view = self.buffer_view(bc, box_place, true, span);
                let idx0 = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(idx0),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                    span,
                });
                let elem_place = Place::local(view).index(idx0);
                let inner_ty = self.lower_checked_ty(inner_chk);
                let val = self.lower_expr(bc, &args[0].value);
                mark_moved_expr(bc, &args[0].value);
                let swap_tmp = bc.new_temp(inner_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(swap_tmp),
                    rvalue: Rvalue::Use(val),
                    span,
                });
                bc.emit(Statement::Swap {
                    a: elem_place,
                    b: Place::local(swap_tmp),
                    span,
                });
                if method == "replace" {
                    Some(Operand::Move(Place::local(swap_tmp)))
                } else {
                    bc.emit(Statement::Drop {
                        place: Place::local(swap_tmp),
                        span,
                    });
                    Some(Operand::Const(ConstValue::Unit))
                }
            }
            (Ty::Box(inner_chk), "into_inner") if args.is_empty() => {
                let raw_place = self.materialize_place(bc, base, true, span);
                let box_ty = self.place_ty(&bc.func, &raw_place);
                let owned_tmp = bc.new_temp(box_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(owned_tmp),
                    rvalue: Rvalue::Use(Operand::Move(raw_place)),
                    span,
                });
                let box_place = Place::local(owned_tmp);
                mark_moved_expr(bc, base);
                let inner_ty = self.lower_checked_ty(inner_chk);
                let (_, tid) = self.buffer_for_elem(inner_ty.clone());
                let idx0 = Operand::Const(ConstValue::U32(0));
                let handle = bc.value(
                    Type::Handle(tid),
                    Rvalue::TableHandleAt {
                        table: box_place.clone(),
                        dense_index: idx0,
                    },
                    span,
                );
                let out = bc.new_temp(inner_ty, span);
                bc.emit(Statement::TableTake {
                    table: box_place,
                    handle,
                    swap: true,
                    dst: Place::local(out),
                    span,
                });
                Some(Operand::Move(Place::local(out)))
            }
            (Ty::Shared(inner_chk), "clone" | "get" | "ref_count" | "downgrade") if args.is_empty() => {
                let inner_ty = self.lower_checked_ty(inner_chk);
                let sid = self.ensure_shared_struct(inner_ty.clone());
                let (op, ret_ty) = match method {
                    "clone" => (SharedOp::Clone, Type::Struct(sid)),
                    "get" => {
                        let rty = if self.module.is_type_copy(&inner_ty) {
                            inner_ty.clone()
                        } else {
                            Type::Ref {
                                mutable: false,
                                inner: Box::new(inner_ty.clone()),
                            }
                        };
                        (SharedOp::Get, rty)
                    }
                    "downgrade" => {
                        let wid = self.ensure_weak_struct(inner_ty.clone());
                        (SharedOp::WeakDowngrade, Type::Struct(wid))
                    }
                    _ => (SharedOp::RefCount, Type::U64),
                };
                let stub = self.ensure_shared_stub(&inner_ty, op);
                let recv_place = self.materialize_place(bc, base, false, span);
                let recv = self.copy_carrier(bc, &recv_place, sid, span);
                let dst = (ret_ty != Type::Unit).then(|| bc.new_temp(ret_ty, span));
                let next_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                    callee: Operand::FuncRef(stub),
                    args: vec![recv],
                    dst: dst.map(Place::local),
                    next: next_bb,
                    span,
                });
                bc.cur_block = next_bb;
                Some(
                    dst.map(|d| self.read_place_op(&bc.func, Place::local(d)))
                        .unwrap_or(Operand::Const(ConstValue::Unit)),
                )
            }
            (Ty::Weak(inner_chk), "clone" | "strong_count" | "weak_count" | "upgrade") if args.is_empty() => {
                let inner_ty = self.lower_checked_ty(inner_chk);
                let sid = self.ensure_shared_struct(inner_ty.clone());
                let wid = self.ensure_weak_struct(inner_ty.clone());
                let recv_place = self.materialize_place(bc, base, false, span);
                let recv = self.copy_carrier(bc, &recv_place, wid, span);
                if method == "upgrade" {
                    let stub = self.ensure_shared_stub(&inner_ty, SharedOp::WeakUpgrade);
                    let handle_tmp = bc.new_temp(Type::U64, span);
                    let call_next = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                        callee: Operand::FuncRef(stub),
                        args: vec![recv],
                        dst: Some(Place::local(handle_tmp)),
                        next: call_next,
                        span,
                    });
                    bc.cur_block = call_next;
                    let eid = self.ensure_option_enum(Type::Struct(sid));
                    let out = bc.new_temp(Type::Enum(eid), span);
                    let alive = bc.value(
                        Type::Bool,
                        Rvalue::BinaryOp {
                            op: BinOp::Ne,
                            lhs: Operand::copy_local(handle_tmp),
                            rhs: Operand::Const(ConstValue::U64(0)),
                        },
                        span,
                    );
                    let some_bb = bc.func.add_block();
                    let none_bb = bc.func.add_block();
                    let join_bb = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                        cond: alive,
                        then_block: some_bb,
                        else_block: none_bb,
                        span,
                    });
                    bc.cur_block = some_bb;
                    let sh_tmp = bc.new_temp(Type::Struct(sid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(sh_tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Struct(sid),
                            operands: vec![Operand::copy_local(handle_tmp)],
                        },
                        span,
                    });
                    bc.emit(Statement::Assign {
                        place: Place::local(out),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum { enum_id: eid, variant: 1 },
                            operands: vec![Operand::Move(Place::local(sh_tmp))],
                        },
                        span,
                    });
                    bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                    bc.cur_block = none_bb;
                    bc.emit(Statement::Assign {
                        place: Place::local(out),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum { enum_id: eid, variant: 0 },
                            operands: Vec::new(),
                        },
                        span,
                    });
                    bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                    bc.cur_block = join_bb;
                    return Some(Operand::Move(Place::local(out)));
                }
                let (op, ret_ty) = match method {
                    "clone" => (SharedOp::WeakClone, Type::Struct(wid)),
                    "strong_count" => (SharedOp::WeakStrongCount, Type::U64),
                    _ => (SharedOp::WeakWeakCount, Type::U64),
                };
                let stub = self.ensure_shared_stub(&inner_ty, op);
                let dst = bc.new_temp(ret_ty, span);
                let next_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                    callee: Operand::FuncRef(stub),
                    args: vec![recv],
                    dst: Some(Place::local(dst)),
                    next: next_bb,
                    span,
                });
                bc.cur_block = next_bb;
                Some(self.read_place_op(&bc.func, Place::local(dst)))
            }
            (Ty::DynTrait(tid) | Ty::BoxDyn(tid), _) => {
                let owned = matches!(base_chk, Ty::BoxDyn(_));
                let tr = self.hir.traits.get(tid)?.clone();
                let mi = tr.methods.iter().position(|mid| self.hir.fns[mid].name == method)?;
                let (slot_params, slot_ret) = self.trait_method_sig(*tid, mi);
                let slot = self.alloc_slot(
                    SlotKey::TraitMethod { trait_id: *tid, method_idx: mi },
                    slot_params.clone(),
                    slot_ret.clone(),
                );
                let fat_sid = self.ensure_fat_struct(*tid, owned);
                let stub = self.ensure_fat_call_stub(fat_sid, slot, &slot_params, &slot_ret, false);
                let recv_place = self.materialize_place(bc, base, false, span);
                let recv = self.copy_carrier(bc, &recv_place, fat_sid, span);
                let mut call_args = Vec::with_capacity(1 + args.len());
                call_args.push(recv);
                call_args.extend(self.lower_function_arguments(bc, &slot_params, args, span));
                Some(self.emit_direct_call(bc, stub, call_args, span))
            }
            _ => None,
        }
    }

    /// Lowers a stored/returned closure literal into a heap fat pointer (`Fn`/`FnMut`/`FnOnce`).
    pub(super) fn lower_closure_value(
        &mut self,
        bc: &mut BodyCtx,
        params: &[(ParamMode, HirPattern, Option<HirType>)],
        body: &HirExpr,
        sig: ClosureSig<'_>,
        span: MirSpan,
    ) -> Operand {
        let kind = sig.kind;
        let param_chk = sig.params;
        let ret_chk = sig.ret;
        let slot_params: Vec<Type> = param_chk
            .iter()
            .map(|(m, t)| {
                let inner = self.lower_checked_ty(t);
                abi_param_ty(&self.module, *m, inner)
            })
            .collect();
        let slot_ret = self.lower_checked_ty(ret_chk);
        let fat_sid = self.ensure_closure_struct(slot_params.clone(), slot_ret.clone());
        let slot = self.alloc_slot(
            SlotKey::ClosureCall { params: slot_params.clone(), ret: slot_ret.clone() },
            slot_params.clone(),
            slot_ret.clone(),
        );

        let mut bound: Vec<HirLocal> = Vec::new();
        for (_, pat, _) in params {
            collect_pattern_locals(pat, &mut bound);
        }
        let mut free_hls: Vec<HirLocal> = Vec::new();
        collect_free_locals_expr(body, &bound, &mut free_hls);
        let mut mut_free_hls: Vec<HirLocal> = Vec::new();
        collect_mut_free_locals_expr(body, &bound, &mut mut_free_hls);

        // Pack captured outer locals into a dedicated env struct (Copy values snapshot, owned values move).
        let mut env_fields: Vec<FieldDef> = Vec::new();
        let mut env_ops: Vec<Operand> = Vec::new();
        let mut cap_entries: Vec<(HirLocal, Type)> = Vec::new();
        for hl in &free_hls {
            let Some(&outer_ml) = bc.locals.get(hl) else { continue };
            let mut outer_place = Place::local(outer_ml);
            if bc.is_ref_param.get(&outer_ml).copied().unwrap_or(false) {
                outer_place = outer_place.deref();
            }
            let cty = self.place_ty(&bc.func, &outer_place);
            let op = if self.module.is_type_copy(&cty) {
                Operand::Copy(outer_place)
            } else {
                let v = self.read_place_op(&bc.func, outer_place);
                bc.moved_owned.insert(outer_ml);
                v
            };
            let frozen_ml = bc.value_local(op, cty.clone(), span);
            let frozen = if self.module.is_type_copy(&cty) {
                Operand::Copy(Place::local(frozen_ml))
            } else {
                Operand::Move(Place::local(frozen_ml))
            };
            env_fields.push(FieldDef {
                name: format!("c{}", env_ops.len()),
                ty: cty.clone(),
                span,
                default_value: None,
            });
            env_ops.push(frozen);
            cap_entries.push((*hl, cty));
        }

        let env_is_empty = env_ops.is_empty();
        let env_sid = self.module.add_struct(StructDef {
            id: StructId(0),
            name: format!("__Env_{}", self.synth_counter),
            fields: env_fields,
            is_copy: env_is_empty,
            is_world: false,
            span,
        });
        let env_ty = Type::Struct(env_sid);
        let env_local = bc.new_temp(env_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(env_local),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(env_sid),
                operands: env_ops,
            },
            span,
        });

        let env_is_mut = kind == ClosureKind::FnMut || !mut_free_hls.is_empty();
        let wrap_name = format!("__closure_call_{}", self.synth_counter);
        self.synth_counter += 1;
        let mut wfn = Function::new(wrap_name, slot_ret.clone(), span);
        let env_param = wfn.add_param(
            "env",
            Type::Ref { mutable: env_is_mut, inner: Box::new(env_ty.clone()) },
            true,
            span,
        );
        let entry = wfn.add_block();
        wfn.entry_block = entry;
        let mut wbc = BodyCtx::empty(wfn, entry);
        wbc.is_ref_param.insert(env_param, true);
        wbc.owned_scopes.push(Vec::new());
        for (i, pty) in slot_params.iter().enumerate() {
            let is_ref = matches!(pty, Type::Ref { .. });
            let pname = params
                .get(i)
                .and_then(|(_, p, _)| match &p.kind {
                    slime_hir::HirPatternKind::Binding { name, .. } => Some(name.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| format!("_p{i}"));
            let ml = wbc.func.add_param(pname, pty.clone(), is_ref, span);
            if is_ref {
                wbc.is_ref_param.insert(ml, true);
            }
            if let Some((_, pat, _)) = params.get(i) {
                if let slime_hir::HirPatternKind::Binding { local, .. } = &pat.kind {
                    wbc.locals.insert(*local, ml);
                }
            }
        }
        // Alias captured HIR locals to fields of `*env` (reading Copy/non-Copy or mutating in place!).
        for (fi, (hl, cty)) in cap_entries.iter().enumerate() {
            let mut_cap = env_is_mut && mut_free_hls.contains(hl);
            let field_place = Place::local(env_param).deref().field(fi as u32);
            let ref_ty = Type::Ref { mutable: mut_cap, inner: Box::new(cty.clone()) };
            let rml = wbc.new_temp(ref_ty, span);
            wbc.emit(Statement::Assign {
                place: Place::local(rml),
                rvalue: Rvalue::Borrow { mutable: mut_cap, place: field_place },
                span,
            });
            wbc.is_ref_param.insert(rml, true);
            wbc.locals.insert(*hl, rml);
        }
        let body_val = self.lower_expr_coerced(
            &mut wbc,
            body,
            &slot_ret,
            span,
        );
        if !wbc.terminated {
            mark_moved_expr(&mut wbc, body);
            self.emit_pop_owned_scope(&mut wbc, span);
            wbc.func.block_mut(wbc.cur_block).set_term(Terminator::Return {
                value: if slot_ret == Type::Unit {
                    Operand::Const(ConstValue::Unit)
                } else {
                    body_val
                },
                span,
            });
        }
        wbc.func.needs = self.helper_needs(&wbc.func);
        let wrap_fid = self.module.add_function(wbc.func);

        let mut methods: Vec<FuncId> = Vec::with_capacity(slot as usize + 1);
        for s in 0..slot {
            methods.push(self.ensure_slot_trap_fn(s));
        }
        methods.push(wrap_fid);
        let drop_fn = if env_is_empty {
            None
        } else if t10_owned_contains(&self.module, &env_ty) || self.module.type_needs_drop(&env_ty) {
            let env_fields: Vec<(u32, Type)> = self.module.structs[env_sid.index()]
                .fields
                .iter()
                .enumerate()
                .map(|(i, f)| (i as u32, f.ty.clone()))
                .collect();
            let idx = self.synth_counter;
            self.synth_counter += 1;
            let mut f = Function::new(format!("__t10_env_drop_{idx}"), Type::Unit, span);
            let p_ml = f.add_param(
                "p",
                Type::Ref { mutable: true, inner: Box::new(env_ty.clone()) },
                true,
                span,
            );
            let bb = f.add_block();
            f.entry_block = bb;
            let mut dbc = BodyCtx::empty(f, bb);
            dbc.is_ref_param.insert(p_ml, true);
            for (fi, fty) in env_fields {
                let fp = Place::local(p_ml).deref().field(fi);
                if t10_owned_contains(&self.module, &fty) {
                    self.emit_t10_drop_place(&mut dbc, fp.clone(), &fty, span);
                }
                if self.module.type_needs_drop(&fty) {
                    dbc.emit(Statement::Drop { place: fp, span });
                }
            }
            if !dbc.terminated {
                dbc.func.block_mut(dbc.cur_block).set_term(Terminator::Return {
                    value: Operand::Const(ConstValue::Unit),
                    span,
                });
            }
            Some(self.module.add_function(dbc.func))
        } else {
            None
        };
        let vt_id = self.module.add_vtable(VtableDef {
            id: VtableId(0),
            concrete_ty: env_ty.clone(),
            drop_fn,
            methods,
        });
        let dst = bc.new_temp(Type::Struct(fat_sid), span);
        // Always route through FatPtrMake so shake keeps/remaps `vt_id`;
        // backends emit data word `0` with zero allocation for empty no-drop envs.
        let make_fid = self.ensure_fat_make_stub(fat_sid, vt_id, &env_ty, true);
        let next_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(make_fid),
            args: vec![Operand::Move(Place::local(env_local))],
            dst: Some(Place::local(dst)),
            next: next_bb,
            span,
        });
        bc.cur_block = next_bb;
        self.read_place_op(&bc.func, Place::local(dst))
    }

    /// Lowers calling a stored `Fn` / `FnMut` / `FnOnce` value via `FatPtrCall`.
    pub(super) fn lower_closure_call(
        &mut self,
        bc: &mut BodyCtx,
        callee: &HirExpr,
        sig: ClosureSig<'_>,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let recv_src = if sig.kind == ClosureKind::FnOnce {
            let v = self.lower_expr(bc, callee);
            mark_moved_expr(bc, callee);
            Err(v)
        } else {
            Ok(self.materialize_place(bc, callee, sig.kind == ClosureKind::FnMut, span))
        };
        self.emit_closure_call(bc, sig, recv_src, args, span)
    }

    /// Lowers a direct operator-trait call (`Add`, `Sub`, `Mul`, `Div`, `Neg`, `Index`).
    pub(super) fn lower_op_trait_call(
        &mut self,
        bc: &mut BodyCtx,
        call_hir_id: HirId,
        recv_expr: &HirExpr,
        extra_args: &[&HirExpr],
        method: &str,
        span: MirSpan,
    ) -> Option<Operand> {
        let &trait_id = self.check.call_trait_ids.get(&call_hir_id)?;
        let recv_chk = self
            .check
            .expr_types
            .get(&recv_expr.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))?;
        let Ty::Named(did, _) = recv_chk else { return None };
        let fn_id = self
            .hir
            .all_trait_impl_methods
            .get(&(did, method.to_owned()))?
            .iter()
            .find(|c| c.trait_id == trait_id)
            .map(|c| c.fn_id)?;
        let fid = self.lookup_func(&fn_id)?;
        let sig_params: Vec<Type> = self.module.functions[fid.index()]
            .locals[..self.module.functions[fid.index()].param_count]
            .iter()
            .map(|l| l.ty.clone())
            .collect();
        let mut call_args = Vec::with_capacity(1 + extra_args.len());
        let mut wv = HashMap::new();
        let (_, r_op, _) = self.lower_call_operand(
            bc,
            recv_expr,
            ParamMode::Read,
            sig_params.first(),
            None,
            &mut wv,
            None,
            span,
        );
        call_args.push(r_op);
        for (i, arg) in extra_args.iter().enumerate() {
            let expected = sig_params.get(i + 1);
            let (_, a_op, _) = self.lower_call_operand(
                bc,
                arg,
                ParamMode::Read,
                expected,
                None,
                &mut wv,
                None,
                span,
            );
            call_args.push(a_op);
        }
        Some(self.emit_direct_call(bc, fid, call_args, span))
    }
}
