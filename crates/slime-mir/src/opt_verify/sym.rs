//! Independent path-sensitive symbolic executor for before/after MIR functions.
//!
//! Handles acyclic functions (including inlined callees, specialized callees,
//! and cold-outlined helpers expanded cleanly), exact memory/ref aliasing,
//! ordered observable events (`Print`, `WriteGlobal`, `Drop`, `CapabilityCall`,
//! `Alloc`, `Call`, collection mutations), and exact trap guards/order.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{
    BinOp, CastKind, ConstValue, Function, Module, Operand, Place, PrintFormat, Projection, Rvalue,
    Statement, Terminator, UnOp,
};
use crate::opt_verify::smt::{type_key, SymArena, SymConst, SymEvent, SymExpr, SymId, SymOutcome};
use crate::types::{BlockId, FuncId, LocalId, TrapCode, Type};

const MAX_PATHS: usize = 64;
const MAX_CALL_DEPTH: usize = 4;

/// Collected symbolic execution summary for one function.
#[derive(Clone, Debug)]
pub struct SymSummary {
    pub paths: Vec<(SymId, SymOutcome)>,
}

#[derive(Clone, Debug)]
enum CellTarget {
    Local(LocalId),
    Heap(u32),
}

#[derive(Clone, Debug)]
struct SymState {
    path: SymId,
    locals: BTreeMap<LocalId, SymId>,
    refs: BTreeMap<LocalId, CellTarget>,
    heap: BTreeMap<u32, SymId>,
    next_heap: u32,
    global_epoch: u32,
    effect_epoch: u32,
    next_opaque: u32,
    events: Vec<SymEvent>,
}

impl SymState {
    fn fresh_opaque(&mut self, arena: &mut SymArena, label: &str) -> SymId {
        let id = self.next_opaque;
        self.next_opaque += 1;
        arena.intern(SymExpr::Opaque {
            id,
            label: label.to_owned(),
        })
    }

    fn read_local(&self, arena: &mut SymArena, f: &Function, lid: LocalId) -> SymId {
        // Never return a stale borrow-time snapshot: resolve live target value for tracked refs!
        if let Some(target) = self.refs.get(&lid) {
            let inner = match target {
                CellTarget::Local(tl) if *tl != lid => self
                    .locals
                    .get(tl)
                    .copied()
                    .unwrap_or_else(|| self.uninit_sym(arena, f, *tl)),
                CellTarget::Heap(hid) => self.heap.get(hid).copied().unwrap_or_else(|| {
                    arena.intern(SymExpr::Opaque {
                        id: 2_000_000 + *hid,
                        label: format!("uninit_heap:{hid}"),
                    })
                }),
                CellTarget::Local(tl) => self.uninit_sym(arena, f, *tl),
            };
            return arena.intern(SymExpr::Aggregate {
                tag: "ref_val".into(),
                elems: vec![inner],
            });
        }
        if let Some(&v) = self.locals.get(&lid) {
            return v;
        }
        self.uninit_sym(arena, f, lid)
    }

    fn uninit_sym(&self, arena: &mut SymArena, f: &Function, lid: LocalId) -> SymId {
        let tk = f
            .locals
            .get(lid.index())
            .map(|l| type_key(&l.ty))
            .unwrap_or_else(|| "unit".into());
        arena.intern(SymExpr::Opaque {
            id: 1_000_000 + lid.0,
            label: format!("uninit:{}:{tk}", lid.0),
        })
    }

    fn invalidate_ref_targets(&mut self, arena: &mut SymArena, f: &Function, tag: &str) {
        let targets: Vec<CellTarget> = self.refs.values().cloned().collect();
        for target in targets {
            let tok = arena.intern(SymExpr::CallResult {
                callee_id: 0xffff_ffec,
                callee_name: tag.to_owned(),
                args: Vec::new(),
                epoch: self.effect_epoch,
                ty_key: match target {
                    CellTarget::Local(lid) => f
                        .locals
                        .get(lid.index())
                        .map(|l| type_key(&l.ty))
                        .unwrap_or_else(|| "unit".into()),
                    CellTarget::Heap(_) => "heap".into(),
                },
            });
            match target {
                CellTarget::Local(lid) => {
                    self.locals.insert(lid, tok);
                }
                CellTarget::Heap(hid) => {
                    self.heap.insert(hid, tok);
                }
            }
        }
    }

    fn invalidate_arg_refs(&mut self, arena: &mut SymArena, f: &Function, args: &[Operand], tag: &str) {
        for a in args {
            let (Operand::Copy(p) | Operand::Move(p)) = a else {
                continue;
            };
            if !p.is_plain_local() {
                continue;
            }
            let Some(target) = self.refs.get(&p.local).cloned() else {
                continue;
            };
            let tk = match target {
                CellTarget::Local(lid) => f
                    .locals
                    .get(lid.index())
                    .map(|l| type_key(&l.ty))
                    .unwrap_or_else(|| "unit".into()),
                CellTarget::Heap(_) => "heap".into(),
            };
            let tok = arena.intern(SymExpr::CallResult {
                callee_id: 0xffff_ffeb,
                callee_name: tag.to_owned(),
                args: Vec::new(),
                epoch: self.effect_epoch,
                ty_key: tk,
            });
            match target {
                CellTarget::Local(lid) => {
                    self.locals.insert(lid, tok);
                }
                CellTarget::Heap(hid) => {
                    self.heap.insert(hid, tok);
                }
            }
        }
    }

    fn read_place(&mut self, arena: &mut SymArena, f: &Function, place: &Place) -> Option<SymId> {
        if place.projections.is_empty() {
            return Some(self.read_local(arena, f, place.local));
        }
        if matches!(place.projections.as_slice(), [Projection::Deref]) {
            if let Some(target) = self.refs.get(&place.local).cloned() {
                return match target {
                    CellTarget::Local(lid) => Some(self.read_local(arena, f, lid)),
                    CellTarget::Heap(hid) => self.heap.get(&hid).copied(),
                };
            }
            // Unmapped deref: cannot prove aliasing soundly.
            return None;
        }
        if place.projections.iter().any(|p| matches!(p, Projection::Deref)) {
            return None;
        }
        let mut cur = self.read_local(arena, f, place.local);
        for proj in &place.projections {
            match proj {
                Projection::Field(idx) => {
                    cur = arena.make_extract(cur, *idx);
                }
                Projection::Index(idx_local) => {
                    let idx = self.read_local(arena, f, *idx_local);
                    cur = arena.intern(SymExpr::Index { base: cur, idx });
                }
                Projection::Deref => return None,
                Projection::Downcast(v) => {
                    cur = arena.intern(SymExpr::Extract { base: cur, idx: 0x8000_0000 | *v });
                }
            }
        }
        Some(cur)
    }

    fn write_place(&mut self, arena: &mut SymArena, f: &Function, place: &Place, val: SymId) -> bool {
        if place.projections.is_empty() {
            self.refs.remove(&place.local);
            self.locals.insert(place.local, val);
            return true;
        }
        if matches!(place.projections.as_slice(), [Projection::Deref]) {
            if let Some(target) = self.refs.get(&place.local).cloned() {
                match target {
                    CellTarget::Local(lid) => {
                        self.refs.remove(&lid);
                        self.locals.insert(lid, val);
                    }
                    CellTarget::Heap(hid) => {
                        self.heap.insert(hid, val);
                    }
                }
                return true;
            }
            // Unmapped deref write could alias any live local/heap cell.
            return false;
        }
        if place.projections.iter().any(|p| matches!(p, Projection::Deref)) {
            return false;
        }
        // Projected write encodes symbolic index values rather than raw LocalId names.
        let prev = self.locals.get(&place.local).copied().unwrap_or_else(|| arena.unit());
        let mut tag_parts = Vec::with_capacity(place.projections.len());
        let mut elems = vec![prev, val];
        for pr in &place.projections {
            match pr {
                Projection::Deref => return false,
                Projection::Field(i) => tag_parts.push(format!("F{i}")),
                Projection::Downcast(c) => tag_parts.push(format!("C{c}")),
                Projection::Index(il) => {
                    let idx_sym = self.read_local(arena, f, *il);
                    tag_parts.push("I".to_owned());
                    elems.push(idx_sym);
                }
            }
        }
        let updated = arena.intern(SymExpr::Aggregate {
            tag: format!("upd:{}", tag_parts.join(".")),
            elems,
        });
        self.locals.insert(place.local, updated);
        true
    }

    fn read_operand(&mut self, arena: &mut SymArena, f: &Function, op: &Operand) -> Option<SymId> {
        match op {
            Operand::Copy(p) | Operand::Move(p) => self.read_place(arena, f, p),
            Operand::Const(c) => Some(arena.from_mir_const(c)),
            Operand::FuncRef(fid) => Some(arena.intern(SymExpr::Const(SymConst::FuncRef(fid.0)))),
        }
    }
}

fn print_format_code(f: PrintFormat) -> u8 {
    match f {
        PrintFormat::Empty => 0,
        PrintFormat::Str => 1,
        PrintFormat::String => 2,
        PrintFormat::Bool => 3,
        PrintFormat::Signed => 4,
        PrintFormat::Unsigned => 5,
    }
}

fn has_cycle(f: &Function) -> bool {
    let n = f.blocks.len();
    let mut color = vec![0u8; n]; // 0=unvisited, 1=visiting, 2=done
    fn dfs(f: &Function, u: usize, color: &mut [u8]) -> bool {
        if u >= f.blocks.len() {
            return false;
        }
        if color[u] == 1 {
            return true;
        }
        if color[u] == 2 {
            return false;
        }
        color[u] = 1;
        for succ in f.blocks[u].terminator.successors() {
            if dfs(f, succ.index(), color) {
                return true;
            }
        }
        color[u] = 2;
        false
    }
    dfs(f, f.entry_block.index(), &mut color)
}

fn should_expand_callee(callee: &Function, is_after: bool, depth: usize) -> bool {
    if depth >= MAX_CALL_DEPTH || has_cycle(callee) {
        return false;
    }
    if callee.intrinsic.is_some()
        || callee.extern_c.is_some()
        || !callee.call_cleanup.is_empty()
        || !callee.trap_cleanup.is_empty()
        || callee.locals.iter().any(|l| l.ty.is_scoped_borrow())
    {
        return false;
    }
    // Always expand synthetic cold outlines and specializations on the after side,
    // and small single-block callees so inlining/specialization validate soundly!
    if is_after && (callee.name.starts_with("__cold_outline_") || callee.name.contains("__spec_")) {
        return true;
    }
    callee.blocks.len() == 1 && callee.blocks[0].stmts.len() <= 24
}

#[derive(Clone, Debug)]
struct SymExit {
    path: SymId,
    outcome: SymOutcome,
    heap: BTreeMap<u32, SymId>,
    next_heap: u32,
    global_epoch: u32,
    effect_epoch: u32,
    next_opaque: u32,
}

/// Symbolically executes `f` from its entry block with exact trap/event/drop semantics.
/// Returns `None` if the function contains loops or exceeds path limits (caller falls back
/// to bisimulation, Z3, or deterministic differential fuzzing).
pub fn execute_function_sym(
    module: &Module,
    f: &Function,
    arena: &mut SymArena,
    is_after: bool,
    expand_calls: bool,
) -> Option<SymSummary> {
    if has_cycle(f) || f.blocks.is_empty() {
        return None;
    }
    let mut init = SymState {
        path: arena.bool_const(true),
        locals: BTreeMap::new(),
        refs: BTreeMap::new(),
        heap: BTreeMap::new(),
        next_heap: 0,
        global_epoch: 0,
        effect_epoch: 0,
        next_opaque: 0,
        events: Vec::new(),
    };
    for (pi, decl) in f.locals.iter().enumerate().take(f.param_count) {
        let p = arena.intern(SymExpr::Param {
            index: pi,
            name: decl.name.clone(),
            ty_key: type_key(&decl.ty),
        });
        init.locals.insert(decl.id, p);
    }

    let mut out = Vec::new();
    let mut ok = true;
    run_block(
        module,
        f,
        f.entry_block,
        init,
        arena,
        is_after,
        expand_calls,
        0,
        &mut out,
        &mut ok,
    );
    if !ok || out.is_empty() {
        None
    } else {
        Some(SymSummary {
            paths: out.into_iter().map(|e| (e.path, e.outcome)).collect(),
        })
    }
}

fn emit_trap(
    state: &SymState,
    trap_cond: SymId,
    code: TrapCode,
    arena: &mut SymArena,
    out: &mut Vec<SymExit>,
) -> Option<SymId> {
    if arena.is_unsat_under(state.path, trap_cond) {
        return Some(state.path);
    }
    let trap_path = arena.make_and(state.path, trap_cond);
    if out.len() >= MAX_PATHS {
        return None;
    }
    out.push(SymExit {
        path: trap_path,
        outcome: SymOutcome::Trap {
            code,
            events: state.events.clone(),
        },
        heap: state.heap.clone(),
        next_heap: state.next_heap,
        global_epoch: state.global_epoch,
        effect_epoch: state.effect_epoch,
        next_opaque: state.next_opaque,
    });
    let not_trap = arena.make_not(trap_cond);
    let cont_path = arena.make_and(state.path, not_trap);
    if matches!(arena.get(cont_path), SymExpr::Const(SymConst::Bool(false))) {
        None
    } else {
        Some(cont_path)
    }
}

fn operand_ty(f: &Function, op: &Operand) -> Type {
    match op {
        Operand::Const(c) => c.ty(),
        Operand::Copy(p) | Operand::Move(p) => {
            verify::place_type_fallback(f, p)
        }
        Operand::FuncRef(_) => Type::Unit,
    }
}

fn default_scalar_sym(arena: &mut SymArena, ty: &Type) -> Option<SymId> {
    let c = match ty {
        Type::Unit => ConstValue::Unit,
        Type::Bool => ConstValue::Bool(false),
        Type::I32 => ConstValue::I32(0),
        Type::I64 => ConstValue::I64(0),
        Type::U32 => ConstValue::U32(0),
        Type::U64 => ConstValue::U64(0),
        Type::F32 => ConstValue::F32(0.0),
        Type::F64 => ConstValue::F64(0.0),
        Type::Vec2 => ConstValue::Vec2([0.0; 2]),
        Type::Vec3 => ConstValue::Vec3([0.0; 3]),
        Type::Vec4 => ConstValue::Vec4([0.0; 4]),
        Type::Mat4 => ConstValue::Mat4([0.0; 16]),
        _ => return None,
    };
    Some(arena.from_mir_const(&c))
}

#[allow(clippy::too_many_arguments)]
fn run_block(
    module: &Module,
    f: &Function,
    bid: BlockId,
    mut state: SymState,
    arena: &mut SymArena,
    is_after: bool,
    expand_calls: bool,
    depth: usize,
    out: &mut Vec<SymExit>,
    ok: &mut bool,
) {
    if !*ok || out.len() >= MAX_PATHS {
        *ok = false;
        return;
    }
    let Some(bb) = f.blocks.get(bid.index()) else {
        *ok = false;
        return;
    };

    for stmt in &bb.stmts {
        match stmt {
            Statement::Nop { .. }
            | Statement::StorageLive { .. }
            | Statement::StorageDead { .. } => {}
            Statement::Assert { cond, code, .. } => {
                let Some(cv) = state.read_operand(arena, f, cond) else {
                    *ok = false;
                    return;
                };
                let fail_cond = arena.make_not(cv);
                match emit_trap(&state, fail_cond, *code, arena, out) {
                    Some(cont) => state.path = cont,
                    None => return,
                }
            }
            Statement::Print { format, value, newline, .. } => {
                let v = match value {
                    Some(op) => match state.read_operand(arena, f, op) {
                        Some(id) => Some(id),
                        None => {
                            *ok = false;
                            return;
                        }
                    },
                    None => None,
                };
                state.events.push(SymEvent::Print {
                    format: print_format_code(*format),
                    newline: *newline,
                    value: v,
                });
            }
            Statement::WriteGlobal { global, value, .. } => {
                let Some(v) = state.read_operand(arena, f, value) else {
                    *ok = false;
                    return;
                };
                state.global_epoch += 1;
                state.events.push(SymEvent::WriteGlobal {
                    global: global.0,
                    value: v,
                });
            }
            Statement::Drop { place, .. } => {
                let Some(v) = state.read_place(arena, f, place) else {
                    *ok = false;
                    return;
                };
                let tk = f
                    .locals
                    .get(place.local.index())
                    .map(|l| type_key(&l.ty))
                    .unwrap_or_else(|| "unit".into());
                state.events.push(SymEvent::Drop { ty_key: tk, value: v });
            }
            Statement::CapabilityCall { cap, method, args, dst, .. } => {
                let mut sargs = Vec::with_capacity(args.len());
                for a in args {
                    let Some(sv) = state.read_operand(arena, f, a) else {
                        *ok = false;
                        return;
                    };
                    sargs.push(sv);
                }
                state.effect_epoch += 1;
                state.events.push(SymEvent::CapCall {
                    cap: cap.clone(),
                    method: method.clone(),
                    args: sargs.clone(),
                });
                if let Some(d) = dst {
                    let tk = f
                        .locals
                        .get(d.local.index())
                        .map(|l| type_key(&l.ty))
                        .unwrap_or_else(|| "unit".into());
                    let res = arena.intern(SymExpr::CallResult {
                        callee_id: 0xffff_fffe,
                        callee_name: format!("cap:{cap}.{method}"),
                        args: sargs,
                        epoch: state.effect_epoch,
                        ty_key: tk,
                    });
                    if !state.write_place(arena, f, d, res) {
                        *ok = false;
                        return;
                    }
                }
                state.invalidate_arg_refs(arena, f, args, &format!("cap:{cap}.{method}"));
            }
            Statement::Swap { a, b, .. } => {
                let (Some(va), Some(vb)) = (
                    state.read_place(arena, f, a),
                    state.read_place(arena, f, b),
                ) else {
                    *ok = false;
                    return;
                };
                if !state.write_place(arena, f, a, vb) || !state.write_place(arena, f, b, va) {
                    *ok = false;
                    return;
                }
            }
            Statement::Assign { place, rvalue, .. } => {
                if !eval_assign(module, f, place, rvalue, &mut state, arena, out, ok) {
                    return;
                }
            }
            // Collection mutations are modeled exhaustively with every operand and metadata flag.
            other => {
                state.effect_epoch += 1;
                let epoch = state.effect_epoch;
                let encoded = {
                    let mut read_p = |a: &mut SymArena, p: &Place| state.read_place(a, f, p);
                    encode_other_stmt(other, arena, f, &mut read_p)
                };
                let Some(eff) = encoded else {
                    *ok = false;
                    return;
                };
                if eff.invokes_callback {
                    state.global_epoch += 1;
                    state.invalidate_ref_targets(arena, f, &eff.tag);
                }
                state.events.push(SymEvent::MemEffect {
                    kind: eff.tag.clone(),
                    args: eff.args.clone(),
                });
                if let Some(cp) = eff.mut_place {
                    let tk = f
                        .locals
                        .get(cp.local.index())
                        .map(|l| type_key(&l.ty))
                        .unwrap_or_else(|| "unit".into());
                    let tok = arena.intern(SymExpr::CallResult {
                        callee_id: 0xffff_ffed,
                        callee_name: format!("mut:{}", eff.tag),
                        args: eff.args.clone(),
                        epoch,
                        ty_key: tk,
                    });
                    if !state.write_place(arena, f, cp, tok) {
                        *ok = false;
                        return;
                    }
                }
                if let Some(d) = eff.dst {
                    let tk = f
                        .locals
                        .get(d.local.index())
                        .map(|l| type_key(&l.ty))
                        .unwrap_or_else(|| "unit".into());
                    let tok = arena.intern(SymExpr::CallResult {
                        callee_id: 0xffff_ffef,
                        callee_name: eff.tag,
                        args: eff.args,
                        epoch,
                        ty_key: tk,
                    });
                    if !state.write_place(arena, f, d, tok) {
                        *ok = false;
                        return;
                    }
                }
            }
        }
    }

    match &bb.terminator {
        Terminator::Goto(next) => {
            run_block(module, f, *next, state, arena, is_after, expand_calls, depth, out, ok);
        }
        Terminator::Branch { cond, then_block, else_block, .. } => {
            let Some(cv) = state.read_operand(arena, f, cond) else {
                *ok = false;
                return;
            };
            let tpath = arena.make_and(state.path, cv);
            let ncv = arena.make_not(cv);
            let epath = arena.make_and(state.path, ncv);
            if !matches!(arena.get(tpath), SymExpr::Const(SymConst::Bool(false))) {
                let mut ts = state.clone();
                ts.path = tpath;
                run_block(module, f, *then_block, ts, arena, is_after, expand_calls, depth, out, ok);
            }
            if !matches!(arena.get(epath), SymExpr::Const(SymConst::Bool(false))) {
                let mut es = state;
                es.path = epath;
                run_block(module, f, *else_block, es, arena, is_after, expand_calls, depth, out, ok);
            }
        }
        Terminator::SwitchInt { discr, targets, otherwise, .. } => {
            let Some(dv) = state.read_operand(arena, f, discr) else {
                *ok = false;
                return;
            };
            let dty = operand_ty(f, discr);
            let tk = type_key(&dty);
            let mut rem = state.path;
            for (val, tb) in targets {
                let lit = match dty {
                    Type::I32 => arena.intern(SymExpr::Const(SymConst::I32(*val as i32))),
                    Type::I64 => arena.intern(SymExpr::Const(SymConst::I64(*val as i64))),
                    Type::U32 => arena.intern(SymExpr::Const(SymConst::U32(*val as u32))),
                    Type::Bool => arena.bool_const(*val != 0),
                    _ => arena.intern(SymExpr::Const(SymConst::U64(*val))),
                };
                let eq = arena.make_binop(BinOp::Eq, &tk, dv, lit);
                let bp = arena.make_and(rem, eq);
                if !matches!(arena.get(bp), SymExpr::Const(SymConst::Bool(false))) {
                    let mut bs = state.clone();
                    bs.path = bp;
                    run_block(module, f, *tb, bs, arena, is_after, expand_calls, depth, out, ok);
                }
                let neq = arena.make_not(eq);
                rem = arena.make_and(rem, neq);
            }
            if !matches!(arena.get(rem), SymExpr::Const(SymConst::Bool(false))) {
                let mut os = state;
                os.path = rem;
                run_block(module, f, *otherwise, os, arena, is_after, expand_calls, depth, out, ok);
            }
        }
        Terminator::Call { callee, args, dst, next, .. } => {
            let mut sargs = Vec::with_capacity(args.len());
            for a in args {
                let Some(sv) = state.read_operand(arena, f, a) else {
                    *ok = false;
                    return;
                };
                sargs.push(sv);
            }
            if expand_calls {
                if let Operand::FuncRef(cid) = callee {
                    if let Some(cf) = module.functions.get(cid.index()) {
                        if cf.param_count == sargs.len() && should_expand_callee(cf, is_after, depth) {
                            let mut cstate = SymState {
                                path: state.path,
                                locals: BTreeMap::new(),
                                refs: BTreeMap::new(),
                                heap: state.heap.clone(),
                                next_heap: state.next_heap,
                                global_epoch: state.global_epoch,
                                effect_epoch: state.effect_epoch,
                                next_opaque: state.next_opaque,
                                events: state.events.clone(),
                            };
                            for (pi, arg_v) in sargs.iter().enumerate() {
                                cstate.locals.insert(LocalId(pi as u32), *arg_v);
                            }
                            let mut callee_out = Vec::new();
                            let mut callee_ok = true;
                            run_block(
                                module,
                                cf,
                                cf.entry_block,
                                cstate,
                                arena,
                                is_after,
                                expand_calls,
                                depth + 1,
                                &mut callee_out,
                                &mut callee_ok,
                            );
                            if callee_ok && !callee_out.is_empty() {
                                for exit in callee_out {
                                    match exit.outcome {
                                        SymOutcome::Trap { code, events } => {
                                            out.push(SymExit {
                                                path: exit.path,
                                                outcome: SymOutcome::Trap { code, events },
                                                heap: exit.heap,
                                                next_heap: exit.next_heap,
                                                global_epoch: exit.global_epoch,
                                                effect_epoch: exit.effect_epoch,
                                                next_opaque: exit.next_opaque,
                                            });
                                        }
                                        SymOutcome::Unreachable { events } => {
                                            out.push(SymExit {
                                                path: exit.path,
                                                outcome: SymOutcome::Unreachable { events },
                                                heap: exit.heap,
                                                next_heap: exit.next_heap,
                                                global_epoch: exit.global_epoch,
                                                effect_epoch: exit.effect_epoch,
                                                next_opaque: exit.next_opaque,
                                            });
                                        }
                                        SymOutcome::Return { value, events } => {
                                            let mut ns = state.clone();
                                            ns.path = exit.path;
                                            ns.events = events;
                                            ns.heap = exit.heap;
                                            ns.next_heap = exit.next_heap;
                                            ns.global_epoch = exit.global_epoch;
                                            ns.effect_epoch = exit.effect_epoch;
                                            ns.next_opaque = exit.next_opaque;
                                            if let Some(d) = dst {
                                                if !ns.write_place(arena, f, d, value) {
                                                    *ok = false;
                                                    return;
                                                }
                                            }
                                            run_block(
                                                module,
                                                f,
                                                *next,
                                                ns,
                                                arena,
                                                is_after,
                                                expand_calls,
                                                depth,
                                                out,
                                                ok,
                                            );
                                        }
                                    }
                                }
                                return;
                            }
                        }
                    }
                }
            }
            let (cid, cname) = match callee {
                Operand::FuncRef(id) => (
                    id.0,
                    module
                        .functions
                        .get(id.index())
                        .map(|cf| cf.name.clone())
                        .unwrap_or_else(|| format!("fn_{}", id.0)),
                ),
                _ => (0xffff_fffd, "indirect".into()),
            };
            state.effect_epoch += 1;
            state.events.push(SymEvent::Call {
                callee_name: cname.clone(),
                args: sargs.clone(),
            });
            if let Some(d) = dst {
                let tk = f
                    .locals
                    .get(d.local.index())
                    .map(|l| type_key(&l.ty))
                    .unwrap_or_else(|| "unit".into());
                let res = arena.intern(SymExpr::CallResult {
                    callee_id: cid,
                    callee_name: cname.clone(),
                    args: sargs,
                    epoch: state.effect_epoch,
                    ty_key: tk,
                });
                if !state.write_place(arena, f, d, res) {
                    *ok = false;
                    return;
                }
            }
            state.invalidate_arg_refs(arena, f, args, &cname);
            let _ = FuncId(cid);
            run_block(module, f, *next, state, arena, is_after, expand_calls, depth, out, ok);
        }
        Terminator::Return { value, .. } => {
            let Some(v) = state.read_operand(arena, f, value) else {
                *ok = false;
                return;
            };
            out.push(SymExit {
                path: state.path,
                outcome: SymOutcome::Return {
                    value: v,
                    events: state.events,
                },
                heap: state.heap,
                next_heap: state.next_heap,
                global_epoch: state.global_epoch,
                effect_epoch: state.effect_epoch,
                next_opaque: state.next_opaque,
            });
        }
        Terminator::Trap { code, .. } => {
            out.push(SymExit {
                path: state.path,
                outcome: SymOutcome::Trap {
                    code: *code,
                    events: state.events,
                },
                heap: state.heap,
                next_heap: state.next_heap,
                global_epoch: state.global_epoch,
                effect_epoch: state.effect_epoch,
                next_opaque: state.next_opaque,
            });
        }
        Terminator::Unreachable { .. } => {
            out.push(SymExit {
                path: state.path,
                outcome: SymOutcome::Unreachable {
                    events: state.events,
                },
                heap: state.heap,
                next_heap: state.next_heap,
                global_epoch: state.global_epoch,
                effect_epoch: state.effect_epoch,
                next_opaque: state.next_opaque,
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn eval_assign(
    module: &Module,
    f: &Function,
    place: &Place,
    rvalue: &Rvalue,
    state: &mut SymState,
    arena: &mut SymArena,
    out: &mut Vec<SymExit>,
    ok: &mut bool,
) -> bool {
    let dst_is_ref = place.is_plain_local()
        && matches!(
            f.locals.get(place.local.index()).map(|l| &l.ty),
            Some(Type::Ref { .. })
        );
    let val = match rvalue {
        Rvalue::Use(op) => {
            if let Operand::Copy(src) | Operand::Move(src) = op {
                if src.is_plain_local() {
                    if let Some(target) = state.refs.get(&src.local).cloned() {
                        if !place.is_plain_local() {
                            *ok = false;
                            return false;
                        }
                        if matches!(op, Operand::Move(_)) {
                            state.refs.remove(&src.local);
                        }
                        state.locals.remove(&place.local);
                        state.refs.insert(place.local, target);
                        return true;
                    }
                    if dst_is_ref {
                        // Copying an untracked reference cannot be modeled soundly.
                        *ok = false;
                        return false;
                    }
                } else if dst_is_ref {
                    *ok = false;
                    return false;
                }
            } else if dst_is_ref {
                *ok = false;
                return false;
            }
            match state.read_operand(arena, f, op) {
                Some(v) => v,
                None => {
                    *ok = false;
                    return false;
                }
            }
        }
        Rvalue::Borrow { place: src, .. } => {
            if src.is_plain_local() && place.is_plain_local() {
                state.locals.remove(&place.local);
                state.refs.insert(place.local, CellTarget::Local(src.local));
                return true;
            }
            // Projected or complex borrows cannot be tracked soundly without full alias sets.
            *ok = false;
            return false;
        }
        Rvalue::Alloc { ty, count } => {
            let Some(cv) = state.read_operand(arena, f, count) else {
                *ok = false;
                return false;
            };
            // Only model exact non-escaping single-element Copy scalar allocation as a
            // stack-equivalent zero-initialized cell (matching sound FixedSizeAlloc);
            // all other allocations remain distinct observable Alloc events!
            let is_promotable_cell = matches!(
                arena.get(cv),
                SymExpr::Const(
                    SymConst::U32(1) | SymConst::U64(1) | SymConst::I32(1) | SymConst::I64(1)
                )
            ) && !module.type_needs_drop(ty)
                && !module.is_type_linear(ty)
                && module.is_type_copy(ty);
            if is_promotable_cell && place.is_plain_local() {
                if let Some(init) = default_scalar_sym(arena, ty) {
                    let hid = state.next_heap;
                    state.next_heap += 1;
                    state.heap.insert(hid, init);
                    state.locals.remove(&place.local);
                    state.refs.insert(place.local, CellTarget::Heap(hid));
                    return true;
                }
            }
            state.effect_epoch += 1;
            state.events.push(SymEvent::Alloc {
                ty_key: type_key(ty),
                count: cv,
            });
            state.fresh_opaque(arena, "alloc")
        }
        Rvalue::BinaryOp { op, lhs, rhs } => {
            let (Some(lv), Some(rv)) = (
                state.read_operand(arena, f, lhs),
                state.read_operand(arena, f, rhs),
            ) else {
                *ok = false;
                return false;
            };
            let ty = operand_ty(f, lhs);
            let tk = type_key(&ty);
            // Emit exact trap guards BEFORE producing value.
            match op {
                BinOp::CheckedAdd | BinOp::CheckedSub | BinOp::CheckedMul => {
                    let ov = arena.make_overflow(*op, &tk, lv, rv);
                    match emit_trap(state, ov, TrapCode::IntegerOverflow, arena, out) {
                        Some(cont) => state.path = cont,
                        None => return false,
                    }
                }
                BinOp::CheckedDiv | BinOp::CheckedRem => {
                    let zero = arena.intern(SymExpr::Const(match ty {
                        Type::I32 => SymConst::I32(0),
                        Type::U32 => SymConst::U32(0),
                        Type::I64 => SymConst::I64(0),
                        _ => SymConst::U64(0),
                    }));
                    let dz = arena.make_binop(BinOp::Eq, &tk, rv, zero);
                    match emit_trap(state, dz, TrapCode::DivideByZero, arena, out) {
                        Some(cont) => state.path = cont,
                        None => return false,
                    }
                    if matches!(ty, Type::I32 | Type::I64) {
                        let min_v = arena.intern(SymExpr::Const(if ty == Type::I32 {
                            SymConst::I32(i32::MIN)
                        } else {
                            SymConst::I64(i64::MIN)
                        }));
                        let neg1 = arena.intern(SymExpr::Const(if ty == Type::I32 {
                            SymConst::I32(-1)
                        } else {
                            SymConst::I64(-1)
                        }));
                        let is_min = arena.make_binop(BinOp::Eq, &tk, lv, min_v);
                        let is_neg1 = arena.make_binop(BinOp::Eq, &tk, rv, neg1);
                        let ov = arena.make_and(is_min, is_neg1);
                        match emit_trap(state, ov, TrapCode::IntegerOverflow, arena, out) {
                            Some(cont) => state.path = cont,
                            None => return false,
                        }
                    }
                }
                BinOp::Shl | BinOp::Shr => {
                    let width = if matches!(ty, Type::I64 | Type::U64) { 64u32 } else { 32u32 };
                    let w_const = arena.intern(SymExpr::Const(SymConst::U32(width)));
                    let ov = arena.make_binop(BinOp::Ge, "u32", rv, w_const);
                    match emit_trap(state, ov, TrapCode::IntegerOverflow, arena, out) {
                        Some(cont) => state.path = cont,
                        None => return false,
                    }
                }
                _ => {}
            }
            arena.make_binop(*op, &tk, lv, rv)
        }
        Rvalue::UnaryOp { op, operand } => {
            let Some(ov) = state.read_operand(arena, f, operand) else {
                *ok = false;
                return false;
            };
            let ty = operand_ty(f, operand);
            let tk = type_key(&ty);
            if matches!(op, UnOp::CheckedNeg) {
                let nov = arena.make_neg_overflow(&tk, ov);
                match emit_trap(state, nov, TrapCode::IntegerOverflow, arena, out) {
                    Some(cont) => state.path = cont,
                    None => return false,
                }
            }
            arena.intern(SymExpr::Un {
                op: *op,
                ty_key: tk,
                operand: ov,
            })
        }
        Rvalue::Cast { kind, operand } => {
            let Some(ov) = state.read_operand(arena, f, operand) else {
                *ok = false;
                return false;
            };
            let may_trap = matches!(
                kind,
                CastKind::I64ToI32Checked
                    | CastKind::U64ToU32Checked
                    | CastKind::I64ToU64Checked
                    | CastKind::U64ToI64Checked
                    | CastKind::I32ToU32Checked
                    | CastKind::U32ToI32Checked
                    | CastKind::F32ToI32Checked
                    | CastKind::F32ToU32Checked
                    | CastKind::F64ToU32Checked
                    | CastKind::F64ToI64Checked
            );
            if may_trap {
                let ov_pred = arena.intern(SymExpr::Opaque {
                    id: 900_000 + (*kind as u32),
                    label: format!("cast_ov:{kind:?}:{ov:?}"),
                });
                match emit_trap(state, ov_pred, TrapCode::IntegerOverflow, arena, out) {
                    Some(cont) => state.path = cont,
                    None => return false,
                }
            }
            arena.intern(SymExpr::Cast {
                kind: *kind,
                operand: ov,
            })
        }
        Rvalue::Aggregate { kind, operands } => {
            let mut elems = Vec::with_capacity(operands.len());
            for o in operands {
                let Some(v) = state.read_operand(arena, f, o) else {
                    *ok = false;
                    return false;
                };
                elems.push(v);
            }
            let tag = match kind {
                crate::ir::AggregateKind::Vec2 => "vec2".into(),
                crate::ir::AggregateKind::Vec3 => "vec3".into(),
                crate::ir::AggregateKind::Vec4 => "vec4".into(),
                crate::ir::AggregateKind::Mat4 => "mat4".into(),
                other => format!("{other:?}"),
            };
            arena.intern(SymExpr::Aggregate { tag, elems })
        }
        Rvalue::StaticBytes(bytes) => {
            arena.intern(SymExpr::Const(SymConst::Bytes(bytes.clone())))
        }
        Rvalue::ReadGlobal(gid) => {
            let tk = module
                .globals
                .get(gid.index())
                .map(|g| type_key(&g.ty))
                .unwrap_or_else(|| "unit".into());
            arena.intern(SymExpr::Global {
                id: gid.0,
                epoch: state.global_epoch,
                ty_key: tk,
            })
        }
        Rvalue::EnumTag(p) => {
            let Some(v) = state.read_place(arena, f, p) else {
                *ok = false;
                return false;
            };
            arena.intern(SymExpr::Extract { base: v, idx: 0xffff_1000 })
        }
        Rvalue::Len(p) => {
            let Some(v) = state.read_place(arena, f, p) else {
                *ok = false;
                return false;
            };
            arena.intern(SymExpr::Extract { base: v, idx: 0xffff_2000 })
        }
        other => {
            if dst_is_ref {
                *ok = false;
                return false;
            }
            state.effect_epoch += 1;
            let encoded = {
                let mut read_p = |a: &mut SymArena, p: &Place| state.read_place(a, f, p);
                encode_other_rvalue(other, arena, f, &mut read_p)
            };
            let Some((tag, args)) = encoded else {
                *ok = false;
                return false;
            };
            state.events.push(SymEvent::MemEffect { kind: tag.clone(), args: args.clone() });
            arena.intern(SymExpr::CallResult {
                callee_id: 0xffff_fff0,
                callee_name: tag,
                args,
                epoch: state.effect_epoch,
                ty_key: f
                    .locals
                    .get(place.local.index())
                    .map(|l| type_key(&l.ty))
                    .unwrap_or_else(|| "unit".into()),
            })
        }
    };
    if !state.write_place(arena, f, place, val) {
        *ok = false;
        return false;
    }
    true
}

pub(crate) struct EncodedStmt<'a> {
    pub tag: String,
    pub args: Vec<SymId>,
    pub mut_place: Option<&'a Place>,
    pub dst: Option<&'a Place>,
    pub invokes_callback: bool,
}

fn read_op_via(
    op: &Operand,
    arena: &mut SymArena,
    read_place: &mut dyn FnMut(&mut SymArena, &Place) -> Option<SymId>,
) -> Option<SymId> {
    match op {
        Operand::Copy(p) | Operand::Move(p) => read_place(arena, p),
        Operand::Const(c) => Some(arena.from_mir_const(c)),
        Operand::FuncRef(fid) => Some(arena.intern(SymExpr::Const(SymConst::FuncRef(fid.0)))),
    }
}

/// Exhaustively encodes every non-core `Rvalue` variant with all operands and metadata.
/// Returns `None` if an operand read fails (e.g. unmapped deref) or for core variants.
pub(crate) fn encode_other_rvalue(
    rv: &Rvalue,
    arena: &mut SymArena,
    _f: &Function,
    read_p: &mut dyn FnMut(&mut SymArena, &Place) -> Option<SymId>,
) -> Option<(String, Vec<SymId>)> {
    match rv {
        Rvalue::Subslice { place, start, end, mutable } => Some((
            format!("Subslice:{mutable}"),
            vec![
                read_p(arena, place)?,
                read_op_via(start, arena, read_p)?,
                read_op_via(end, arena, read_p)?,
            ],
        )),
        Rvalue::SliceOffset { base, sub } => Some((
            "SliceOffset".into(),
            vec![read_p(arena, base)?, read_p(arena, sub)?],
        )),
        Rvalue::TableNew { table_id, capacity } => Some((
            format!("TableNew:{}", table_id.0),
            vec![read_op_via(capacity, arena, read_p)?],
        )),
        Rvalue::TableLen { table } => Some(("TableLen".into(), vec![read_p(arena, table)?])),
        Rvalue::BufferView { table, mutable } => {
            Some((format!("BufferView:{mutable}"), vec![read_p(arena, table)?]))
        }
        Rvalue::FreezeBuffer { table } => Some(("FreezeBuffer".into(), vec![read_p(arena, table)?])),
        Rvalue::TableContains { table, handle } => Some((
            "TableContains".into(),
            vec![read_p(arena, table)?, read_op_via(handle, arena, read_p)?],
        )),
        Rvalue::TableInsert { table, value } => Some((
            "TableInsert".into(),
            vec![read_p(arena, table)?, read_op_via(value, arena, read_p)?],
        )),
        Rvalue::TableTryInsert { table, value, result_enum } => Some((
            format!("TableTryInsert:{}", result_enum.0),
            vec![read_p(arena, table)?, read_op_via(value, arena, read_p)?],
        )),
        Rvalue::TableGet { table, handle } => Some((
            "TableGet".into(),
            vec![read_p(arena, table)?, read_op_via(handle, arena, read_p)?],
        )),
        Rvalue::TableGetMut { table, handle } => Some((
            "TableGetMut".into(),
            vec![read_p(arena, table)?, read_op_via(handle, arena, read_p)?],
        )),
        Rvalue::TableGetAt { table, dense_index } => Some((
            "TableGetAt".into(),
            vec![read_p(arena, table)?, read_op_via(dense_index, arena, read_p)?],
        )),
        Rvalue::TableHandleAt { table, dense_index } => Some((
            "TableHandleAt".into(),
            vec![read_p(arena, table)?, read_op_via(dense_index, arena, read_p)?],
        )),
        Rvalue::HandleParts(op) => Some(("HandleParts".into(), vec![read_op_via(op, arena, read_p)?])),
        Rvalue::ColumnsNew { elem_type, capacity } => Some((
            format!("ColumnsNew:{}", elem_type.0),
            vec![read_op_via(capacity, arena, read_p)?],
        )),
        Rvalue::ColumnsLen { columns } => Some(("ColumnsLen".into(), vec![read_p(arena, columns)?])),
        Rvalue::ColumnsCap { columns } => Some(("ColumnsCap".into(), vec![read_p(arena, columns)?])),
        Rvalue::ColumnsTryPush { columns, value, result_enum } => Some((
            format!("ColumnsTryPush:{}", result_enum.0),
            vec![read_p(arena, columns)?, read_op_via(value, arena, read_p)?],
        )),
        Rvalue::ColumnsGetAt { columns, index } => Some((
            "ColumnsGetAt".into(),
            vec![read_p(arena, columns)?, read_op_via(index, arena, read_p)?],
        )),
        Rvalue::ColumnsProject { columns, fields, mutable } => Some((
            format!("ColumnsProject:{mutable}:{fields:?}"),
            vec![read_p(arena, columns)?],
        )),
        Rvalue::ColumnsViewLen { view } => {
            Some(("ColumnsViewLen".into(), vec![read_p(arena, view)?]))
        }
        Rvalue::ColumnsViewField { view, field_pos } => {
            Some((format!("ColumnsViewField:{field_pos}"), vec![read_p(arena, view)?]))
        }
        Rvalue::TableIntoColumns { table } => {
            Some(("TableIntoColumns".into(), vec![read_p(arena, table)?]))
        }
        Rvalue::ColumnsIntoTable { columns, table_id } => {
            Some((format!("ColumnsIntoTable:{}", table_id.0), vec![read_p(arena, columns)?]))
        }
        Rvalue::Alloc { ty, count } => Some((
            format!("Alloc:{}", type_key(ty)),
            vec![read_op_via(count, arena, read_p)?],
        )),
        Rvalue::Use(_)
        | Rvalue::Borrow { .. }
        | Rvalue::BinaryOp { .. }
        | Rvalue::UnaryOp { .. }
        | Rvalue::Cast { .. }
        | Rvalue::Aggregate { .. }
        | Rvalue::EnumTag(_)
        | Rvalue::StaticBytes(_)
        | Rvalue::Len(_)
        | Rvalue::ReadGlobal(_) => None,
    }
}

/// Exhaustively encodes every non-core `Statement` variant with all operands, metadata,
/// mutated container place, destination place, and callback flag.
pub(crate) fn encode_other_stmt<'a>(
    stmt: &'a Statement,
    arena: &mut SymArena,
    _f: &Function,
    read_p: &mut dyn FnMut(&mut SymArena, &Place) -> Option<SymId>,
) -> Option<EncodedStmt<'a>> {
    match stmt {
        Statement::TableReserve { table, additional, .. } => Some(EncodedStmt {
            tag: "TableReserve".into(),
            args: vec![read_p(arena, table)?, read_op_via(additional, arena, read_p)?],
            mut_place: Some(table),
            dst: None,
            invokes_callback: false,
        }),
        Statement::TableSet { table, handle, value, .. } => Some(EncodedStmt {
            tag: "TableSet".into(),
            args: vec![
                read_p(arena, table)?,
                read_op_via(handle, arena, read_p)?,
                read_op_via(value, arena, read_p)?,
            ],
            mut_place: Some(table),
            dst: None,
            invokes_callback: false,
        }),
        Statement::TableSetAt { table, dense_index, value, .. } => Some(EncodedStmt {
            tag: "TableSetAt".into(),
            args: vec![
                read_p(arena, table)?,
                read_op_via(dense_index, arena, read_p)?,
                read_op_via(value, arena, read_p)?,
            ],
            mut_place: Some(table),
            dst: None,
            invokes_callback: false,
        }),
        Statement::TableRemove { table, handle, dst, .. } => Some(EncodedStmt {
            tag: "TableRemove".into(),
            args: vec![read_p(arena, table)?, read_op_via(handle, arena, read_p)?],
            mut_place: Some(table),
            dst: dst.as_ref(),
            invokes_callback: false,
        }),
        Statement::TableSwapRemove { table, handle, dst, .. } => Some(EncodedStmt {
            tag: "TableSwapRemove".into(),
            args: vec![read_p(arena, table)?, read_op_via(handle, arena, read_p)?],
            mut_place: Some(table),
            dst: dst.as_ref(),
            invokes_callback: false,
        }),
        Statement::TableTake { table, handle, swap, dst, .. } => Some(EncodedStmt {
            tag: format!("TableTake:{swap}"),
            args: vec![read_p(arena, table)?, read_op_via(handle, arena, read_p)?],
            mut_place: Some(table),
            dst: Some(dst),
            invokes_callback: false,
        }),
        Statement::TableRetainMut { table, callback, extra_args, .. } => {
            let mut args = vec![read_p(arena, table)?];
            for a in extra_args {
                args.push(read_op_via(a, arena, read_p)?);
            }
            Some(EncodedStmt {
                tag: format!("TableRetainMut:{}", callback.0),
                args,
                mut_place: Some(table),
                dst: None,
                invokes_callback: true,
            })
        }
        Statement::TablePairMut { table, handle_a, handle_b, callback, extra_args, .. } => {
            let mut args = vec![
                read_p(arena, table)?,
                read_op_via(handle_a, arena, read_p)?,
                read_op_via(handle_b, arena, read_p)?,
            ];
            for a in extra_args {
                args.push(read_op_via(a, arena, read_p)?);
            }
            Some(EncodedStmt {
                tag: format!("TablePairMut:{}", callback.0),
                args,
                mut_place: Some(table),
                dst: None,
                invokes_callback: true,
            })
        }
        Statement::TableForEachPairMut { table, callback, extra_args, .. } => {
            let mut args = vec![read_p(arena, table)?];
            for a in extra_args {
                args.push(read_op_via(a, arena, read_p)?);
            }
            Some(EncodedStmt {
                tag: format!("TableForEachPairMut:{}", callback.0),
                args,
                mut_place: Some(table),
                dst: None,
                invokes_callback: true,
            })
        }
        Statement::ColumnsReserve { columns, additional, .. } => Some(EncodedStmt {
            tag: "ColumnsReserve".into(),
            args: vec![read_p(arena, columns)?, read_op_via(additional, arena, read_p)?],
            mut_place: Some(columns),
            dst: None,
            invokes_callback: false,
        }),
        Statement::ColumnsClear { columns, .. } => Some(EncodedStmt {
            tag: "ColumnsClear".into(),
            args: vec![read_p(arena, columns)?],
            mut_place: Some(columns),
            dst: None,
            invokes_callback: false,
        }),
        Statement::ColumnsPush { columns, value, .. } => Some(EncodedStmt {
            tag: "ColumnsPush".into(),
            args: vec![read_p(arena, columns)?, read_op_via(value, arena, read_p)?],
            mut_place: Some(columns),
            dst: None,
            invokes_callback: false,
        }),
        Statement::ColumnsSetAt { columns, index, value, .. } => Some(EncodedStmt {
            tag: "ColumnsSetAt".into(),
            args: vec![
                read_p(arena, columns)?,
                read_op_via(index, arena, read_p)?,
                read_op_via(value, arena, read_p)?,
            ],
            mut_place: Some(columns),
            dst: None,
            invokes_callback: false,
        }),
        Statement::ColumnsPop { columns, dst, .. } => Some(EncodedStmt {
            tag: "ColumnsPop".into(),
            args: vec![read_p(arena, columns)?],
            mut_place: Some(columns),
            dst: dst.as_ref(),
            invokes_callback: false,
        }),
        Statement::ColumnsRemove { columns, index, dst, .. } => Some(EncodedStmt {
            tag: "ColumnsRemove".into(),
            args: vec![read_p(arena, columns)?, read_op_via(index, arena, read_p)?],
            mut_place: Some(columns),
            dst: dst.as_ref(),
            invokes_callback: false,
        }),
        Statement::ColumnsSwapRemove { columns, index, dst, .. } => Some(EncodedStmt {
            tag: "ColumnsSwapRemove".into(),
            args: vec![read_p(arena, columns)?, read_op_via(index, arena, read_p)?],
            mut_place: Some(columns),
            dst: dst.as_ref(),
            invokes_callback: false,
        }),
        Statement::ColumnsRetainMut { columns, callback, extra_args, .. } => {
            let mut args = vec![read_p(arena, columns)?];
            for a in extra_args {
                args.push(read_op_via(a, arena, read_p)?);
            }
            Some(EncodedStmt {
                tag: format!("ColumnsRetainMut:{}", callback.0),
                args,
                mut_place: Some(columns),
                dst: None,
                invokes_callback: true,
            })
        }
        Statement::ColumnsWithAt { columns, index, mutable, callback, extra_args, dst, .. } => {
            let mut args = vec![read_p(arena, columns)?, read_op_via(index, arena, read_p)?];
            for a in extra_args {
                args.push(read_op_via(a, arena, read_p)?);
            }
            Some(EncodedStmt {
                tag: format!("ColumnsWithAt:{mutable}:{}", callback.0),
                args,
                mut_place: if *mutable { Some(columns) } else { None },
                dst: dst.as_ref(),
                invokes_callback: true,
            })
        }
        Statement::Assign { .. }
        | Statement::WriteGlobal { .. }
        | Statement::Swap { .. }
        | Statement::CapabilityCall { .. }
        | Statement::Print { .. }
        | Statement::Drop { .. }
        | Statement::StorageLive { .. }
        | Statement::StorageDead { .. }
        | Statement::Assert { .. }
        | Statement::Nop { .. } => None,
    }
}

/// Compares two symbolic execution summaries for exact equivalence of return values,
/// trap codes, trap order, and ordered side-effect/drop traces.
pub fn summaries_equivalent(
    before: &SymSummary,
    after: &SymSummary,
    arena: &mut SymArena,
    z3_bin: Option<&str>,
    timeout_ms: u64,
) -> SummaryCompare {
    let mut obligations = 0usize;
    let mut used_z3 = false;
    let mut sample_smt2: Option<String> = None;

    // Fast path: identical path sets ignoring order of mutually exclusive branches.
    for (bp, bout) in &before.paths {
        let mut matched = false;
        let mut mismatch_reason = None;
        for (ap, aout) in &after.paths {
            let overlap = arena.make_and(*bp, *ap);
            if matches!(arena.get(overlap), SymExpr::Const(SymConst::Bool(false))) {
                continue;
            }
            obligations += 1;
            match (bout, aout) {
                (
                    SymOutcome::Return { value: bv, events: be },
                    SymOutcome::Return { value: av, events: ae },
                ) => {
                    if be != ae {
                        if *bp == *ap {
                            return SummaryCompare::NotEqual {
                                detail: format!("event/drop trace mismatch: before={be:?} after={ae:?}"),
                                kind: CompareKind::EventTrace,
                            };
                        }
                        mismatch_reason = Some(CompareKind::EventTrace);
                        continue;
                    }
                    if arena.proves_equal_under(overlap, *bv, *av) {
                        if *bp == *ap {
                            matched = true;
                            break;
                        }
                    } else if let Some(q) = arena.render_smt2_equiv_query(overlap, *bv, *av) {
                        if sample_smt2.is_none() {
                            sample_smt2 = Some(q.clone());
                        }
                        match crate::opt_verify::smt::run_z3_query(z3_bin, &q, timeout_ms) {
                            crate::opt_verify::smt::Z3Verdict::Unsat => {
                                used_z3 = true;
                                if *bp == *ap {
                                    matched = true;
                                    break;
                                }
                            }
                            crate::opt_verify::smt::Z3Verdict::Sat => {
                                return SummaryCompare::NotEqual {
                                    detail: "Z3 refuted return-value equivalence".into(),
                                    kind: CompareKind::ReturnValue,
                                };
                            }
                            _ => {
                                return SummaryCompare::Unknown {
                                    reason: "symbolic return values not proved equal".into(),
                                };
                            }
                        }
                    } else {
                        // Detect definite uninitialized-read introduced in `after` (e.g. deleted live init store).
                        let bv_uninit = matches!(arena.get(*bv), SymExpr::Opaque { label, .. } if label.starts_with("uninit:"));
                        let av_uninit = matches!(arena.get(*av), SymExpr::Opaque { label, .. } if label.starts_with("uninit:"));
                        if !bv_uninit && av_uninit && *bp == *ap {
                            return SummaryCompare::NotEqual {
                                detail: "after reads an uninitialized local that before initialized".into(),
                                kind: CompareKind::ReturnValue,
                            };
                        }
                        if contains_uninit(arena, *av) && !contains_uninit(arena, *bv) && *bp == *ap {
                            return SummaryCompare::NotEqual {
                                detail: "after return depends on an uninitialized local that before initialized".into(),
                                kind: CompareKind::ReturnValue,
                            };
                        }
                        return SummaryCompare::Unknown {
                            reason: "symbolic return values differ syntactically (outside SMT-LIB2 fragment)".into(),
                        };
                    }
                }
                (
                    SymOutcome::Trap { code: bc, events: be },
                    SymOutcome::Trap { code: ac, events: ae },
                ) => {
                    if *bp == *ap {
                        if bc != ac {
                            return SummaryCompare::NotEqual {
                                detail: format!("trap code mismatch: before={bc:?} after={ac:?}"),
                                kind: CompareKind::TrapCode,
                            };
                        }
                        if be != ae {
                            return SummaryCompare::NotEqual {
                                detail: "event/drop trace before trap differs".into(),
                                kind: CompareKind::EventTrace,
                            };
                        }
                        matched = true;
                        break;
                    }
                }
                (SymOutcome::Unreachable { events: be }, SymOutcome::Unreachable { events: ae }) => {
                    if *bp == *ap && be == ae {
                        matched = true;
                        break;
                    }
                }
                (SymOutcome::Trap { code, .. }, SymOutcome::Return { .. }) => {
                    if *bp == *ap {
                        return SummaryCompare::NotEqual {
                            detail: format!("before traps with {code:?} while after returns"),
                            kind: CompareKind::TrapCode,
                        };
                    }
                    mismatch_reason = Some(CompareKind::TrapCode);
                }
                (SymOutcome::Return { .. }, SymOutcome::Trap { code, .. }) => {
                    if *bp == *ap {
                        return SummaryCompare::NotEqual {
                            detail: format!("before returns while after traps with {code:?}"),
                            kind: CompareKind::TrapCode,
                        };
                    }
                    mismatch_reason = Some(CompareKind::TrapCode);
                }
                _ => {
                    mismatch_reason = Some(CompareKind::TrapOrder);
                }
            }
        }
        if !matched {
            // Check exact structural match of path-outcome multiset (handles reordered
            // mutually-exclusive path splits like `Branch` vs `SwitchInt`).
            let _ = mismatch_reason;
            if let Some(reason) = mismatch_reason {
                return SummaryCompare::Unknown {
                    reason: format!("path conditions could not be aligned ({reason:?})"),
                };
            }
            return SummaryCompare::Unknown {
                reason: "unmatched symbolic path condition".into(),
            };
        }
    }
    if before.paths.len() != after.paths.len() {
        return SummaryCompare::Unknown {
            reason: format!(
                "path count changed ({} -> {}) without identical path cover",
                before.paths.len(),
                after.paths.len()
            ),
        };
    }
    SummaryCompare::Equal {
        obligations,
        used_z3,
        smt2_query: sample_smt2,
    }
}

fn contains_uninit(arena: &SymArena, id: SymId) -> bool {
    let mut stack = vec![id];
    let mut seen = BTreeSet::new();
    while let Some(cur) = stack.pop() {
        if !seen.insert(cur) {
            continue;
        }
        match arena.get(cur) {
            SymExpr::Opaque { label, .. } if label.starts_with("uninit:") => return true,
            SymExpr::Bin { lhs, rhs, .. } | SymExpr::Overflow { lhs, rhs, .. } | SymExpr::Index { base: lhs, idx: rhs } => {
                stack.push(*lhs);
                stack.push(*rhs);
            }
            SymExpr::Un { operand, .. } | SymExpr::Cast { operand, .. } | SymExpr::NegOverflow { operand, .. } | SymExpr::Extract { base: operand, .. } => {
                stack.push(*operand);
            }
            SymExpr::Aggregate { elems, .. } | SymExpr::CallResult { args: elems, .. } => {
                stack.extend(elems.iter().copied());
            }
            SymExpr::Ite { cond, then_v, else_v } => {
                stack.push(*cond);
                stack.push(*then_v);
                stack.push(*else_v);
            }
            _ => {}
        }
    }
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompareKind {
    ReturnValue,
    TrapCode,
    TrapOrder,
    EventTrace,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SummaryCompare {
    Equal { obligations: usize, used_z3: bool, smt2_query: Option<String> },
    NotEqual { detail: String, kind: CompareKind },
    Unknown { reason: String },
}

// Local helper avoiding circular dependency on `verify::place_type`.
pub mod crate_verify_helper {
    use crate::ir::{Function, Place, Projection};
    use crate::types::Type;

    pub fn place_type_fallback(f: &Function, p: &Place) -> Type {
        let mut ty = f
            .locals
            .get(p.local.index())
            .map(|l| l.ty.clone())
            .unwrap_or(Type::Unit);
        for proj in &p.projections {
            match (proj, &ty) {
                (Projection::Deref, Type::Ref { inner, .. }) => ty = (**inner).clone(),
                (Projection::Field(idx), Type::Tuple(elems)) => {
                    if let Some(t) = elems.get(*idx as usize) {
                        ty = t.clone();
                    }
                }
                (Projection::Field(_), Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4) => {
                    ty = Type::F32;
                }
                (Projection::Index(_), Type::Array(elem, _) | Type::Slice { elem, .. }) => {
                    ty = (**elem).clone();
                }
                _ => break,
            }
        }
        ty
    }
}
use crate_verify_helper as verify;
#[allow(unused_imports)]
use BTreeSet as _UnusedSet;
