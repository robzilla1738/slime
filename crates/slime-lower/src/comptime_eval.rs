//! Pure, bounded, content-cached compile-time VM evaluator (`L08`).
//!
//! Runs ordinary effect-free Slime MIR on [`slime_vm::Vm`] with:
//! - zero ambient filesystem, clock, network, console, FFI, or concurrency effects,
//! - strict step, call-depth, memory, and output-byte budgets with finite traces,
//! - target-width `usize` validation (`W32` vs `W64`, never host width),
//! - SHA-256 content-addressed caching keyed only on declared inputs (canonical MIR,
//!   target pointer width, argument bytes, and declared resource hashes),
//! - bit-exact [`Value`] inspection and formatting (IEEE-754 float bit patterns preserved).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Mutex, OnceLock};

use slime_check::PointerWidth;
use slime_diagnostics::{Diagnostic, FileId, Span as SrcSpan};
use slime_mir::{
    ConstValue, FuncId, Function, MirIntrinsic, Module, Operand, Place, Projection, Rvalue,
    Statement, Terminator, Type,
};
use slime_vm::{ColumnData, NullCapabilities, TableInstance, Value, Vm, VmConfig, VmError};

/// Bump whenever compile-time evaluator semantics or budgets change.
pub const COMPTIME_EVAL_VERSION: u32 = 1;
/// Maximum VM steps per compile-time evaluation.
pub const COMPTIME_STEP_BUDGET: u64 = 1_000_000;
/// Maximum recursion / call depth during compile-time evaluation or expansion.
pub const COMPTIME_MAX_DEPTH: usize = 64;
/// Maximum estimated memory bytes consumed by a compile-time result or buffer.
pub const COMPTIME_MEMORY_BUDGET_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum generated source bytes emitted by a single derive expansion.
pub const COMPTIME_MAX_OUTPUT_BYTES: usize = 1024 * 1024;
/// Maximum number of entries retained in the in-process comptime cache.
const MAX_CACHE_ENTRIES: usize = 512;

/// Resource limits applied to one compile-time VM evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComptimeLimits {
    /// Maximum VM execution steps.
    pub max_steps: u64,
    /// Maximum call/expansion recursion depth.
    pub max_depth: usize,
    /// Maximum estimated memory bytes.
    pub max_memory_bytes: u64,
    /// Maximum expanded source output bytes.
    pub max_output_bytes: usize,
}

impl Default for ComptimeLimits {
    fn default() -> Self {
        Self {
            max_steps: COMPTIME_STEP_BUDGET,
            max_depth: COMPTIME_MAX_DEPTH,
            max_memory_bytes: COMPTIME_MEMORY_BUDGET_BYTES,
            max_output_bytes: COMPTIME_MAX_OUTPUT_BYTES,
        }
    }
}

/// Telemetry returned by a compile-time evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComptimeEvalMeta {
    /// Content-addressed SHA-256 cache key.
    pub cache_key: String,
    /// Whether this result was served from cache.
    pub cache_hit: bool,
    /// VM steps executed (or cached step count).
    pub steps: u64,
    /// Estimated peak memory bytes.
    pub memory_bytes: u64,
    /// Generated output size in bytes (if applicable).
    pub output_bytes: u64,
}

/// Counters for the in-process content-addressed comptime cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ComptimeCacheStats {
    /// Cache hits observed since last clear.
    pub hits: u64,
    /// Cache misses observed since last clear.
    pub misses: u64,
    /// Current retained cache entries.
    pub entries: usize,
}

#[derive(Default)]
struct EvalCache {
    entries: HashMap<String, CachedEntry>,
    order: VecDeque<String>,
    hits: u64,
    misses: u64,
}

struct CachedEntry {
    value: Value,
    steps: u64,
    memory_bytes: u64,
}

fn cache() -> &'static Mutex<EvalCache> {
    static CACHE: OnceLock<Mutex<EvalCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(EvalCache::default()))
}

/// Returns current hit/miss/entry counts for the in-process comptime cache.
pub fn comptime_cache_stats() -> ComptimeCacheStats {
    let guard = cache().lock().unwrap_or_else(|p| p.into_inner());
    ComptimeCacheStats {
        hits: guard.hits,
        misses: guard.misses,
        entries: guard.entries.len(),
    }
}

/// Clears the in-process comptime cache (used by tests verifying invalidation).
pub fn clear_comptime_cache() {
    let mut guard = cache().lock().unwrap_or_else(|p| p.into_inner());
    guard.entries.clear();
    guard.order.clear();
    guard.hits = 0;
    guard.misses = 0;
}

pub use crate::comptime_layout::{compute_decl_layout, sha256_hex, DeclLayout, FieldLayoutInfo, Sha256};

/// Collects the transitive closure of reachable `FuncId`s starting from `entry`.
#[inline(never)]
pub fn reachable_funcs(module: &Module, entry: FuncId) -> Vec<FuncId> {
    let mut seen = HashSet::new();
    let mut queue = VecDeque::new();
    seen.insert(entry);
    queue.push_back(entry);
    let mut out = Vec::new();
    while let Some(fid) = queue.pop_front() {
        out.push(fid);
        let Some(func) = module.functions.get(fid.index()) else {
            continue;
        };
        let mut push = |target: FuncId| {
            if seen.insert(target) {
                queue.push_back(target);
            }
        };
        if let Some(intr) = &func.intrinsic {
            match intr {
                MirIntrinsic::SharedDrop { drop_fn: Some(d), .. } => push(*d),
                MirIntrinsic::LockWith { callback, .. } => push(*callback),
                MirIntrinsic::TaskScopeRun { tasks, on_cancel } => {
                    for &t in tasks.iter().chain(on_cancel.iter()) {
                        push(t);
                    }
                }
                MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard } => {
                    push(*task_fn);
                    if let Some(c) = on_cancel {
                        push(*c);
                    }
                    if let Some(d) = discard {
                        push(*d);
                    }
                }
                MirIntrinsic::ParForReduce { map_leaf, merge, .. } => {
                    push(*map_leaf);
                    push(*merge);
                }
                _ => {}
            }
        }
        for block in &func.blocks {
            for stmt in &block.stmts {
                match stmt {
                    Statement::Assign {
                        rvalue: Rvalue::Use(Operand::FuncRef(t)),
                        ..
                    } => push(*t),
                    Statement::Assign { rvalue: Rvalue::Aggregate { operands, .. }, .. } => {
                        for op in operands {
                            if let Operand::FuncRef(t) = op {
                                push(*t);
                            }
                        }
                    }
                    Statement::TableRetainMut { callback, extra_args, .. }
                    | Statement::TablePairMut { callback, extra_args, .. }
                    | Statement::TableForEachPairMut { callback, extra_args, .. }
                    | Statement::ColumnsRetainMut { callback, extra_args, .. }
                    | Statement::ColumnsWithAt { callback, extra_args, .. } => {
                        push(*callback);
                        for op in extra_args {
                            if let Operand::FuncRef(t) = op {
                                push(*t);
                            }
                        }
                    }
                    _ => {}
                }
            }
            if let Terminator::Call { callee, args, .. } = &block.terminator {
                if let Operand::FuncRef(t) = callee {
                    push(*t);
                }
                for a in args {
                    if let Operand::FuncRef(t) = a {
                        push(*t);
                    }
                }
            }
        }
    }
    let mut i = 1;
    while i < out.len() {
        let mut j = i;
        while j > 0 && out[j - 1].index() > out[j].index() {
            out.swap(j - 1, j);
            j -= 1;
        }
        i += 1;
    }
    out
}

/// Verifies that `entry` and all transitive callees are 100% pure (zero I/O, clock,
/// network, random, env, args, process, console, FFI, GPU, or concurrency effects).
#[inline(never)]
pub fn verify_pure_closure(
    module: &Module,
    entry: FuncId,
    blame_span: SrcSpan,
) -> Result<Vec<FuncId>, Box<Diagnostic>> {
    let reachable = reachable_funcs(module, entry);
    for &fid in &reachable {
        let Some(func) = module.functions.get(fid.index()) else {
            continue;
        };
        if func.extern_c.is_some() {
            return Err(Box::new(comptime_error(
                format!("comptime function `{}` cannot call `extern \"c\"` function", func.name),
                blame_span,
                vec![format!("trace: {} -> {}", module.name, func.name)],
            )));
        }
        if let Some(intr) = &func.intrinsic {
            let forbidden = match intr {
                MirIntrinsic::SharedNew { .. }
                | MirIntrinsic::SharedClone { .. }
                | MirIntrinsic::SharedGet { .. }
                | MirIntrinsic::SharedRefCount { .. }
                | MirIntrinsic::SharedDrop { .. }
                | MirIntrinsic::WeakDowngrade { .. }
                | MirIntrinsic::WeakClone { .. }
                | MirIntrinsic::WeakUpgrade { .. }
                | MirIntrinsic::WeakStrongCount { .. }
                | MirIntrinsic::WeakWeakCount { .. }
                | MirIntrinsic::WeakDrop { .. }
                | MirIntrinsic::FatPtrMake { .. }
                | MirIntrinsic::FatPtrCall { .. }
                | MirIntrinsic::FatPtrDrop { .. }
                | MirIntrinsic::FAsinF32
                | MirIntrinsic::FAcosF32
                | MirIntrinsic::FAsinF64
                | MirIntrinsic::FAcosF64 => None,
                MirIntrinsic::ExternCall { .. } => Some("extern FFI call"),
                MirIntrinsic::NetWait { .. } => Some("network wait"),
                MirIntrinsic::TaskScopeRun { .. }
                | MirIntrinsic::TaskScopeNew
                | MirIntrinsic::TaskScopeSetLimit
                | MirIntrinsic::TaskSpawn { .. }
                | MirIntrinsic::TaskScopeJoin
                | MirIntrinsic::ParForReduce { .. } => Some("concurrency/task operation"),
                MirIntrinsic::AtomicU64New
                | MirIntrinsic::AtomicU64Load
                | MirIntrinsic::AtomicU64Store
                | MirIntrinsic::AtomicU64FetchAdd
                | MirIntrinsic::AtomicU64CompareExchange
                | MirIntrinsic::AtomicU64Drop
                | MirIntrinsic::AtomicBoolNew
                | MirIntrinsic::AtomicBoolLoad
                | MirIntrinsic::AtomicBoolStore
                | MirIntrinsic::AtomicBoolSwap
                | MirIntrinsic::AtomicBoolDrop => Some("atomic operation"),
                MirIntrinsic::ChanNew { .. }
                | MirIntrinsic::ChanNewRendezvous { .. }
                | MirIntrinsic::ChanSend { .. }
                | MirIntrinsic::ChanTrySendOwned { .. }
                | MirIntrinsic::ChanRecv { .. }
                | MirIntrinsic::ChanTryRecv { .. }
                | MirIntrinsic::ChanRecvState { .. }
                | MirIntrinsic::ChanRecvWait { .. }
                | MirIntrinsic::ChanSendWait { .. }
                | MirIntrinsic::ChanClose
                | MirIntrinsic::ChanDrop => Some("channel operation"),
                MirIntrinsic::LockNew { .. }
                | MirIntrinsic::LockAcquire
                | MirIntrinsic::LockRelease
                | MirIntrinsic::LockWith { .. }
                | MirIntrinsic::LockDrop => Some("lock operation"),
            };
            if let Some(kind) = forbidden {
                return Err(Box::new(comptime_error(
                    format!("comptime evaluation forbids {kind} in `{}`", func.name),
                    blame_span,
                    vec![format!("trace: {} -> {}", module.name, func.name)],
                )));
            }
        }
        for block in &func.blocks {
            for stmt in &block.stmts {
                match stmt {
                    Statement::CapabilityCall { cap, method, .. } => {
                        return Err(Box::new(comptime_error(
                            format!("comptime evaluation forbids capability effect `{cap}.{method}` in `{}`", func.name),
                            blame_span,
                            vec![format!("trace: {} -> {} -> {cap}.{method}", module.name, func.name)],
                        )));
                    }
                    Statement::Print { .. } => {
                        return Err(Box::new(comptime_error(
                            format!("comptime evaluation forbids console output (`print`/`println`/`dbg`) in `{}`", func.name),
                            blame_span,
                            vec![format!("trace: {} -> {} -> print", module.name, func.name)],
                        )));
                    }
                    Statement::WriteGlobal { .. } => {
                        return Err(Box::new(comptime_error(
                            format!("comptime evaluation forbids mutating global state in `{}`", func.name),
                            blame_span,
                            vec![format!("trace: {} -> {} -> global write", module.name, func.name)],
                        )));
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(reachable)
}

/// Computes a deterministic, span-independent SHA-256 cache key over the reachable
/// pure closure of `entry`, target pointer width, and declared resource hashes.
#[inline(never)]
pub fn comptime_cache_key(
    module: &Module,
    entry: FuncId,
    reachable: &[FuncId],
    width: PointerWidth,
    resource_hashes: &BTreeMap<String, String>,
) -> String {
    let mut h = Sha256::new();
    h.update_str("slime-comptime-v1");
    h.update_u64(u64::from(COMPTIME_EVAL_VERSION));
    h.update_u64(match width {
        PointerWidth::W32 => 32,
        PointerWidth::W64 => 64,
    });
    // Canonicalize reachable functions by name so unrelated source ordering
    // never disturbs the cache key.
    let mut by_name: BTreeMap<&str, &Function> = BTreeMap::new();
    for fid in reachable {
        if let Some(f) = module.functions.get(fid.index()) {
            by_name.insert(f.name.as_str(), f);
        }
    }
    let sorted_funcs: Vec<&Function> = by_name.into_values().collect();
    // Collect only structs/enums/table_types referenced by reachable functions so
    // adding/removing/reordering unrelated declarations never alters the cache key.
    let mut used_structs = BTreeMap::new();
    let mut used_enums = BTreeMap::new();
    let mut used_tables = BTreeMap::new();
    let mut record_ty = |ty: &Type| {
        fn walk(
            t: &Type,
            m: &Module,
            ss: &mut BTreeMap<String, usize>,
            es: &mut BTreeMap<String, usize>,
            ts: &mut BTreeMap<String, usize>,
        ) {
            match t {
                Type::Struct(id) => {
                    if let Some(s) = m.structs.get(id.index()) {
                        if ss.insert(s.name.clone(), id.index()).is_none() {
                            for f in &s.fields {
                                walk(&f.ty, m, ss, es, ts);
                            }
                        }
                    }
                }
                Type::Enum(id) => {
                    if let Some(e) = m.enums.get(id.index()) {
                        if es.insert(e.name.clone(), id.index()).is_none() {
                            for v in &e.variants {
                                for p in &v.payload {
                                    walk(p, m, ss, es, ts);
                                }
                            }
                        }
                    }
                }
                Type::Table(id) | Type::Columns(id) => {
                    if let Some(tb) = m.table_types.get(id.index()) {
                        let k = type_key_by_name(m, &tb.elem_ty);
                        if ts.insert(k, id.index()).is_none() {
                            walk(&tb.elem_ty, m, ss, es, ts);
                        }
                    }
                }
                Type::ColumnsView { elem_type, .. } => {
                    if let Some(tb) = m.table_types.get(elem_type.index()) {
                        let k = type_key_by_name(m, &tb.elem_ty);
                        if ts.insert(k, elem_type.index()).is_none() {
                            walk(&tb.elem_ty, m, ss, es, ts);
                        }
                    }
                }
                Type::Tuple(xs) => {
                    for x in xs {
                        walk(x, m, ss, es, ts);
                    }
                }
                Type::Array(x, _) | Type::Ref { inner: x, .. } | Type::Slice { elem: x, .. } => {
                    walk(x, m, ss, es, ts);
                }
                _ => {}
            }
        }
        walk(ty, module, &mut used_structs, &mut used_enums, &mut used_tables);
    };
    for func in &sorted_funcs {
        record_ty(&func.ret_ty);
        for loc in &func.locals {
            record_ty(&loc.ty);
        }
    }
    h.update_u64(used_structs.len() as u64);
    for (name, idx) in used_structs {
        let s = &module.structs[idx];
        h.update_str(&name);
        h.update_u64(s.fields.len() as u64);
        for f in &s.fields {
            h.update_str(&f.name);
            h.update_str(&type_key_by_name(module, &f.ty));
        }
    }
    h.update_u64(used_enums.len() as u64);
    for (name, idx) in used_enums {
        let e = &module.enums[idx];
        h.update_str(&name);
        h.update_u64(e.variants.len() as u64);
        for v in &e.variants {
            h.update_str(&v.name);
            h.update_u64(v.payload.len() as u64);
            for p in &v.payload {
                h.update_str(&type_key_by_name(module, p));
            }
        }
    }
    h.update_u64(used_tables.len() as u64);
    for key in used_tables.keys() {
        h.update_str(key);
    }
    let entry_name = module
        .functions
        .get(entry.index())
        .map(|f| f.name.as_str())
        .unwrap_or("");
    h.update_str(entry_name);
    h.update_u64(sorted_funcs.len() as u64);
    for func in sorted_funcs {
        hash_function_canonical(&mut h, module, func);
    }
    h.update_u64(resource_hashes.len() as u64);
    for (path, digest) in resource_hashes {
        h.update_str(path);
        h.update_str(digest);
    }
    h.finish_hex()
}

#[inline(never)]
fn type_key_by_name(module: &Module, ty: &Type) -> String {
    match ty {
        Type::Unit => "()".to_owned(),
        Type::Bool => "b".to_owned(),
        Type::I32 => "i32".to_owned(),
        Type::I64 => "i64".to_owned(),
        Type::U32 => "u32".to_owned(),
        Type::U64 => "u64".to_owned(),
        Type::F32 => "f32".to_owned(),
        Type::F64 => "f64".to_owned(),
        Type::Vec2 => "v2".to_owned(),
        Type::Vec3 => "v3".to_owned(),
        Type::Vec4 => "v4".to_owned(),
        Type::Mat4 => "m4".to_owned(),
        Type::Struct(id) => module
            .structs
            .get(id.index())
            .map(|s| format!("S:{}", s.name))
            .unwrap_or_else(|| format!("S#{}", id.index())),
        Type::Enum(id) => module
            .enums
            .get(id.index())
            .map(|e| format!("E:{}", e.name))
            .unwrap_or_else(|| format!("E#{}", id.index())),
        Type::Table(id) => module
            .table_types
            .get(id.index())
            .map(|t| format!("T:{}", type_key_by_name(module, &t.elem_ty)))
            .unwrap_or_else(|| format!("T#{}", id.index())),
        Type::Columns(id) => module
            .table_types
            .get(id.index())
            .map(|t| format!("C:{}", type_key_by_name(module, &t.elem_ty)))
            .unwrap_or_else(|| format!("C#{}", id.index())),
        Type::Tuple(xs) => format!(
            "({})",
            xs.iter()
                .map(|x| type_key_by_name(module, x))
                .collect::<Vec<_>>()
                .join(",")
        ),
        Type::Array(x, n) => format!("[{};{n}]", type_key_by_name(module, x)),
        Type::Ref { mutable, inner } => {
            format!("&{}{}", if *mutable { "m" } else { "" }, type_key_by_name(module, inner))
        }
        Type::Slice { mutable, elem } => {
            format!("&{}[{}]", if *mutable { "m" } else { "" }, type_key_by_name(module, elem))
        }
        Type::Handle(id) => format!("H#{}", id.0),
        Type::ColumnsView { mutable, elem_type, fields } => {
            format!("CV{}{}:{}", if *mutable { "m" } else { "" }, elem_type.0, fields.len())
        }
        Type::Func(id) => format!("F#{}", id.0),
    }
}

fn hash_pure_intrinsic(h: &mut Sha256, module: &Module, intr: Option<&MirIntrinsic>) {
    let Some(intr) = intr else {
        h.update_u64(0);
        return;
    };
    let (tag, ty): (u64, Option<&Type>) = match intr {
        MirIntrinsic::SharedNew { inner_ty, .. } => (1, Some(inner_ty)),
        MirIntrinsic::SharedClone { .. } => (2, None),
        MirIntrinsic::SharedGet { inner_ty, .. } => (3, Some(inner_ty)),
        MirIntrinsic::SharedRefCount { .. } => (4, None),
        MirIntrinsic::SharedDrop { inner_ty, .. } => (5, Some(inner_ty)),
        MirIntrinsic::WeakDowngrade { .. } => (6, None),
        MirIntrinsic::WeakClone { .. } => (7, None),
        MirIntrinsic::WeakUpgrade { .. } => (8, None),
        MirIntrinsic::WeakStrongCount { .. } => (9, None),
        MirIntrinsic::WeakWeakCount { .. } => (10, None),
        MirIntrinsic::WeakDrop { .. } => (11, None),
        MirIntrinsic::FatPtrMake { data_ty, .. } => (12, Some(data_ty)),
        MirIntrinsic::FatPtrCall { .. } => (13, None),
        MirIntrinsic::FatPtrDrop { .. } => (14, None),
        MirIntrinsic::FAsinF32 => (15, None),
        MirIntrinsic::FAcosF32 => (16, None),
        MirIntrinsic::FAsinF64 => (17, None),
        MirIntrinsic::FAcosF64 => (18, None),
        _ => (255, None),
    };
    h.update_u64(tag);
    if let Some(t) = ty {
        h.update_str(&type_key_by_name(module, t));
    }
}

#[inline(never)]
fn hash_function_canonical(h: &mut Sha256, module: &Module, func: &Function) {
    h.update_str(&func.name);
    h.update_str(&type_key_by_name(module, &func.ret_ty));
    let nparams = func.param_count.min(func.locals.len());
    h.update_u64(nparams as u64);
    for p in &func.locals[..nparams] {
        h.update_str(&type_key_by_name(module, &p.ty));
    }
    hash_pure_intrinsic(h, module, func.intrinsic.as_ref());
    h.update_u64(func.blocks.len() as u64);
    for block in &func.blocks {
        h.update_u64(block.stmts.len() as u64);
        for stmt in &block.stmts {
            hash_stmt_canonical(h, module, stmt);
        }
        hash_term_canonical(h, module, &block.terminator);
    }
}

#[inline(never)]
fn hash_operand_canonical(h: &mut Sha256, module: &Module, op: &Operand) {
    match op {
        Operand::Copy(p) => {
            h.update_u64(1);
            hash_place(h, p);
        }
        Operand::Move(p) => {
            h.update_u64(2);
            hash_place(h, p);
        }
        Operand::FuncRef(fid) => {
            h.update_u64(4);
            let name = module
                .functions
                .get(fid.index())
                .map(|f| f.name.as_str())
                .unwrap_or("");
            h.update_str(name);
        }
        Operand::Const(c) => {
            h.update_u64(3);
            match c {
                ConstValue::Unit => h.update_u64(0),
                ConstValue::Bool(b) => {
                    h.update_u64(1);
                    h.update_u64(u64::from(*b));
                }
                ConstValue::I32(v) => {
                    h.update_u64(2);
                    h.update(&v.to_le_bytes());
                }
                ConstValue::I64(v) => {
                    h.update_u64(3);
                    h.update(&v.to_le_bytes());
                }
                ConstValue::U32(v) => {
                    h.update_u64(4);
                    h.update(&v.to_le_bytes());
                }
                ConstValue::U64(v) => {
                    h.update_u64(5);
                    h.update(&v.to_le_bytes());
                }
                ConstValue::F32(v) => {
                    h.update_u64(6);
                    h.update(&v.to_bits().to_le_bytes());
                }
                ConstValue::F64(v) => {
                    h.update_u64(7);
                    h.update(&v.to_bits().to_le_bytes());
                }
                ConstValue::Vec2(vs) => {
                    h.update_u64(8);
                    for v in vs { h.update(&v.to_bits().to_le_bytes()); }
                }
                ConstValue::Vec3(vs) => {
                    h.update_u64(9);
                    for v in vs { h.update(&v.to_bits().to_le_bytes()); }
                }
                ConstValue::Vec4(vs) => {
                    h.update_u64(10);
                    for v in vs { h.update(&v.to_bits().to_le_bytes()); }
                }
                ConstValue::Mat4(vs) => {
                    h.update_u64(11);
                    for v in vs { h.update(&v.to_bits().to_le_bytes()); }
                }
            }
        }
    }
}

fn hash_place(h: &mut Sha256, place: &Place) {
    h.update_u64(place.local.index() as u64);
    h.update_u64(place.projections.len() as u64);
    for p in &place.projections {
        match p {
            Projection::Field(i) => {
                h.update_u64(1);
                h.update_u64(u64::from(*i));
            }
            Projection::Index(loc) => {
                h.update_u64(2);
                h.update_u64(loc.index() as u64);
            }
            Projection::Downcast(v) => {
                h.update_u64(3);
                h.update_u64(u64::from(*v));
            }
            Projection::Deref => h.update_u64(4),
        }
    }
}

#[inline(never)]
fn hash_rvalue_canonical(h: &mut Sha256, module: &Module, rv: &Rvalue) {
    match rv {
        Rvalue::Use(op) => {
            h.update_u64(1);
            hash_operand_canonical(h, module, op);
        }
        Rvalue::BinaryOp { op, lhs, rhs } => {
            h.update_u64(2);
            h.update_u64(*op as u64);
            hash_operand_canonical(h, module, lhs);
            hash_operand_canonical(h, module, rhs);
        }
        Rvalue::StaticBytes(bytes) => {
            h.update_u64(3);
            h.update_u64(bytes.len() as u64);
            h.update(bytes);
        }
        Rvalue::Aggregate { kind, operands } => {
            h.update_u64(4);
            let k = match kind {
                slime_mir::AggregateKind::Struct(id) => module
                    .structs
                    .get(id.index())
                    .map(|s| format!("S:{}", s.name))
                    .unwrap_or_else(|| format!("S#{}", id.index())),
                slime_mir::AggregateKind::Enum { enum_id, variant } => module
                    .enums
                    .get(enum_id.index())
                    .map(|e| format!("E:{}:{variant}", e.name))
                    .unwrap_or_else(|| format!("E#{}:{variant}", enum_id.index())),
                slime_mir::AggregateKind::Array(ty) => format!("A:{}", type_key_by_name(module, ty)),
                slime_mir::AggregateKind::Tuple => "()".to_owned(),
                slime_mir::AggregateKind::Vec2 => "v2".to_owned(),
                slime_mir::AggregateKind::Vec3 => "v3".to_owned(),
                slime_mir::AggregateKind::Vec4 => "v4".to_owned(),
                slime_mir::AggregateKind::Mat4 => "m4".to_owned(),
            };
            h.update_str(&k);
            h.update_u64(operands.len() as u64);
            for op in operands {
                hash_operand_canonical(h, module, op);
            }
        }
        Rvalue::UnaryOp { op, operand } => {
            h.update_u64(5);
            h.update_u64(*op as u64);
            hash_operand_canonical(h, module, operand);
        }
        Rvalue::Cast { kind, operand } => {
            h.update_u64(6);
            h.update_u64(*kind as u64);
            hash_operand_canonical(h, module, operand);
        }
        Rvalue::Borrow { mutable, place } => {
            h.update_u64(7 + u64::from(*mutable));
            hash_place(h, place);
        }
        Rvalue::EnumTag(p) => {
            h.update_u64(9);
            hash_place(h, p);
        }
        Rvalue::Len(p) => {
            h.update_u64(10);
            hash_place(h, p);
        }
        Rvalue::Subslice { place, start, end, mutable } => {
            h.update_u64(11 + u64::from(*mutable));
            hash_place(h, place);
            hash_operand_canonical(h, module, start);
            hash_operand_canonical(h, module, end);
        }
        Rvalue::TableNew { table_id, capacity } => {
            h.update_u64(13);
            h.update_u64(u64::from(table_id.0));
            hash_operand_canonical(h, module, capacity);
        }
        Rvalue::TableInsert { table, value } => {
            h.update_u64(14);
            hash_place(h, table);
            hash_operand_canonical(h, module, value);
        }
        Rvalue::TableLen { table } => {
            h.update_u64(15);
            hash_place(h, table);
        }
        other => {
            h.update_u64(255);
            h.update_u64(hash_discriminant(&std::mem::discriminant(other)));
        }
    }
}

fn hash_discriminant<T: std::hash::Hash>(d: &T) -> u64 {
    use std::hash::Hasher as _;
    struct Fnv(u64);
    impl std::hash::Hasher for Fnv {
        fn finish(&self) -> u64 { self.0 }
        fn write(&mut self, bytes: &[u8]) {
            for &b in bytes {
                self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x100000001b3);
            }
        }
    }
    let mut f = Fnv(0xcbf29ce484222325);
    d.hash(&mut f);
    f.finish()
}

#[inline(never)]
fn hash_stmt_canonical(h: &mut Sha256, module: &Module, stmt: &Statement) {
    match stmt {
        Statement::Assign { place, rvalue, .. } => {
            h.update_u64(1);
            hash_place(h, place);
            hash_rvalue_canonical(h, module, rvalue);
        }
        Statement::Assert { cond, code, .. } => {
            h.update_u64(2);
            hash_operand_canonical(h, module, cond);
            h.update_u64(*code as u64);
        }
        Statement::Nop { .. } | Statement::StorageLive { .. } | Statement::StorageDead { .. } => {
            h.update_u64(0);
        }
        Statement::TableSet { table, handle, value, .. } => {
            h.update_u64(3);
            hash_place(h, table);
            hash_operand_canonical(h, module, handle);
            hash_operand_canonical(h, module, value);
        }
        Statement::TableSetAt { table, dense_index, value, .. } => {
            h.update_u64(4);
            hash_place(h, table);
            hash_operand_canonical(h, module, dense_index);
            hash_operand_canonical(h, module, value);
        }
        Statement::TableReserve { table, additional, .. } => {
            h.update_u64(5);
            hash_place(h, table);
            hash_operand_canonical(h, module, additional);
        }
        Statement::Swap { a, b, .. } => {
            h.update_u64(6);
            hash_place(h, a);
            hash_place(h, b);
        }
        Statement::Drop { place, .. } => {
            h.update_u64(7);
            hash_place(h, place);
        }
        other => {
            h.update_u64(255);
            h.update_u64(hash_discriminant(&std::mem::discriminant(other)));
        }
    }
}

#[inline(never)]
fn hash_term_canonical(h: &mut Sha256, module: &Module, term: &Terminator) {
    match term {
        Terminator::Goto(b) => {
            h.update_u64(1);
            h.update_u64(b.index() as u64);
        }
        Terminator::Branch { cond, then_block, else_block, .. } => {
            h.update_u64(2);
            hash_operand_canonical(h, module, cond);
            h.update_u64(then_block.index() as u64);
            h.update_u64(else_block.index() as u64);
        }
        Terminator::SwitchInt { discr, targets, otherwise, .. } => {
            h.update_u64(3);
            hash_operand_canonical(h, module, discr);
            h.update_u64(targets.len() as u64);
            for (val, b) in targets {
                h.update_u64(*val);
                h.update_u64(b.index() as u64);
            }
            h.update_u64(otherwise.index() as u64);
        }
        Terminator::Call { callee, args, dst, next, .. } => {
            h.update_u64(4);
            hash_operand_canonical(h, module, callee);
            h.update_u64(args.len() as u64);
            for a in args {
                hash_operand_canonical(h, module, a);
            }
            h.update_u64(u64::from(dst.is_some()));
            if let Some(d) = dst {
                hash_place(h, d);
            }
            h.update_u64(next.index() as u64);
        }
        Terminator::Return { value, .. } => {
            h.update_u64(5);
            hash_operand_canonical(h, module, value);
        }
        Terminator::Trap { code, .. } => {
            h.update_u64(6);
            h.update_u64(*code as u64);
        }
        Terminator::Unreachable { .. } => h.update_u64(7),
    }
}

/// Estimates retained heap/value bytes for enforcing [`ComptimeLimits::max_memory_bytes`].
pub fn estimate_value_bytes(val: &Value) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![val];
    while let Some(v) = stack.pop() {
        total = total.saturating_add(16);
        match v {
            Value::Vec2(_) => total = total.saturating_add(8),
            Value::Vec3(_) => total = total.saturating_add(12),
            Value::Vec4(_) => total = total.saturating_add(16),
            Value::Mat4(_) => total = total.saturating_add(64),
            Value::Struct { fields, .. }
            | Value::Enum { payload: fields, .. }
            | Value::Tuple(fields)
            | Value::Array(fields) => {
                for f in fields {
                    stack.push(f);
                }
            }
            Value::Table(TableInstance { columns, .. }) => {
                for col in columns {
                    match col {
                        ColumnData::Unit(xs) => total = total.saturating_add(xs.len() as u64),
                        ColumnData::Bool(xs) => total = total.saturating_add(xs.len() as u64),
                        ColumnData::I32(xs) => total = total.saturating_add((xs.len() as u64) * 4),
                        ColumnData::I64(xs) => total = total.saturating_add((xs.len() as u64) * 8),
                        ColumnData::U32(xs) => total = total.saturating_add((xs.len() as u64) * 4),
                        ColumnData::U64(xs) => total = total.saturating_add((xs.len() as u64) * 8),
                        ColumnData::F32(xs) => total = total.saturating_add((xs.len() as u64) * 4),
                        ColumnData::F64(xs) => total = total.saturating_add((xs.len() as u64) * 8),
                        ColumnData::Vec2(xs) => total = total.saturating_add((xs.len() as u64) * 8),
                        ColumnData::Vec3(xs) => total = total.saturating_add((xs.len() as u64) * 12),
                        ColumnData::Vec4(xs) => total = total.saturating_add((xs.len() as u64) * 16),
                        ColumnData::Mat4(xs) => total = total.saturating_add((xs.len() as u64) * 64),
                        ColumnData::Generic(xs) => {
                            for x in xs {
                                stack.push(x);
                            }
                        }
                    }
                }
            }
            Value::Columns(c) => {
                total = total.saturating_add((c.len as u64) * 8);
            }
            _ => {}
        }
        if total > u64::MAX / 2 {
            break;
        }
    }
    total
}

/// Evaluates `entry_name` inside `module` purely on [`slime_vm::Vm`] with
/// [`NullCapabilities`], step/depth/memory budgets, and content-addressed caching.
#[inline(never)]
pub fn eval_pure_mir(
    module: &Module,
    entry_name: &str,
    width: PointerWidth,
    resource_hashes: &BTreeMap<String, String>,
    limits: ComptimeLimits,
    blame_span: SrcSpan,
    trace_prefix: &[String],
) -> Result<(Value, ComptimeEvalMeta), Box<Diagnostic>> {
    let Some(entry_idx) = module.functions.iter().position(|f| f.name == entry_name) else {
        return Err(Box::new(comptime_error(
            format!("comptime entry function `{entry_name}` not found"),
            blame_span,
            trace_prefix.to_vec(),
        )));
    };
    let entry_id = FuncId(entry_idx as u32);
    let reachable = verify_pure_closure(module, entry_id, blame_span)?;
    let key = comptime_cache_key(module, entry_id, &reachable, width, resource_hashes);

    let cached = {
        let mut guard = cache().lock().unwrap_or_else(|p| p.into_inner());
        let found = guard
            .entries
            .get(&key)
            .map(|hit| (hit.value.clone(), hit.steps, hit.memory_bytes));
        if found.is_some() {
            guard.hits = guard.hits.saturating_add(1);
        } else {
            guard.misses = guard.misses.saturating_add(1);
        }
        found
    };
    if let Some((value, steps, memory_bytes)) = cached {
        return Ok((
            value,
            ComptimeEvalMeta {
                cache_key: key,
                cache_hit: true,
                steps,
                memory_bytes,
                output_bytes: 0,
            },
        ));
    }

    let mut vm = Vm::with_config(
        module,
        VmConfig {
            max_steps: limits.max_steps,
            max_call_depth: limits.max_depth,
        },
    );
    let mut caps = NullCapabilities;
    let res = vm.call_by_name_with_caps(entry_name, vec![], &mut caps, None);
    let steps = vm.steps;
    match res {
        Ok(value) => {
            let mem = estimate_value_bytes(&value).saturating_add(vm.alloc_count.saturating_mul(64));
            if mem > limits.max_memory_bytes {
                let mut trace = trace_prefix.to_vec();
                trace.push(format!(
                    "memory: estimated {mem} B exceeds limit {} B (steps={steps})",
                    limits.max_memory_bytes
                ));
                return Err(Box::new(comptime_error(
                    format!(
                        "comptime evaluation exceeded memory budget ({} B > {} B)",
                        mem, limits.max_memory_bytes
                    ),
                    blame_span,
                    trace,
                )));
            }
            {
                let mut guard = cache().lock().unwrap_or_else(|p| p.into_inner());
                if guard.entries.len() >= MAX_CACHE_ENTRIES {
                    if let Some(old) = guard.order.pop_front() {
                        guard.entries.remove(&old);
                    }
                }
                guard.order.push_back(key.clone());
                guard.entries.insert(
                    key.clone(),
                    CachedEntry {
                        value: value.clone(),
                        steps,
                        memory_bytes: mem,
                    },
                );
            }
            Ok((
                value,
                ComptimeEvalMeta {
                    cache_key: key,
                    cache_hit: false,
                    steps,
                    memory_bytes: mem,
                    output_bytes: 0,
                },
            ))
        }
        Err(err) => {
            let mut trace = trace_prefix.to_vec();
            if let Some(detail) = vm.last_trap() {
                for (fid, span) in detail.stack.iter().take(16) {
                    let fname = module
                        .functions
                        .get(fid.index())
                        .map(|f| f.name.as_str())
                        .unwrap_or("?");
                    trace.push(format!("frame: {fname} (byte {}..{})", span.start, span.end));
                }
                if detail.stack.len() > 16 {
                    trace.push(format!("... ({} more frames omitted)", detail.stack.len() - 16));
                }
            }
            let msg = match err {
                VmError::Trap { message, code, .. } => {
                    format!("comptime evaluation trapped ({code:?}): {message} (steps={steps})")
                }
                VmError::Runtime(m) => {
                    format!("comptime evaluation failed: {m} (steps={steps})")
                }
            };
            Err(Box::new(comptime_error(msg, blame_span, trace)))
        }
    }
}

/// Validates that a `usize` value fits within `width` (`W32` refuses values > `u32::MAX`).
pub fn check_target_usize(value: u64, width: PointerWidth, span: SrcSpan) -> Result<ConstValue, Box<Diagnostic>> {
    match width {
        PointerWidth::W64 => Ok(ConstValue::U64(value)),
        PointerWidth::W32 => u32::try_from(value).map(ConstValue::U32).map_err(|_| {
            Box::new(comptime_error(
                format!("comptime `usize` value `{value}` overflows 32-bit target `web` (max {})", u32::MAX),
                span,
                vec!["target pointer width: 32-bit (web/wasm32)".to_owned()],
            ))
        }),
    }
}

/// Decodes a Slime `String` (`Value::Table` with UTF-8 byte column) into a Rust `String`.
pub fn decode_vm_string(val: &Value) -> Result<String, String> {
    match val {
        Value::Table(tbl) => {
            let Some(col) = tbl.columns.first() else {
                return Ok(String::new());
            };
            let bytes = match col {
                ColumnData::U32(xs) => xs
                    .iter()
                    .map(|&b| u8::try_from(b).map_err(|_| format!("invalid UTF-8 byte {b} in String")))
                    .collect::<Result<Vec<u8>, _>>()?,
                ColumnData::Generic(xs) => xs
                    .iter()
                    .map(|v| match v {
                        Value::U32(b) => u8::try_from(*b).map_err(|_| format!("invalid byte {b}")),
                        other => Err(format!("expected u8 byte in String, found {other:?}")),
                    })
                    .collect::<Result<Vec<u8>, _>>()?,
                other => return Err(format!("unexpected String column storage: {other:?}")),
            };
            String::from_utf8(bytes).map_err(|e| format!("invalid UTF-8 in comptime String: {e}"))
        }
        other => Err(format!("expected comptime String table, found {other:?}")),
    }
}

/// Evaluates a pure zero-arg function from Slime source on [`slime_vm::Vm`] for `width`,
/// enforcing purity, declared manifest `resources`, budgets, and content-addressed caching.
pub fn eval_source_fn(
    source: &str,
    entry_name: &str,
    width: PointerWidth,
    embed_root: Option<&std::path::Path>,
    declared_resources: Option<&std::collections::BTreeSet<String>>,
    limits: ComptimeLimits,
) -> Result<(Value, ComptimeEvalMeta), Vec<Diagnostic>> {
    let parsed = slime_syntax::parse_with_edition(FileId(0), source, slime_syntax::Edition::V05);
    if parsed.diagnostics.has_errors() {
        return Err(parsed.diagnostics.into_vec());
    }
    let hir = slime_hir::lower_module_for_target(slime_hir::ModuleId(0), &parsed.module, width);
    if hir.diagnostics.has_errors() {
        return Err(hir.diagnostics.into_vec());
    }
    let resource_hashes = collect_declared_resource_hashes_from_source(
        source,
        embed_root,
        declared_resources,
    )?;
    let check = slime_check::check_module_tracking_calls(
        &hir,
        width,
        slime_syntax::Edition::V05,
        embed_root.map(std::path::Path::to_path_buf),
        false,
        None,
    );
    if check.diagnostics.has_errors() {
        return Err(wrap_effect_diags(check.diagnostics.into_vec()));
    }
    let mir = crate::lower_to_mir_with_embed_root(
        "comptime",
        &hir,
        &check,
        crate::BuildProfile::Dev,
        embed_root.map(std::path::Path::to_path_buf),
    )?;
    eval_pure_mir(
        &mir,
        entry_name,
        width,
        &resource_hashes,
        limits,
        SrcSpan::new(FileId(0), 0, 0),
        &[],
    )
    .map_err(|d| vec![*d])
}

/// Verifies every `embed("...")` call parsed from `source` is declared in
/// `slime.toml` `resources = [...]` and returns exact SHA-256 content hashes for caching.
#[inline(never)]
pub fn collect_declared_resource_hashes_from_source(
    source: &str,
    embed_root: Option<&std::path::Path>,
    declared_resources: Option<&std::collections::BTreeSet<String>>,
) -> Result<BTreeMap<String, String>, Vec<Diagnostic>> {
    use slime_syntax::ast::{Block, Expr, ExprKind, ItemKind, Literal, StmtKind};
    fn walk_expr(expr: &Expr, out: &mut Vec<(String, SrcSpan)>) {
        match &expr.kind {
            ExprKind::Call { callee, args, .. } => {
                let is_embed = matches!(
                    &callee.kind,
                    ExprKind::Path(p) if p.segments.len() == 1 && p.segments[0].ident.name == "embed"
                );
                if is_embed {
                    if let Some(arg) = args.first() {
                        if let ExprKind::Literal(
                            Literal::String(raw) | Literal::RawString { value: raw, .. },
                        ) = &arg.value.kind
                        {
                            out.push((raw.clone(), arg.span));
                        }
                    }
                }
                walk_expr(callee, out);
                for a in args {
                    walk_expr(&a.value, out);
                }
            }
            ExprKind::EnumShorthand { args: Some(args), .. } => {
                for a in args {
                    walk_expr(&a.value, out);
                }
            }
            ExprKind::MethodCall { base: receiver, args, .. } => {
                walk_expr(receiver, out);
                for a in args {
                    walk_expr(&a.value, out);
                }
            }
            ExprKind::Block(b) | ExprKind::Loop { body: b, .. } => walk_block(b, out),
            ExprKind::ComptimeFor { body, .. } => walk_block(body, out),
            ExprKind::For { iter, body, .. } => {
                walk_expr(iter, out);
                walk_block(body, out);
            }
            ExprKind::Provide { providers, body } => {
                for p in providers {
                    walk_expr(p, out);
                }
                walk_block(body, out);
            }
            ExprKind::If { cond, then_branch, else_branch, .. } => {
                walk_expr(cond, out);
                walk_block(then_branch, out);
                if let Some(eb) = else_branch {
                    match eb {
                        slime_syntax::ast::ElseBranch::Block(b) => walk_block(b, out),
                        slime_syntax::ast::ElseBranch::If(e) => walk_expr(e, out),
                    }
                }
            }
            ExprKind::While { cond, body, .. } => {
                walk_expr(cond, out);
                walk_block(body, out);
            }
            ExprKind::Match { scrutinee, arms } => {
                walk_expr(scrutinee, out);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        walk_expr(g, out);
                    }
                    walk_expr(&arm.body, out);
                }
            }
            ExprKind::Binary { lhs, rhs, .. }
            | ExprKind::Index { base: lhs, index: rhs }
            | ExprKind::ArrayRepeat { value: lhs, count: rhs } => {
                walk_expr(lhs, out);
                walk_expr(rhs, out);
            }
            ExprKind::Range { start, end, .. } => {
                if let Some(s) = start {
                    walk_expr(s, out);
                }
                if let Some(e) = end {
                    walk_expr(e, out);
                }
            }
            ExprKind::Assert { cond, message } => {
                walk_expr(cond, out);
                if let Some(m) = message {
                    walk_expr(m, out);
                }
            }
            ExprKind::Unary { expr: inner, .. }
            | ExprKind::Field { base: inner, .. }
            | ExprKind::FieldProject { base: inner, .. }
            | ExprKind::TypeApply { expr: inner, .. }
            | ExprKind::Try { expr: inner }
            | ExprKind::Closure { body: inner, .. } => walk_expr(inner, out),
            ExprKind::Array(xs) | ExprKind::Tuple(xs) => {
                for x in xs {
                    walk_expr(x, out);
                }
            }
            ExprKind::MapLit(entries) => {
                for entry in entries {
                    walk_expr(&entry.key, out);
                    walk_expr(&entry.value, out);
                }
            }
            ExprKind::FormatString { parts } => {
                for part in parts {
                    if let slime_syntax::ast::FormatPart::Expr { expr: inner, .. } = part {
                        walk_expr(inner, out);
                    }
                }
            }
            ExprKind::StructLit { fields, rest, .. } => {
                for f in fields {
                    if let Some(v) = &f.value {
                        walk_expr(v, out);
                    }
                }
                if let Some(b) = rest {
                    walk_expr(b, out);
                }
            }
            ExprKind::Return { value: Some(e) }
            | ExprKind::Break { value: Some(e), .. }
            | ExprKind::Yield { value: e } => {
                walk_expr(e, out);
            }
            ExprKind::Literal(_)
            | ExprKind::Path(_)
            | ExprKind::EnumShorthand { args: None, .. }
            | ExprKind::Break { value: None, .. }
            | ExprKind::Continue { .. }
            | ExprKind::Return { value: None }
            | ExprKind::Error => {}
        }
    }
    fn walk_block(b: &Block, out: &mut Vec<(String, SrcSpan)>) {
        for stmt in &b.stmts {
            match &stmt.kind {
                StmtKind::Let { init, else_branch, .. } => {
                    walk_expr(init, out);
                    if let Some(eb) = else_branch {
                        walk_block(eb, out);
                    }
                }
                StmtKind::Expr { expr: e, .. } => walk_expr(e, out),
                StmtKind::Assign { target, value, .. } => {
                    walk_expr(target, out);
                    walk_expr(value, out);
                }
                _ => {}
            }
        }
        if let Some(tail) = &b.tail {
            walk_expr(tail, out);
        }
    }
    if !source.contains("embed(") {
        return Ok(BTreeMap::new());
    }
    let parsed = slime_syntax::parse_with_edition(FileId(0), source, slime_syntax::Edition::V05);
    let mut found = Vec::new();
    for item in &parsed.module.items {
        match &item.kind {
            ItemKind::Fn(f) => {
                if let Some(b) = &f.body {
                    walk_block(b, &mut found);
                }
            }
            ItemKind::Impl(imp) => {
                for sub in &imp.items {
                    if let ItemKind::Fn(f) = &sub.kind {
                        if let Some(b) = &f.body {
                            walk_block(b, &mut found);
                        }
                    }
                }
            }
            ItemKind::Const(c) => {
                if let Some(v) = &c.value {
                    walk_expr(v, &mut found);
                }
            }
            _ => {}
        }
    }
    fn norm_res(raw: &str) -> String {
        let s = raw.replace('\\', "/");
        s.strip_prefix("./").unwrap_or(&s).to_owned()
    }
    let mut hashes = BTreeMap::new();
    for (raw, span) in found {
        let normalized = norm_res(&raw);
        if let Some(allowed) = declared_resources {
            let norm_allowed: HashSet<String> =
                allowed.iter().map(|p| norm_res(p)).collect();
            if !norm_allowed.contains(&normalized) {
                return Err(vec![comptime_error(
                    format!(
                        "comptime read of `{normalized}` is not listed in `slime.toml` `resources`"
                    ),
                    span,
                    vec!["no ambient filesystem access allowed in comptime".to_owned()],
                )]);
            }
        } else {
            return Err(vec![comptime_error(
                format!(
                    "comptime read of `{normalized}` requires declaring it in `slime.toml` `resources`"
                ),
                span,
                vec!["no ambient filesystem access allowed in comptime".to_owned()],
            )]);
        }
        let path = slime_check::validate_embed_path(&raw, embed_root).map_err(|e| {
            vec![comptime_error(
                format!("invalid comptime resource `{normalized}`: {e}"),
                span,
                vec![],
            )]
        })?;
        let bytes = std::fs::read(&path).map_err(|e| {
            vec![comptime_error(
                format!("cannot read comptime resource `{normalized}`: {e}"),
                span,
                vec![],
            )]
        })?;
        hashes.insert(normalized, sha256_hex(&bytes));
    }
    Ok(hashes)
}

/// Formats a pure [`Value`] back into exact Slime literal source text (preserving IEEE-754
/// float bit patterns via `f32::from_bits` / `f64::from_bits` when needed).
#[inline(never)]
pub fn value_to_slime_literal(module: &Module, ty: &Type, val: &Value) -> Result<String, String> {
    match (ty, val) {
        (Type::Unit, Value::Unit) => Ok("()".to_owned()),
        (Type::Bool, Value::Bool(b)) => Ok(if *b { "true" } else { "false" }.to_owned()),
        (Type::I32, Value::I32(v)) => Ok(format!("{v}i32")),
        (Type::I64, Value::I64(v)) => Ok(if *v == i64::MIN {
            "(-9223372036854775807i64 - 1i64)".to_owned()
        } else {
            format!("{v}i64")
        }),
        (Type::U32, Value::U32(v)) => Ok(format!("{v}u32")),
        (Type::U64, Value::U64(v)) => Ok(format!("{v}u64")),
        (Type::F32, Value::F32(v)) => {
            let bits = v.to_bits();
            Ok(if v.is_nan() || (*v == 0.0 && v.is_sign_negative()) || v.is_infinite() {
                format!("f32.from_bits({bits}u32)")
            } else {
                format!("{v:?}f32")
            })
        }
        (Type::F64, Value::F64(v)) => {
            let bits = v.to_bits();
            Ok(if v.is_nan() || (*v == 0.0 && v.is_sign_negative()) || v.is_infinite() {
                format!("f64.from_bits({bits}u64)")
            } else {
                format!("{v:?}f64")
            })
        }
        (Type::Vec2, Value::Vec2([x, y])) => Ok(format!("vec2({x:?}f32, {y:?}f32)")),
        (Type::Vec3, Value::Vec3([x, y, z])) => Ok(format!("vec3({x:?}f32, {y:?}f32, {z:?}f32)")),
        (Type::Vec4, Value::Vec4([x, y, z, w])) => {
            Ok(format!("vec4({x:?}f32, {y:?}f32, {z:?}f32, {w:?}f32)"))
        }
        (Type::Array(elem, _), Value::Array(items)) => {
            let parts = items
                .iter()
                .map(|it| value_to_slime_literal(module, elem, it))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(format!("[{}]", parts.join(", ")))
        }
        (Type::Tuple(tys), Value::Tuple(items)) => {
            let parts = tys
                .iter()
                .zip(items)
                .map(|(t, it)| value_to_slime_literal(module, t, it))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(format!("({})", parts.join(", ")))
        }
        (Type::Struct(sid), Value::Struct { fields, .. }) => {
            let sdef = &module.structs[sid.index()];
            let parts = sdef
                .fields
                .iter()
                .zip(fields)
                .map(|(f, v)| {
                    Ok(format!(
                        "{}: {}",
                        f.name,
                        value_to_slime_literal(module, &f.ty, v)?
                    ))
                })
                .collect::<Result<Vec<_>, String>>()?;
            Ok(format!("{} {{ {} }}", sdef.name, parts.join(", ")))
        }
        _ => Err(format!("cannot format comptime value `{val:?}` of type `{ty:?}` as literal")),
    }
}

/// Normalizes capability/effect diagnostics emitted during comptime checking to `E0313`.
pub(crate) fn wrap_effect_diags(diags: Vec<Diagnostic>) -> Vec<Diagnostic> {
    diags
        .into_iter()
        .map(|d| {
            let code = d.code.as_ref().map(|c| c.as_str()).unwrap_or("");
            if matches!(code, "E0315" | "E0316" | "E_MISSING_CAPABILITY" | "E0501") {
                let sp = d
                    .labels
                    .first()
                    .map(|l| l.span)
                    .unwrap_or(SrcSpan::new(FileId(0), 0, 0));
                comptime_error(
                    format!("comptime evaluation forbids effect: {}", d.message),
                    sp,
                    vec!["no ambient filesystem, clock, network, or console effects allowed in comptime".to_owned()],
                )
            } else {
                d
            }
        })
        .collect()
}

/// Checks whether a MIR module executes `BinOp::Add`/`Sub`/`Mul` cleanly, helper for diagnostics.
pub(crate) fn comptime_error(message: String, span: SrcSpan, trace: Vec<String>) -> Diagnostic {
    let mut diag = Diagnostic::error(message).with_code("E0313");
    if !span.file.is_dummy() {
        diag = diag.with_primary(span, "compile-time evaluation failed here");
    }
    for line in trace {
        diag = diag.with_note(line);
    }
    diag
}

/// Ensures `val` maps to a constant MIR scalar/bit-exact operand when possible.
pub fn scalar_to_const_value(val: &Value) -> Option<ConstValue> {
    match val {
        Value::Unit => Some(ConstValue::Unit),
        Value::Bool(b) => Some(ConstValue::Bool(*b)),
        Value::I32(v) => Some(ConstValue::I32(*v)),
        Value::I64(v) => Some(ConstValue::I64(*v)),
        Value::U32(v) => Some(ConstValue::U32(*v)),
        Value::U64(v) => Some(ConstValue::U64(*v)),
        Value::F32(v) => Some(ConstValue::F32(*v)),
        Value::F64(v) => Some(ConstValue::F64(*v)),
        _ => None,
    }
}
