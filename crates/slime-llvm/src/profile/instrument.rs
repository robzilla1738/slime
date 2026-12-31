//! Race-free Slime-native PGO instrumentation (`PgoMode::Generate`).
//!
//! Emits fixed-size atomic counters for function entries, basic blocks, CFG
//! edges, and exact-bit-pattern scalar parameter values, paired with a tiny C11
//! runtime writer that emits SHA-256-verified canonical `slime-pgo-profile v1`
//! text to `$SLIME_PGO_OUT` on process exit. Normal builds link zero bytes of
//! this runtime.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use slime_mir::{Module, Terminator, Type};

use super::pgo::is_value_profile_scalar;

const MAX_VALUE_SITES: usize = 512;

/// Scalar value tag matching `slime_mir::opt::profile::const_arg_key`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ValKind {
    Bool = 0,
    I32 = 1,
    I64 = 2,
    U32 = 3,
    U64 = 4,
    F32 = 5,
    F64 = 6,
}

impl ValKind {
    fn from_type(ty: &Type) -> Option<Self> {
        match ty {
            Type::Bool => Some(Self::Bool),
            Type::I32 => Some(Self::I32),
            Type::I64 => Some(Self::I64),
            Type::U32 => Some(Self::U32),
            Type::U64 => Some(Self::U64),
            Type::F32 => Some(Self::F32),
            Type::F64 => Some(Self::F64),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
struct PgoFuncDesc {
    name: String,
}

#[derive(Clone, Debug)]
struct PgoBlockDesc {
    fn_idx: u32,
    bb_id: u32,
}

#[derive(Clone, Debug)]
struct PgoEdgeDesc {
    fn_idx: u32,
    from_bb: u32,
    to_bb: u32,
}

#[derive(Clone, Debug)]
struct PgoValSiteDesc {
    fn_idx: u32,
    param_idx: u32,
    kind: ValKind,
}

/// Deterministic counter-slot layout for an instrumented module.
#[derive(Clone, Debug)]
pub(crate) struct PgoGenPlan {
    pub(crate) target_triple: String,
    pub(crate) compiler_version: String,
    funcs: Vec<PgoFuncDesc>,
    blocks: Vec<PgoBlockDesc>,
    edges: Vec<PgoEdgeDesc>,
    val_sites: Vec<PgoValSiteDesc>,
    fn_slots: HashMap<u32, usize>,
    block_slots: HashMap<(u32, u32), usize>,
    edge_slots: HashMap<(u32, u32, u32), usize>,
    val_sites_by_fn: HashMap<u32, Vec<(usize, usize, ValKind)>>,
}

impl PgoGenPlan {
    pub(crate) fn new(module: &Module, target_triple: &str, compiler_version: &str) -> Self {
        // Build function descriptors in canonical sorted name order so the C11
        // writer emits canonical `slime-pgo-profile v1` directly.
        let mut eligible: BTreeMap<&str, &slime_mir::Function> = BTreeMap::new();
        for f in &module.functions {
            if f.extern_c.is_some()
                || f.intrinsic.is_some()
                || f.gpu_stage.is_some()
                || f.name.starts_with("__slime.")
            {
                continue;
            }
            eligible.insert(f.name.as_str(), f);
        }

        let mut funcs = Vec::with_capacity(eligible.len());
        let mut fn_slots = HashMap::with_capacity(eligible.len());
        let mut blocks = Vec::new();
        let mut block_slots = HashMap::new();
        let mut edges = Vec::new();
        let mut edge_slots = HashMap::new();
        let mut val_sites = Vec::new();
        let mut val_sites_by_fn: HashMap<u32, Vec<(usize, usize, ValKind)>> = HashMap::new();

        for (name, f) in eligible {
            let fn_idx = funcs.len();
            funcs.push(PgoFuncDesc {
                name: name.to_owned(),
            });
            fn_slots.insert(f.id.0, fn_idx);

            let mut sorted_bbs: Vec<_> = f.blocks.iter().collect();
            sorted_bbs.sort_by_key(|bb| bb.id.0);
            for bb in &sorted_bbs {
                let slot = blocks.len();
                blocks.push(PgoBlockDesc {
                    fn_idx: fn_idx as u32,
                    bb_id: bb.id.0,
                });
                block_slots.insert((f.id.0, bb.id.0), slot);
            }

            // Collect unique outgoing edges for Branch and SwitchInt in sorted `(from, to)` order.
            let mut edge_keys: BTreeMap<(u32, u32), ()> = BTreeMap::new();
            for bb in &sorted_bbs {
                match &bb.terminator {
                    Terminator::Branch {
                        then_block,
                        else_block,
                        ..
                    } => {
                        edge_keys.insert((bb.id.0, then_block.0), ());
                        edge_keys.insert((bb.id.0, else_block.0), ());
                    }
                    Terminator::SwitchInt {
                        targets, otherwise, ..
                    } => {
                        edge_keys.insert((bb.id.0, otherwise.0), ());
                        for (_, tb) in targets {
                            edge_keys.insert((bb.id.0, tb.0), ());
                        }
                    }
                    _ => {}
                }
            }
            for (from_bb, to_bb) in edge_keys.into_keys() {
                let slot = edges.len();
                edges.push(PgoEdgeDesc {
                    fn_idx: fn_idx as u32,
                    from_bb,
                    to_bb,
                });
                edge_slots.insert((f.id.0, from_bb, to_bb), slot);
            }

            // Value-profile scalar parameters of internal non-`main` functions.
            if !f.is_pub && f.name != "main" && f.blocks.len() <= 40 {
                for (pi, local) in f.param_locals().iter().enumerate() {
                    if val_sites.len() >= MAX_VALUE_SITES {
                        break;
                    }
                    if !is_value_profile_scalar(&local.ty) {
                        continue;
                    }
                    let Some(kind) = ValKind::from_type(&local.ty) else {
                        continue;
                    };
                    let site_idx = val_sites.len();
                    val_sites.push(PgoValSiteDesc {
                        fn_idx: fn_idx as u32,
                        param_idx: pi as u32,
                        kind,
                    });
                    val_sites_by_fn
                        .entry(f.id.0)
                        .or_default()
                        .push((pi, site_idx, kind));
                }
            }
        }

        Self {
            target_triple: target_triple.to_owned(),
            compiler_version: compiler_version.to_owned(),
            funcs,
            blocks,
            edges,
            val_sites,
            fn_slots,
            block_slots,
            edge_slots,
            val_sites_by_fn,
        }
    }

    pub(crate) fn fn_slot(&self, func_id: u32) -> Option<usize> {
        self.fn_slots.get(&func_id).copied()
    }

    pub(crate) fn block_slot(&self, func_id: u32, bb_id: u32) -> Option<usize> {
        self.block_slots.get(&(func_id, bb_id)).copied()
    }

    pub(crate) fn edge_slot(&self, func_id: u32, from_bb: u32, to_bb: u32) -> Option<usize> {
        self.edge_slots.get(&(func_id, from_bb, to_bb)).copied()
    }

    pub(crate) fn fn_val_sites(&self, func_id: u32) -> &[(usize, usize, ValKind)] {
        self.val_sites_by_fn.get(&func_id).map_or(&[], Vec::as_slice)
    }

    /// Emits counter arrays, descriptor metadata globals, and runtime declarations.
    pub(crate) fn emit_ir_globals(&self, out: &mut String) {
        let _ = writeln!(out, "; --- V04 PGO instrumentation counters ---");
        let n_fn = self.funcs.len().max(1);
        let n_bb = self.blocks.len().max(1);
        let n_ed = self.edges.len().max(1);
        let n_vs = self.val_sites.len().max(1);

        emit_cstr(out, "@__slime_pgo_target", &self.target_triple);
        emit_cstr(out, "@__slime_pgo_compiler", &self.compiler_version);
        let _ = writeln!(
            out,
            "@__slime_pgo_fn_counts = global [{n_fn} x i64] zeroinitializer, align 8"
        );
        let _ = writeln!(
            out,
            "@__slime_pgo_bb_counts = global [{n_bb} x i64] zeroinitializer, align 8"
        );
        let _ = writeln!(
            out,
            "@__slime_pgo_edge_counts = global [{n_ed} x i64] zeroinitializer, align 8"
        );
        let _ = writeln!(
            out,
            "@__slime_pgo_fn_len = constant i32 {}",
            self.funcs.len()
        );
        let _ = writeln!(
            out,
            "@__slime_pgo_bb_len = constant i32 {}",
            self.blocks.len()
        );
        let _ = writeln!(
            out,
            "@__slime_pgo_edge_len = constant i32 {}",
            self.edges.len()
        );
        let _ = writeln!(
            out,
            "@__slime_pgo_val_len = constant i32 {}",
            self.val_sites.len()
        );

        for (i, f) in self.funcs.iter().enumerate() {
            emit_cstr(out, &format!("@__slime_pgo_fn_name_{i}"), &f.name);
        }
        let _ = write!(out, "@__slime_pgo_fn_names = constant [{n_fn} x ptr] [");
        if self.funcs.is_empty() {
            let _ = write!(out, "ptr null");
        } else {
            for i in 0..self.funcs.len() {
                if i > 0 {
                    out.push_str(", ");
                }
                let _ = write!(out, "ptr @__slime_pgo_fn_name_{i}");
            }
        }
        let _ = writeln!(out, "], align 8");

        emit_i32_array(
            out,
            "@__slime_pgo_bb_fn",
            self.blocks.iter().map(|b| b.fn_idx),
        );
        emit_i32_array(
            out,
            "@__slime_pgo_bb_id",
            self.blocks.iter().map(|b| b.bb_id),
        );
        emit_i32_array(
            out,
            "@__slime_pgo_edge_fn",
            self.edges.iter().map(|e| e.fn_idx),
        );
        emit_i32_array(
            out,
            "@__slime_pgo_edge_from",
            self.edges.iter().map(|e| e.from_bb),
        );
        emit_i32_array(
            out,
            "@__slime_pgo_edge_to",
            self.edges.iter().map(|e| e.to_bb),
        );
        emit_i32_array(
            out,
            "@__slime_pgo_val_fn",
            self.val_sites.iter().map(|v| v.fn_idx),
        );
        emit_i32_array(
            out,
            "@__slime_pgo_val_param",
            self.val_sites.iter().map(|v| v.param_idx),
        );
        emit_i32_array(
            out,
            "@__slime_pgo_val_kind",
            self.val_sites.iter().map(|v| v.kind as u32),
        );
        // Reserve 4 slots * 3 i64 words (state, val_bits, hits) per value site.
        let n_val_words = n_vs * 12;
        let _ = writeln!(
            out,
            "@__slime_pgo_val_table = global [{n_val_words} x i64] zeroinitializer, align 8"
        );
        let _ = writeln!(out, "declare void @__slime_pgo_record_val(i32, i64) nounwind");
        let _ = writeln!(out);
    }

    pub(crate) fn emit_fn_entry(&self, out: &mut String, func_id: u32, param_tys: &[Type]) {
        if let Some(slot) = self.fn_slot(func_id) {
            let n = self.funcs.len().max(1);
            let _ = writeln!(
                out,
                "  %pgo_f_{slot} = atomicrmw add ptr getelementptr inbounds ([{n} x i64], ptr @__slime_pgo_fn_counts, i64 0, i64 {slot}), i64 1 monotonic, align 8"
            );
        }
        for &(pi, site_idx, kind) in self.fn_val_sites(func_id) {
            let Some(ty) = param_tys.get(pi) else {
                continue;
            };
            if matches!(ty, Type::Unit) {
                continue;
            }
            let bits = match kind {
                ValKind::Bool => {
                    let t = format!("%pgo_vb_{site_idx}");
                    let _ = writeln!(out, "  {t} = zext i1 %p{pi} to i64");
                    t
                }
                ValKind::I32 => {
                    let t = format!("%pgo_vi_{site_idx}");
                    let _ = writeln!(out, "  {t} = sext i32 %p{pi} to i64");
                    t
                }
                ValKind::U32 => {
                    let t = format!("%pgo_vu_{site_idx}");
                    let _ = writeln!(out, "  {t} = zext i32 %p{pi} to i64");
                    t
                }
                ValKind::I64 | ValKind::U64 => format!("%p{pi}"),
                ValKind::F32 => {
                    let b = format!("%pgo_fb_{site_idx}");
                    let t = format!("%pgo_fz_{site_idx}");
                    let _ = writeln!(out, "  {b} = bitcast float %p{pi} to i32");
                    let _ = writeln!(out, "  {t} = zext i32 {b} to i64");
                    t
                }
                ValKind::F64 => {
                    let b = format!("%pgo_db_{site_idx}");
                    let _ = writeln!(out, "  {b} = bitcast double %p{pi} to i64");
                    b
                }
            };
            let _ = writeln!(
                out,
                "  call void @__slime_pgo_record_val(i32 {site_idx}, i64 {bits})"
            );
        }
    }

    pub(crate) fn emit_block_entry(&self, out: &mut String, func_id: u32, bb_id: u32) {
        if let Some(slot) = self.block_slot(func_id, bb_id) {
            let n = self.blocks.len().max(1);
            let _ = writeln!(
                out,
                "  %pgo_b_{slot} = atomicrmw add ptr getelementptr inbounds ([{n} x i64], ptr @__slime_pgo_bb_counts, i64 0, i64 {slot}), i64 1 monotonic, align 8"
            );
        }
    }

    pub(crate) fn emit_edge_inc(&self, out: &mut String, func_id: u32, from_bb: u32, to_bb: u32, uniq: u32) {
        if let Some(slot) = self.edge_slot(func_id, from_bb, to_bb) {
            let n = self.edges.len().max(1);
            let _ = writeln!(
                out,
                "  %pgo_e_{uniq} = atomicrmw add ptr getelementptr inbounds ([{n} x i64], ptr @__slime_pgo_edge_counts, i64 0, i64 {slot}), i64 1 monotonic, align 8"
            );
        }
    }
}

fn emit_cstr(out: &mut String, name: &str, text: &str) {
    let n = text.len() + 1;
    let _ = write!(out, "{name} = constant [{n} x i8] c\"");
    for b in text.bytes().chain([0]) {
        if (0x20..=0x7E).contains(&b) && b != b'"' && b != b'\\' {
            out.push(b as char);
        } else {
            let _ = write!(out, "\\{b:02X}");
        }
    }
    let _ = writeln!(out, "\", align 1");
}

fn emit_i32_array(out: &mut String, name: &str, values: impl ExactSizeIterator<Item = u32>) {
    let len = values.len();
    let n = len.max(1);
    let _ = write!(out, "{name} = constant [{n} x i32] [");
    if len == 0 {
        let _ = write!(out, "i32 0");
    } else {
        for (i, v) in values.enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "i32 {v}");
        }
    }
    let _ = writeln!(out, "], align 4");
}

/// Self-contained C11 runtime linked strictly in `PgoMode::Generate` builds.
/// Writes canonical SHA-256-verified `slime-pgo-profile v1` to `$SLIME_PGO_OUT`.
pub(crate) const SLIME_PGO_RT_C: &str = r#"
#include <inttypes.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#include <process.h>
#define pgo_getpid() ((unsigned long)_getpid())
#else
#include <unistd.h>
#define pgo_getpid() ((unsigned long)getpid())
#endif

extern const char __slime_pgo_target[];
extern const char __slime_pgo_compiler[];
extern const int32_t __slime_pgo_fn_len;
extern const int32_t __slime_pgo_bb_len;
extern const int32_t __slime_pgo_edge_len;
extern const int32_t __slime_pgo_val_len;
extern const char *const __slime_pgo_fn_names[];
extern _Atomic uint64_t __slime_pgo_fn_counts[];
extern const int32_t __slime_pgo_bb_fn[];
extern const int32_t __slime_pgo_bb_id[];
extern _Atomic uint64_t __slime_pgo_bb_counts[];
extern const int32_t __slime_pgo_edge_fn[];
extern const int32_t __slime_pgo_edge_from[];
extern const int32_t __slime_pgo_edge_to[];
extern _Atomic uint64_t __slime_pgo_edge_counts[];
extern const int32_t __slime_pgo_val_fn[];
extern const int32_t __slime_pgo_val_param[];
extern const int32_t __slime_pgo_val_kind[];
extern _Atomic uint64_t __slime_pgo_val_table[];

static _Atomic int s_pgo_dumped = 0;

void __slime_pgo_record_val(int32_t site, uint64_t bits) {
    if (site < 0 || site >= __slime_pgo_val_len) return;
    _Atomic uint64_t *base = &__slime_pgo_val_table[(size_t)site * 12u];
    for (int i = 0; i < 4; ++i) {
        _Atomic uint64_t *s = &base[i * 3];
        if (atomic_load_explicit(&s[0], memory_order_acquire) == 2u &&
            atomic_load_explicit(&s[1], memory_order_relaxed) == bits) {
            atomic_fetch_add_explicit(&s[2], 1u, memory_order_relaxed);
            return;
        }
    }
    for (int i = 0; i < 4; ++i) {
        _Atomic uint64_t *s = &base[i * 3];
        uint64_t exp = 0u;
        if (atomic_compare_exchange_strong_explicit(
                &s[0], &exp, 1u, memory_order_acq_rel, memory_order_acquire)) {
            atomic_store_explicit(&s[1], bits, memory_order_relaxed);
            atomic_store_explicit(&s[2], 1u, memory_order_relaxed);
            atomic_store_explicit(&s[0], 2u, memory_order_release);
            return;
        }
        if (exp == 2u && atomic_load_explicit(&s[1], memory_order_relaxed) == bits) {
            atomic_fetch_add_explicit(&s[2], 1u, memory_order_relaxed);
            return;
        }
    }
}

typedef struct {
    uint32_t state[8];
    uint64_t bitlen;
    uint8_t buf[64];
    size_t len;
} pgo_sha256_t;

static uint32_t pgo_rotr(uint32_t x, uint32_t n) {
    return (x >> n) | (x << (32u - n));
}

static void pgo_sha256_block(pgo_sha256_t *ctx, const uint8_t d[64]) {
    static const uint32_t K[64] = {
        0x428a2f98u,0x71374491u,0xb5c0fbcfu,0xe9b5dba5u,0x3956c25bu,0x59f111f1u,0x923f82a4u,0xab1c5ed5u,
        0xd807aa98u,0x12835b01u,0x243185beu,0x550c7dc3u,0x72be5d74u,0x80deb1feu,0x9bdc06a7u,0xc19bf174u,
        0xe49b69c1u,0xefbe4786u,0x0fc19dc6u,0x240ca1ccu,0x2de92c6fu,0x4a7484aau,0x5cb0a9dcu,0x76f988dau,
        0x983e5152u,0xa831c66du,0xb00327c8u,0xbf597fc7u,0xc6e00bf3u,0xd5a79147u,0x06ca6351u,0x14292967u,
        0x27b70a85u,0x2e1b2138u,0x4d2c6dfcu,0x53380d13u,0x650a7354u,0x766a0abbu,0x81c2c92eu,0x92722c85u,
        0xa2bfe8a1u,0xa81a664bu,0xc24b8b70u,0xc76c51a3u,0xd192e819u,0xd6990624u,0xf40e3585u,0x106aa070u,
        0x19a4c116u,0x1e376c08u,0x2748774cu,0x34b0bcb5u,0x391c0cb3u,0x4ed8aa4au,0x5b9cca4fu,0x682e6ff3u,
        0x748f82eeu,0x78a5636fu,0x84c87814u,0x8cc70208u,0x90befffau,0xa4506cebu,0xbef9a3f7u,0xc67178f2u
    };
    uint32_t w[64];
    for (int i = 0; i < 16; ++i) {
        w[i] = ((uint32_t)d[i*4] << 24) | ((uint32_t)d[i*4+1] << 16) |
               ((uint32_t)d[i*4+2] << 8) | (uint32_t)d[i*4+3];
    }
    for (int i = 16; i < 64; ++i) {
        uint32_t s0 = pgo_rotr(w[i-15], 7) ^ pgo_rotr(w[i-15], 18) ^ (w[i-15] >> 3);
        uint32_t s1 = pgo_rotr(w[i-2], 17) ^ pgo_rotr(w[i-2], 19) ^ (w[i-2] >> 10);
        w[i] = w[i-16] + s0 + w[i-7] + s1;
    }
    uint32_t a=ctx->state[0], b=ctx->state[1], c=ctx->state[2], dd=ctx->state[3];
    uint32_t e=ctx->state[4], f=ctx->state[5], g=ctx->state[6], h=ctx->state[7];
    for (int i = 0; i < 64; ++i) {
        uint32_t s1 = pgo_rotr(e, 6) ^ pgo_rotr(e, 11) ^ pgo_rotr(e, 25);
        uint32_t ch = (e & f) ^ ((~e) & g);
        uint32_t t1 = h + s1 + ch + K[i] + w[i];
        uint32_t s0 = pgo_rotr(a, 2) ^ pgo_rotr(a, 13) ^ pgo_rotr(a, 22);
        uint32_t maj = (a & b) ^ (a & c) ^ (b & c);
        uint32_t t2 = s0 + maj;
        h = g; g = f; f = e; e = dd + t1; dd = c; c = b; b = a; a = t1 + t2;
    }
    ctx->state[0] += a; ctx->state[1] += b; ctx->state[2] += c; ctx->state[3] += dd;
    ctx->state[4] += e; ctx->state[5] += f; ctx->state[6] += g; ctx->state[7] += h;
}

static void pgo_sha256_init(pgo_sha256_t *ctx) {
    ctx->state[0]=0x6a09e667u; ctx->state[1]=0xbb67ae85u; ctx->state[2]=0x3c6ef372u; ctx->state[3]=0xa54ff53au;
    ctx->state[4]=0x510e527fu; ctx->state[5]=0x9b05688cu; ctx->state[6]=0x1f83d9abu; ctx->state[7]=0x5be0cd19u;
    ctx->bitlen = 0; ctx->len = 0;
}

static void pgo_sha256_update(pgo_sha256_t *ctx, const void *ptr, size_t n) {
    const uint8_t *p = (const uint8_t *)ptr;
    ctx->bitlen += (uint64_t)n * 8u;
    while (n > 0) {
        size_t take = 64u - ctx->len;
        if (take > n) take = n;
        memcpy(ctx->buf + ctx->len, p, take);
        ctx->len += take; p += take; n -= take;
        if (ctx->len == 64u) { pgo_sha256_block(ctx, ctx->buf); ctx->len = 0; }
    }
}

static void pgo_sha256_final_hex(pgo_sha256_t *ctx, char out_hex[65]) {
    ctx->buf[ctx->len++] = 0x80u;
    if (ctx->len > 56u) {
        while (ctx->len < 64u) ctx->buf[ctx->len++] = 0;
        pgo_sha256_block(ctx, ctx->buf); ctx->len = 0;
    }
    while (ctx->len < 56u) ctx->buf[ctx->len++] = 0;
    for (int i = 7; i >= 0; --i) ctx->buf[ctx->len++] = (uint8_t)(ctx->bitlen >> (i * 8));
    pgo_sha256_block(ctx, ctx->buf);
    for (int i = 0; i < 8; ++i) snprintf(out_hex + i * 8, 9, "%08x", ctx->state[i]);
    out_hex[64] = '\0';
}

static void hash_u32(pgo_sha256_t *s, uint32_t v) {
    uint8_t b[4] = {(uint8_t)v, (uint8_t)(v>>8), (uint8_t)(v>>16), (uint8_t)(v>>24)};
    pgo_sha256_update(s, b, 4);
}

static void hash_u64(pgo_sha256_t *s, uint64_t v) {
    uint8_t b[8];
    for (int i = 0; i < 8; ++i) b[i] = (uint8_t)(v >> (i * 8));
    pgo_sha256_update(s, b, 8);
}

static void hash_str(pgo_sha256_t *s, const char *str) {
    size_t n = strlen(str);
    hash_u64(s, (uint64_t)n);
    pgo_sha256_update(s, str, n);
}

static void write_escaped(FILE *fp, const char *s) {
    if (!*s) { fputs("%empty", fp); return; }
    for (const unsigned char *p = (const unsigned char *)s; *p; ++p) {
        unsigned char c = *p;
        if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') ||
            (c >= '0' && c <= '9') || c == '_' || c == '-' || c == '.' || c == ':' || c == '/') {
            fputc(c, fp);
        } else {
            fprintf(fp, "%%%02x", c);
        }
    }
}

static void format_val_key(int32_t kind, uint64_t bits, char out[48]) {
    switch (kind) {
        case 0: snprintf(out, 48, "bool:%s", bits ? "true" : "false"); break;
        case 1: snprintf(out, 48, "i32:%d", (int32_t)(uint32_t)bits); break;
        case 2: snprintf(out, 48, "i64:%" PRId64, (int64_t)bits); break;
        case 3: snprintf(out, 48, "u32:%u", (uint32_t)bits); break;
        case 4: snprintf(out, 48, "u64:%" PRIu64, bits); break;
        case 5: snprintf(out, 48, "f32:0x%08x", (uint32_t)bits); break;
        case 6: snprintf(out, 48, "f64:0x%016" PRIx64, bits); break;
        default: out[0] = '\0'; break;
    }
}

typedef struct {
    const char *fn_name;
    uint32_t param_idx;
    char key[48];
    uint64_t hits;
} pgo_carg_t;

static int cmp_carg(const void *a, const void *b) {
    const pgo_carg_t *x = (const pgo_carg_t *)a;
    const pgo_carg_t *y = (const pgo_carg_t *)b;
    int c = strcmp(x->fn_name, y->fn_name);
    if (c != 0) return c;
    if (x->param_idx != y->param_idx) return x->param_idx < y->param_idx ? -1 : 1;
    return strcmp(x->key, y->key);
}

static void __slime_pgo_dump_impl(void) {
    const char *out_path = getenv("SLIME_PGO_OUT");
    if (!out_path || !*out_path) return;
    int expected = 0;
    if (!atomic_compare_exchange_strong(&s_pgo_dumped, &expected, 1)) return;

    size_t n_fn = (size_t)(__slime_pgo_fn_len > 0 ? __slime_pgo_fn_len : 0);
    size_t n_bb = (size_t)(__slime_pgo_bb_len > 0 ? __slime_pgo_bb_len : 0);
    size_t n_ed = (size_t)(__slime_pgo_edge_len > 0 ? __slime_pgo_edge_len : 0);
    uint64_t *snap_fn = n_fn ? (uint64_t *)malloc(n_fn * sizeof(uint64_t)) : NULL;
    uint64_t *snap_bb = n_bb ? (uint64_t *)malloc(n_bb * sizeof(uint64_t)) : NULL;
    uint64_t *snap_ed = n_ed ? (uint64_t *)malloc(n_ed * sizeof(uint64_t)) : NULL;
    if ((n_fn && !snap_fn) || (n_bb && !snap_bb) || (n_ed && !snap_ed)) {
        free(snap_fn); free(snap_bb); free(snap_ed);
        return;
    }
    for (size_t i = 0; i < n_fn; ++i)
        snap_fn[i] = atomic_load_explicit(&__slime_pgo_fn_counts[i], memory_order_relaxed);
    for (size_t i = 0; i < n_bb; ++i)
        snap_bb[i] = atomic_load_explicit(&__slime_pgo_bb_counts[i], memory_order_relaxed);
    for (size_t i = 0; i < n_ed; ++i)
        snap_ed[i] = atomic_load_explicit(&__slime_pgo_edge_counts[i], memory_order_relaxed);

    size_t max_cargs = (size_t)(__slime_pgo_val_len > 0 ? __slime_pgo_val_len : 0) * 4u;
    pgo_carg_t *cargs = max_cargs ? (pgo_carg_t *)malloc(max_cargs * sizeof(pgo_carg_t)) : NULL;
    if (max_cargs && !cargs) {
        free(snap_fn); free(snap_bb); free(snap_ed);
        return;
    }
    size_t n_cargs = 0;
    if (cargs) {
        for (int32_t si = 0; si < __slime_pgo_val_len; ++si) {
            _Atomic uint64_t *base = &__slime_pgo_val_table[(size_t)si * 12u];
            const char *fn_name = __slime_pgo_fn_names[__slime_pgo_val_fn[si]];
            uint32_t param_idx = (uint32_t)__slime_pgo_val_param[si];
            int32_t kind = __slime_pgo_val_kind[si];
            for (int k = 0; k < 4; ++k) {
                _Atomic uint64_t *s = &base[k * 3];
                if (atomic_load_explicit(&s[0], memory_order_acquire) != 2u) continue;
                uint64_t hits = atomic_load_explicit(&s[2], memory_order_relaxed);
                if (hits == 0u) continue;
                pgo_carg_t item;
                item.fn_name = fn_name;
                item.param_idx = param_idx;
                format_val_key(kind, atomic_load_explicit(&s[1], memory_order_relaxed), item.key);
                if (!item.key[0]) continue;
                item.hits = hits;
                cargs[n_cargs++] = item;
            }
        }
        if (n_cargs > 1) qsort(cargs, n_cargs, sizeof(pgo_carg_t), cmp_carg);
        size_t w = 0;
        for (size_t r = 0; r < n_cargs; ++r) {
            if (w > 0 && cmp_carg(&cargs[w - 1], &cargs[r]) == 0) {
                uint64_t sum = cargs[w - 1].hits + cargs[r].hits;
                cargs[w - 1].hits = sum < cargs[w - 1].hits ? UINT64_MAX : sum;
            } else {
                cargs[w++] = cargs[r];
            }
        }
        n_cargs = w;
    }

    pgo_sha256_t sha;
    pgo_sha256_init(&sha);
    pgo_sha256_update(&sha, "SLIME_PGO_PROFILE_V1\0", 21);
    hash_u32(&sha, 1u);
    hash_str(&sha, __slime_pgo_target);
    hash_str(&sha, __slime_pgo_compiler);

    hash_u64(&sha, (uint64_t)n_fn);
    for (size_t i = 0; i < n_fn; ++i) {
        hash_str(&sha, __slime_pgo_fn_names[i]);
        hash_u64(&sha, snap_fn[i]);
    }
    hash_u64(&sha, (uint64_t)n_bb);
    for (size_t i = 0; i < n_bb; ++i) {
        hash_str(&sha, __slime_pgo_fn_names[__slime_pgo_bb_fn[i]]);
        hash_u32(&sha, (uint32_t)__slime_pgo_bb_id[i]);
        hash_u64(&sha, snap_bb[i]);
    }
    hash_u64(&sha, (uint64_t)n_ed);
    for (size_t i = 0; i < n_ed; ++i) {
        hash_str(&sha, __slime_pgo_fn_names[__slime_pgo_edge_fn[i]]);
        hash_u32(&sha, (uint32_t)__slime_pgo_edge_from[i]);
        hash_u32(&sha, (uint32_t)__slime_pgo_edge_to[i]);
        hash_u64(&sha, snap_ed[i]);
    }
    hash_u64(&sha, (uint64_t)n_cargs);
    for (size_t i = 0; i < n_cargs; ++i) {
        hash_str(&sha, cargs[i].fn_name);
        hash_u64(&sha, (uint64_t)cargs[i].param_idx);
        hash_str(&sha, cargs[i].key);
        hash_u64(&sha, cargs[i].hits);
    }
    char hex[65];
    pgo_sha256_final_hex(&sha, hex);

    size_t plen = strlen(out_path);
    char *tmp = (char *)malloc(plen + 32u);
    if (!tmp) { free(snap_fn); free(snap_bb); free(snap_ed); free(cargs); return; }
    snprintf(tmp, plen + 32u, "%s.tmp.%lu", out_path, pgo_getpid());
    FILE *fp = fopen(tmp, "wb");
    if (!fp) { free(tmp); free(snap_fn); free(snap_bb); free(snap_ed); free(cargs); return; }

    fputs("slime-pgo-profile v1\n", fp);
    fprintf(fp, "sha256 %s\n", hex);
    fputs("target ", fp); write_escaped(fp, __slime_pgo_target); fputc('\n', fp);
    fputs("compiler ", fp); write_escaped(fp, __slime_pgo_compiler); fputc('\n', fp);

    for (size_t i = 0; i < n_fn; ++i) {
        fputs("fn ", fp); write_escaped(fp, __slime_pgo_fn_names[i]);
        fprintf(fp, " %" PRIu64 "\n", snap_fn[i]);
    }
    for (size_t i = 0; i < n_bb; ++i) {
        fputs("bb ", fp); write_escaped(fp, __slime_pgo_fn_names[__slime_pgo_bb_fn[i]]);
        fprintf(fp, " %u %" PRIu64 "\n", (uint32_t)__slime_pgo_bb_id[i], snap_bb[i]);
    }
    for (size_t i = 0; i < n_ed; ++i) {
        fputs("edge ", fp); write_escaped(fp, __slime_pgo_fn_names[__slime_pgo_edge_fn[i]]);
        fprintf(fp, " %u %u %" PRIu64 "\n",
                (uint32_t)__slime_pgo_edge_from[i], (uint32_t)__slime_pgo_edge_to[i], snap_ed[i]);
    }
    for (size_t i = 0; i < n_cargs; ++i) {
        fputs("carg ", fp); write_escaped(fp, cargs[i].fn_name);
        fprintf(fp, " %u ", cargs[i].param_idx); write_escaped(fp, cargs[i].key);
        fprintf(fp, " %" PRIu64 "\n", cargs[i].hits);
    }

    int ok = !ferror(fp) && (fflush(fp) == 0);
    if (fclose(fp) != 0) ok = 0;
    if (ok) {
#ifdef _WIN32
        remove(out_path);
#endif
        if (rename(tmp, out_path) != 0) {
            remove(tmp);
        }
    } else {
        remove(tmp);
    }
    free(tmp);
    free(snap_fn);
    free(snap_bb);
    free(snap_ed);
    free(cargs);
}

__attribute__((destructor))
static void __slime_pgo_dtor(void) {
    __slime_pgo_dump_impl();
}

__attribute__((constructor))
static void __slime_pgo_ctor(void) {
    atexit(__slime_pgo_dump_impl);
}
"#;
