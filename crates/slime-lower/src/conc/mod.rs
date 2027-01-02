//! T12 MIR lowering: `AtomicU64`, `AtomicBool`, `Chan<T>`, `Lock<T>`, structured
//! `tasks { spawn { ... }; ... }` scopes, and deterministic binary chunk-tree `par for` reductions.

use std::collections::HashMap;

use slime_check::Ty;
use slime_hir::{
    BuiltinSym, HirBlock, HirCallArg, HirExpr, HirExprKind, HirPatternKind, HirStmtKind,
    LocalId as HirLocal, Resolution,
};
use slime_mir::{
    AggregateKind, BinOp, ConstValue, FieldDef, FuncId, Function, LocalId, MirIntrinsic, Operand,
    Place, Rvalue, Span as MirSpan, Statement, StructDef, StructId, Terminator, Type,
};

use crate::mir_lower::{
    collect_free_locals_expr, BodyCtx, MirLowerCtx,
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ConcKind {
    AtomicU64,
    AtomicBool,
    Chan,
    Lock(Type),
}

#[derive(Default)]
pub(crate) struct T12State {
    stubs: HashMap<String, FuncId>,
    handle_tags: HashMap<Ty, u32>,
    /// Partial row carriers contain only the projected fields, in view order.
    pub(super) projected_rows: HashMap<StructId, Vec<u32>>,
}

pub(crate) mod channels;
pub(crate) mod tasks;
pub(crate) mod par;
mod forks;
pub(crate) mod env;

impl<'a> MirLowerCtx<'a> {
    pub(super) fn get_or_add_conc_stub(
        &mut self,
        key: String,
        params: Vec<(&str, Type, bool)>,
        ret: Type,
        intr: MirIntrinsic,
        span: MirSpan,
    ) -> FuncId {
        if let Some(&fid) = self.t12.stubs.get(&key) {
            return fid;
        }
        let mut f = Function::new(key.clone(), ret, span);
        for (pn, pt, is_ref) in params {
            f.add_param(pn, pt, is_ref, span);
        }
        f.intrinsic = Some(intr);
        let fid = self.module.add_function(f);
        self.t12.stubs.insert(key, fid);
        fid
    }

    fn call_stub(
        &mut self,
        bc: &mut BodyCtx,
        fid: FuncId,
        args: Vec<Operand>,
        ret_ty: Type,
        span: MirSpan,
    ) -> Operand {
        let dst = (ret_ty != Type::Unit).then(|| bc.new_temp(ret_ty, span));
        let next_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(fid),
            args,
            dst: dst.map(Place::local),
            next: next_bb,
            span,
        });
        bc.cur_block = next_bb;
        dst.map(|d| self.read_place_op(&bc.func, Place::local(d)))
            .unwrap_or(Operand::Const(ConstValue::Unit))
    }

    pub(super) fn track_conc_local(&mut self, bc: &mut BodyCtx, hl_ty: Option<&Ty>, ml: LocalId) {
        let kind = match hl_ty {
            Some(Ty::AtomicU64) => ConcKind::AtomicU64,
            Some(Ty::AtomicBool) => ConcKind::AtomicBool,
            Some(Ty::Chan(_)) => ConcKind::Chan,
            Some(Ty::Lock(elem)) => ConcKind::Lock(self.lower_checked_ty(elem)),
            _ => return,
        };
        bc.conc_locals.insert(ml, kind);
        if let Some(frame) = bc.owned_scopes.last_mut() {
            frame.push(ml);
        }
    }

    pub(super) fn emit_conc_drop_local(&mut self, bc: &mut BodyCtx, ml: LocalId, span: MirSpan) -> bool {
        let Some(kind) = bc.conc_locals.get(&ml).cloned() else {
            return false;
        };
        let fid = self.conc_drop_fn(&kind, span);
        let _ = self.call_stub(bc, fid, vec![Operand::copy_local(ml)], Type::Unit, span);
        true
    }

    fn conc_drop_fn(&mut self, kind: &ConcKind, span: MirSpan) -> FuncId {
        let (name, intr) = match kind {
            ConcKind::AtomicU64 => ("__conc_au64_drop".to_owned(), MirIntrinsic::AtomicU64Drop),
            ConcKind::AtomicBool => ("__conc_abool_drop".to_owned(), MirIntrinsic::AtomicBoolDrop),
            ConcKind::Chan => ("__conc_chan_drop".to_owned(), MirIntrinsic::ChanDrop),
            ConcKind::Lock(elem_ty) => {
                let drop_fn = self.ensure_value_drop_fn(elem_ty);
                let name = format!("__conc_lock_drop_{}", Self::chan_stub_suffix(elem_ty));
                (name, MirIntrinsic::LockDrop { elem_ty: elem_ty.clone(), drop_fn })
            }
        };
        self.get_or_add_conc_stub(name, vec![("h", Type::U64, false)], Type::Unit, intr, span)
    }

    // Scope ownership is erased for handles in MIR. Retain the same order and
    // move exclusions as emit_all_owned_drops for a failure inside a callee.
    pub(super) fn record_call_cleanup(&mut self, bc: &mut BodyCtx, span: MirSpan) {
        for &local in bc.owned_scopes.iter().flatten().rev() {
            if bc.moved_owned.contains(&local) {
                continue;
            }
            let drop_fn = if let Some(kind) = bc.conc_locals.get(&local).cloned() {
                self.conc_drop_fn(&kind, span)
            } else {
                let ty = &bc.func.locals[local.index()].ty;
                let Some(drop_fn) = self.ensure_t10_drop_fn(ty) else { continue };
                drop_fn
            };
            bc.func.call_cleanup.entry(bc.cur_block).or_default().push((local, drop_fn));
        }
    }

    fn chan_stub_suffix(ty: &Type) -> String {
        match ty {
            Type::Table(e) => format!("tbl_{}", e.0),
            Type::Struct(s) => format!("s_{}", s.0),
            Type::Enum(e) => format!("e_{}", e.0),
            Type::Array(inner, n) => format!("arr_{}_{n}", Self::chan_stub_suffix(inner)),
            Type::Tuple(ts) => {
                let parts: Vec<String> = ts.iter().map(Self::chan_stub_suffix).collect();
                format!("tup_{}", parts.join("_"))
            }
            _ => crate::mir_lower::short_ty_name(ty),
        }
    }

    fn alloc_chan_slot(&mut self, bc: &mut BodyCtx, elem_chk: &Ty, elem_ty: &Type, span: MirSpan) -> LocalId {
        let mut seen = std::collections::HashSet::new();
        let init = self
            .build_default_operand(bc, elem_chk, span, &mut seen)
            .unwrap_or_else(|| crate::mir_lower::default_const_for_type(elem_ty));
        bc.value_local(init, elem_ty.clone(), span)
    }
}

pub(crate) struct EnvCap {
    hl: Option<HirLocal>,
    ty: Type,
    op: Operand,
}

pub(crate) struct EnvField {
    hl: Option<HirLocal>,
    ty: Type,
    implicit_ref: bool,
}

pub(crate) struct PackedEnv {
    env_sid: StructId,
    sh_sid: StructId,
    sh_local: LocalId,
    ctx_u64: Operand,
    get_fid: FuncId,
    drop_fid: FuncId,
    fields: Vec<EnvField>,
    clock_field: Option<usize>,
}

pub(crate) enum LoSource {
    Const(u64),
    Ctx,
    EnvSlot,
}

fn par_binders(binders: &[(bool, slime_hir::HirPattern)]) -> (Option<HirLocal>, Option<HirLocal>) {
    let binding = |pat: &slime_hir::HirPattern| match &pat.kind {
        HirPatternKind::Binding { local, .. } => Some(*local),
        _ => None,
    };
    match binders {
        [(_, index), (_, item)] => (binding(index), binding(item)),
        [(_, item)] => (None, binding(item)),
        _ => (None, None),
    }
}

pub(crate) enum ParLeafMode {
    Fork {
        world: HirLocal,
        ordinal: HirLocal,
        retain_world: bool,
    },
    Range {
        idx_binder: Option<HirLocal>,
        item_binder: Option<HirLocal>,
        binder_ty: Type,
        lo_source: LoSource,
    },
    Seq {
        idx_binder: Option<HirLocal>,
        item_binder: Option<HirLocal>,
    },
}

pub(crate) struct ParWriteSpec {
    write_fields: Vec<u32>,
    index_base: slime_mir::ParIndexBase,
    binder_signed_i32: bool,
}

pub(crate) struct ParReduceSpec<'a> {
    len_u64: Operand,
    ctx_op: Operand,
    single_u64: Option<HirLocal>,
    env: Option<PackedEnv>,
    body: &'a HirBlock,
    elem_ty: Type,
    is_float: bool,
    zero: ConstValue,
    mode: ParLeafMode,
    writes: Option<ParWriteSpec>,
}

pub(crate) struct ParRange<'a> {
    binders: &'a [(bool, slime_hir::HirPattern)],
    lo_e: &'a HirExpr,
    hi_e: &'a HirExpr,
    inclusive: bool,
    body: &'a HirBlock,
    elem_ty: Type,
    is_float: bool,
    zero: ConstValue,
}

fn dedup_outer_locals(bc: &BodyCtx, free: Vec<HirLocal>) -> Vec<HirLocal> {
    let mut out = Vec::new();
    for hl in free {
        if bc.locals.contains_key(&hl) && !out.contains(&hl) {
            out.push(hl);
        }
    }
    out
}

fn unwrap_spawn_expr(e: &HirExpr) -> Option<&HirExpr> {
    if let HirExprKind::Call { callee, args, .. } = &e.kind {
        if matches!(&callee.kind, HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::FnSpawn), .. }) {
            return args.first().map(|a| match &a.value.kind {
                HirExprKind::Closure { body, .. } => body.as_ref(),
                _ => &a.value,
            });
        }
    }
    None
}
