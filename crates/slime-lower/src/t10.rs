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
    collect_free_locals_expr, collect_pattern_locals,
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
    pub(super) once_getters: HashMap<DefId, FuncId>,
    once_counter: u32,
    pub(super) once_lock_structs: HashMap<Type, StructId>,
    once_lock_stubs: HashMap<(StructId, once_lock::OnceLockOp), FuncId>,
    pub(super) fat_clone_stubs: HashMap<StructId, FuncId>,
    pub(super) value_drop_fns: HashMap<Type, FuncId>,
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
                || module.once_lock_structs.contains_key(sid)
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

    pub(super) fn closure_sig_for_struct(&self, sid: StructId) -> Option<(Vec<Type>, Type)> {
        self.t10
            .closure_structs
            .iter()
            .find(|(_, &s)| s == sid)
            .map(|(k, _)| k.clone())
    }

    /// Lowers an `@once const` item into a lazy initializer function, optional drop
    /// helper, and a `MirIntrinsic::OnceGet` getter stub.
    pub(super) fn ensure_once_getter(&mut self, did: DefId) -> FuncId {
        if let Some(&fid) = self.t10.once_getters.get(&did) {
            return fid;
        }
        let c = self.hir.consts[&did].clone();
        let id = self.t10.once_counter;
        self.t10.once_counter += 1;
        let span = Self::mir_span(c.span);
        let saved_type_args = std::mem::take(&mut self.type_args);
        let elem_ty = self.lower_hir_type(&c.ty);
        let is_copy = self.module.is_type_copy(&elem_ty);
        let ret_ty = if is_copy {
            elem_ty.clone()
        } else {
            Type::Ref { mutable: false, inner: Box::new(elem_ty.clone()) }
        };
        // Reserve both stub and init FuncIds before lowering the body so cyclic
        // `@once` references terminate lowering and trap at runtime.
        let mut init_stub = Function::new(format!("__once_init_{id}"), elem_ty.clone(), span);
        init_stub.blocks.clear();
        let init_fid = self.module.add_function(init_stub);
        let mut getter = Function::new(format!("__once_get_{id}"), ret_ty, span);
        getter.intrinsic = Some(MirIntrinsic::OnceGet {
            id,
            init_fn: init_fid,
            elem_ty: elem_ty.clone(),
            drop_fn: None,
        });
        let getter_fid = self.module.add_function(getter);
        self.t10.once_getters.insert(did, getter_fid);

        let mut init_fn = Function::new(format!("__once_init_{id}"), elem_ty.clone(), span);
        let entry = init_fn.add_block();
        init_fn.entry_block = entry;
        let mut ibc = BodyCtx::empty(init_fn, entry);
        ibc.owned_scopes.push(Vec::new());
        let val = if let Some(ref expr) = c.value {
            let v = self.lower_expr_coerced(&mut ibc, expr, &elem_ty, span);
            mark_moved_expr(&mut ibc, expr);
            v
        } else {
            super::default_const_for_type(&elem_ty)
        };
        if !ibc.terminated {
            if let Operand::Move(p) | Operand::Copy(p) = &val {
                if p.is_plain_local() {
                    mark_moved_local(&mut ibc, p.local);
                }
            }
            self.emit_all_owned_drops(&mut ibc, span);
            ibc.func.block_mut(ibc.cur_block).set_term(Terminator::Return {
                value: if elem_ty == Type::Unit { Operand::Const(ConstValue::Unit) } else { val },
                span,
            });
        }
        ibc.func.needs = self.helper_needs(&ibc.func);
        ibc.func.id = init_fid;
        self.module.functions[init_fid.index()] = ibc.func;
        let drop_fn = self.ensure_t10_drop_fn(&elem_ty);
        self.module.functions[getter_fid.index()].intrinsic = Some(MirIntrinsic::OnceGet {
            id,
            init_fn: init_fid,
            elem_ty,
            drop_fn,
        });
        self.type_args = saved_type_args;
        getter_fid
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
            Type::Struct(sid) if self.module.once_lock_structs.contains_key(sid) => {
                let inner_ty = self.module.once_lock_structs[sid].clone();
                let stub = self.ensure_once_lock_stub(&inner_ty, once_lock::OnceLockOp::Drop);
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

#[path = "t10/closures.rs"]
mod closures;
#[path = "t10/once_lock.rs"]
mod once_lock;
pub(super) use closures::ClosureSig;
