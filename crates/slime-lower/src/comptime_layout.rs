//! Dependency-free SHA-256 hasher and target CPU/GPU `std140` struct layout reflection (`L08`).

use std::collections::{HashMap, HashSet};

use slime_check::PointerWidth;

/// Minimal FIPS 180-4 SHA-256 hasher (dependency-free for `slime-lower`).
#[derive(Clone)]
pub struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    /// Creates a new SHA-256 hasher.
    pub fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    /// Absorbs arbitrary bytes into the digest.
    #[inline(never)]
    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.saturating_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    /// Absorbs a length-prefixed UTF-8 string into the digest.
    #[inline(never)]
    pub fn update_str(&mut self, s: &str) {
        self.update(&(s.len() as u64).to_le_bytes());
        self.update(s.as_bytes());
    }

    /// Absorbs a little-endian `u64` into the digest.
    #[inline(never)]
    pub fn update_u64(&mut self, v: u64) {
        self.update(&v.to_le_bytes());
    }

    /// Finalizes the digest and returns raw 32-byte SHA-256 output.
    #[inline(never)]
    pub fn finish_bytes(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.update(&[0x80]);
        let zeros = [0u8; 64];
        if self.buf_len > 56 {
            self.update(&zeros[..64 - self.buf_len]);
        }
        self.update(&zeros[..56 - self.buf_len]);
        self.update(&bit_len.to_be_bytes());
        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    /// Finalizes the digest and returns lowercase hex.
    #[inline(never)]
    pub fn finish_hex(self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let bytes = self.finish_bytes();
        let mut out = String::with_capacity(64);
        for b in bytes {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
        out
    }

    #[inline(never)]
    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

/// Computes SHA-256 hex digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finish_hex()
}

/// Target CPU and GPU `std140` byte layout for one struct field.
#[derive(Clone, Debug, Default)]
pub struct FieldLayoutInfo {
    /// CPU byte offset from start of struct.
    pub offset: usize,
    /// CPU byte size.
    pub size: usize,
    /// CPU byte alignment.
    pub align: usize,
    /// GPU `std140` byte offset (`0` for non-GPU field types).
    pub gpu_offset: usize,
    /// GPU `std140` byte size (`0` for non-GPU field types).
    pub gpu_size: usize,
    /// GPU `std140` byte alignment (`0` for non-GPU field types).
    pub gpu_align: usize,
}

/// Target CPU and GPU `std140` byte layout for a struct declaration.
#[derive(Clone, Debug, Default)]
pub struct DeclLayout {
    /// Total CPU struct byte size.
    pub size: usize,
    /// Total CPU struct byte alignment.
    pub align: usize,
    /// Total GPU `std140` struct byte size (`0` if not GPU-layoutable).
    pub gpu_size: usize,
    /// Total GPU `std140` struct byte alignment (`0` if not GPU-layoutable).
    pub gpu_align: usize,
    /// Per-field layouts in declaration order.
    pub fields: Vec<FieldLayoutInfo>,
}

#[inline(never)]
fn ty_to_gpu_layout_ty(
    hir: &slime_hir::HirModule,
    ty: &slime_check::Ty,
    gpu_mod: &mut slime_gpu::GpuModule,
    structs: &mut HashMap<slime_hir::DefId, slime_gpu::GpuStructId>,
    visiting: &mut HashSet<slime_hir::DefId>,
) -> Option<slime_gpu::GpuType> {
    use slime_check::{ConstLen, FloatTy, IntTy, Ty, VecElem};
    use slime_gpu::{GpuScalar, GpuType, GpuVecSize};
    match ty {
        Ty::Bool => Some(GpuType::Scalar(GpuScalar::Bool)),
        Ty::Int(IntTy::I32) => Some(GpuType::Scalar(GpuScalar::I32)),
        Ty::Int(IntTy::U32) => Some(GpuType::Scalar(GpuScalar::U32)),
        Ty::Float(FloatTy::F32) => Some(GpuType::Scalar(GpuScalar::F32)),
        Ty::Vec(VecElem::F32, 2) => Some(GpuType::Vector { size: GpuVecSize::Bi, scalar: GpuScalar::F32 }),
        Ty::Vec(VecElem::F32, 3) => Some(GpuType::Vector { size: GpuVecSize::Tri, scalar: GpuScalar::F32 }),
        Ty::Vec(VecElem::F32, 4) => Some(GpuType::Vector { size: GpuVecSize::Quad, scalar: GpuScalar::F32 }),
        Ty::Vec(VecElem::I32, 2) => Some(GpuType::Vector { size: GpuVecSize::Bi, scalar: GpuScalar::I32 }),
        Ty::Vec(VecElem::I32, 3) => Some(GpuType::Vector { size: GpuVecSize::Tri, scalar: GpuScalar::I32 }),
        Ty::Vec(VecElem::I32, 4) => Some(GpuType::Vector { size: GpuVecSize::Quad, scalar: GpuScalar::I32 }),
        Ty::Vec(VecElem::U32, 2) => Some(GpuType::Vector { size: GpuVecSize::Bi, scalar: GpuScalar::U32 }),
        Ty::Vec(VecElem::U32, 3) => Some(GpuType::Vector { size: GpuVecSize::Tri, scalar: GpuScalar::U32 }),
        Ty::Vec(VecElem::U32, 4) => Some(GpuType::Vector { size: GpuVecSize::Quad, scalar: GpuScalar::U32 }),
        Ty::Mat(2) => Some(GpuType::Matrix { cols: GpuVecSize::Bi, rows: GpuVecSize::Bi }),
        Ty::Mat(3) => Some(GpuType::Matrix { cols: GpuVecSize::Tri, rows: GpuVecSize::Tri }),
        Ty::Mat(4) => Some(GpuType::Matrix { cols: GpuVecSize::Quad, rows: GpuVecSize::Quad }),
        Ty::Array(elem, Some(ConstLen::Value(len))) => {
            let inner = ty_to_gpu_layout_ty(hir, elem, gpu_mod, structs, visiting)?;
            Some(GpuType::Array {
                elem: Box::new(inner),
                len: u32::try_from(*len).ok()?,
            })
        }
        Ty::Named(did, args) => {
            if let Some(&sid) = structs.get(did) {
                return Some(GpuType::Struct(sid));
            }
            if !visiting.insert(*did) {
                return None;
            }
            let sdef = hir.structs.get(did)?;
            let mut fields = Vec::with_capacity(sdef.fields.len());
            for f in &sdef.fields {
                let fty = slime_check::ty::subst_ty(&slime_check::resolve_hir_type(hir, &f.ty), args);
                let gty = match ty_to_gpu_layout_ty(hir, &fty, gpu_mod, structs, visiting) {
                    Some(g) => g,
                    None => {
                        visiting.remove(did);
                        return None;
                    }
                };
                fields.push(slime_gpu::GpuStructField {
                    name: f.name.clone(),
                    ty: gty,
                    binding: None,
                });
            }
            visiting.remove(did);
            let sid = slime_gpu::GpuStructId(gpu_mod.structs.len() as u32);
            gpu_mod.structs.push(slime_gpu::GpuStructDef {
                name: sdef.name.clone(),
                fields,
                is_copy: sdef.attrs.is_copy,
            });
            structs.insert(*did, sid);
            Some(GpuType::Struct(sid))
        }
        _ => None,
    }
}

/// Computes target CPU (via `slime-interop`) and GPU `std140` (via `slime-gpu`)
/// layout metadata for a struct declaration. Non-GPU fields retain `0` for GPU metrics.
#[inline(never)]
pub fn compute_decl_layout(
    hir: &slime_hir::HirModule,
    did: slime_hir::DefId,
    width: PointerWidth,
) -> DeclLayout {
    let Some(sdef) = hir.structs.get(&did) else {
        return DeclLayout::default();
    };
    let mut out = DeclLayout {
        fields: vec![FieldLayoutInfo::default(); sdef.fields.len()],
        ..DeclLayout::default()
    };
    let target = match width {
        PointerWidth::W64 => slime_interop::InspectTarget::Native,
        PointerWidth::W32 => slime_interop::InspectTarget::Web,
    };
    if let Ok(abi_mod) = crate::interop_lower::inspect_type("layout", hir, did) {
        if let Some(pos) = abi_mod.structs.iter().position(|s| s.name == sdef.name) {
            if let Ok(rep) = slime_interop::build_struct_layout_report(
                &abi_mod,
                slime_interop::StructId(pos),
                target,
                "comptime",
                "",
                (sdef.span.start, sdef.span.end),
                None,
            ) {
                out.size = rep.cpu_size_bytes as usize;
                out.align = rep.cpu_align_bytes as usize;
                if let Some(g) = rep.gpu_std140 {
                    out.gpu_size = g.size_bytes as usize;
                    out.gpu_align = g.align_bytes as usize;
                }
                for (dst, f) in out.fields.iter_mut().zip(rep.fields.iter()) {
                    dst.offset = f.cpu_offset as usize;
                    dst.size = f.cpu_size as usize;
                    dst.align = f.cpu_align as usize;
                }
            }
        }
    }
    let mut gpu_mod = slime_gpu::GpuModule::new("comptime");
    let mut gstructs = HashMap::new();
    let mut visiting = HashSet::new();
    if let Some(slime_gpu::GpuType::Struct(sid)) = ty_to_gpu_layout_ty(
        hir,
        &slime_check::Ty::Named(did, Vec::new()),
        &mut gpu_mod,
        &mut gstructs,
        &mut visiting,
    ) {
        if let Ok(sl) = slime_gpu::layout::compute_struct_layout(
            &gpu_mod,
            sid,
            slime_gpu::layout::LayoutRule::Std140,
        ) {
            out.gpu_size = sl.size.unwrap_or(0) as usize;
            out.gpu_align = sl.align as usize;
            for (dst, f) in out.fields.iter_mut().zip(sl.fields.iter()) {
                dst.gpu_offset = f.offset as usize;
                dst.gpu_size = f.size.unwrap_or(0) as usize;
                dst.gpu_align = f.align as usize;
            }
        }
    }
    out
}

use std::collections::BTreeMap;
use slime_mir::{
    ConstValue, FuncId, Function, MirIntrinsic, Module, Operand, Place, Projection, Rvalue,
    Statement, Terminator, Type,
};
use crate::comptime_eval::COMPTIME_EVAL_VERSION;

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
    let mut sorted_funcs: Vec<&Function> = reachable
        .iter()
        .filter_map(|fid| module.functions.get(fid.index()))
        .collect();
    let mut i = 1;
    while i < sorted_funcs.len() {
        let mut j = i;
        while j > 0 && sorted_funcs[j - 1].name > sorted_funcs[j].name {
            sorted_funcs.swap(j - 1, j);
            j -= 1;
        }
        i += 1;
    }
    let mut dedup_funcs: Vec<&Function> = Vec::with_capacity(sorted_funcs.len());
    for f in sorted_funcs {
        if dedup_funcs.last().is_some_and(|p| p.name == f.name) {
            *dedup_funcs.last_mut().expect("last") = f;
        } else {
            dedup_funcs.push(f);
        }
    }
    let sorted_funcs = dedup_funcs;
    // Collect only structs/enums/table_types referenced by reachable functions so
    // adding/removing/reordering unrelated declarations never alters the cache key.
    let mut used_structs: Vec<(&str, usize)> = Vec::new();
    let mut used_enums: Vec<(&str, usize)> = Vec::new();
    let mut used_tables: Vec<[u8; 32]> = Vec::new();
    let mut record_ty = |ty: &Type| {
        fn walk<'a>(
            t: &Type,
            m: &'a Module,
            ss: &mut Vec<(&'a str, usize)>,
            es: &mut Vec<(&'a str, usize)>,
            ts: &mut Vec<[u8; 32]>,
        ) {
            match t {
                Type::Struct(id) => {
                    if let Some(s) = m.structs.get(id.index()) {
                        if !ss.iter().any(|(n, _)| *n == s.name) {
                            ss.push((s.name.as_str(), id.index()));
                            for f in &s.fields {
                                walk(&f.ty, m, ss, es, ts);
                            }
                        }
                    }
                }
                Type::Enum(id) => {
                    if let Some(e) = m.enums.get(id.index()) {
                        if !es.iter().any(|(n, _)| *n == e.name) {
                            es.push((e.name.as_str(), id.index()));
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
                        let mut th = Sha256::new();
                        hash_type_key(&mut th, m, &tb.elem_ty);
                        let d = th.finish_bytes();
                        if !ts.contains(&d) {
                            ts.push(d);
                            walk(&tb.elem_ty, m, ss, es, ts);
                        }
                    }
                }
                Type::ColumnsView { elem_type, .. } => {
                    if let Some(tb) = m.table_types.get(elem_type.index()) {
                        let mut th = Sha256::new();
                        hash_type_key(&mut th, m, &tb.elem_ty);
                        let d = th.finish_bytes();
                        if !ts.contains(&d) {
                            ts.push(d);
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
    let mut i = 1;
    while i < used_structs.len() {
        let mut j = i;
        while j > 0 && used_structs[j - 1].0 > used_structs[j].0 {
            used_structs.swap(j - 1, j);
            j -= 1;
        }
        i += 1;
    }
    let mut i = 1;
    while i < used_enums.len() {
        let mut j = i;
        while j > 0 && used_enums[j - 1].0 > used_enums[j].0 {
            used_enums.swap(j - 1, j);
            j -= 1;
        }
        i += 1;
    }
    let mut i = 1;
    while i < used_tables.len() {
        let mut j = i;
        while j > 0 && used_tables[j - 1] > used_tables[j] {
            used_tables.swap(j - 1, j);
            j -= 1;
        }
        i += 1;
    }
    h.update_u64(used_structs.len() as u64);
    for (name, idx) in used_structs {
        let s = &module.structs[idx];
        h.update_str(name);
        h.update_u64(s.fields.len() as u64);
        for f in &s.fields {
            h.update_str(&f.name);
            hash_type_key(&mut h, module, &f.ty);
        }
    }
    h.update_u64(used_enums.len() as u64);
    for (name, idx) in used_enums {
        let e = &module.enums[idx];
        h.update_str(name);
        h.update_u64(e.variants.len() as u64);
        for v in &e.variants {
            h.update_str(&v.name);
            h.update_u64(v.payload.len() as u64);
            for p in &v.payload {
                hash_type_key(&mut h, module, p);
            }
        }
    }
    h.update_u64(used_tables.len() as u64);
    for digest in used_tables {
        h.update(&digest);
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
fn hash_type_key(h: &mut Sha256, module: &Module, ty: &Type) {
    match ty {
        Type::Unit => h.update_u64(1),
        Type::Bool => h.update_u64(2),
        Type::I32 => h.update_u64(3),
        Type::I64 => h.update_u64(4),
        Type::U32 => h.update_u64(5),
        Type::U64 => h.update_u64(6),
        Type::F32 => h.update_u64(7),
        Type::F64 => h.update_u64(8),
        Type::Vec2 => h.update_u64(9),
        Type::Vec3 => h.update_u64(10),
        Type::Vec4 => h.update_u64(11),
        Type::Mat4 => h.update_u64(12),
        Type::Struct(id) => {
            h.update_u64(13);
            if let Some(s) = module.structs.get(id.index()) {
                h.update_str(&s.name);
            } else {
                h.update_u64(u64::from(id.0));
            }
        }
        Type::Enum(id) => {
            h.update_u64(14);
            hash_enum_key(h, module, *id);
        }
        Type::Table(id) => {
            h.update_u64(15);
            hash_table_elem_key(h, module, *id);
        }
        Type::Columns(id) => {
            h.update_u64(16);
            hash_table_elem_key(h, module, *id);
        }
        Type::Tuple(xs) => {
            h.update_u64(17);
            h.update_u64(xs.len() as u64);
            for x in xs {
                hash_type_key(h, module, x);
            }
        }
        Type::Array(x, n) => {
            h.update_u64(18);
            h.update_u64(*n as u64);
            hash_type_key(h, module, x);
        }
        Type::Ref { mutable, inner } => {
            h.update_u64(19 + u64::from(*mutable));
            hash_type_key(h, module, inner);
        }
        Type::Slice { mutable, elem } => {
            h.update_u64(21 + u64::from(*mutable));
            hash_type_key(h, module, elem);
        }
        Type::Handle(id) => {
            h.update_u64(23);
            hash_table_key(h, module, *id);
        }
        Type::ColumnsView { mutable, elem_type, fields } => {
            h.update_u64(24 + u64::from(*mutable));
            hash_table_elem_key(h, module, *elem_type);
            h.update_u64(fields.len() as u64);
            for &f in fields {
                h.update_u64(u64::from(f));
            }
        }
        Type::Func(id) => {
            h.update_u64(26);
            h.update_u64(u64::from(id.0));
        }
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
        MirIntrinsic::FatPtrMake { data_ty, vtable, .. } => {
            h.update_u64(12);
            hash_type_key(h, module, data_ty);
            if let Some(vt) = module.vtables.get(vtable.index()) {
                hash_type_key(h, module, &vt.concrete_ty);
                hash_opt_fn_name(h, module, vt.drop_fn);
                h.update_u64(u64::from(module.copy_env_vtables.contains(vtable)));
                h.update_u64(vt.methods.len() as u64);
                for &m in &vt.methods {
                    hash_fn_name(h, module, m);
                }
            }
            return;
        }
        MirIntrinsic::FatPtrCall { .. } => (13, None),
        MirIntrinsic::FatPtrDrop { .. } => (14, None),
        MirIntrinsic::FAsinF32 => (15, None),
        MirIntrinsic::FAcosF32 => (16, None),
        MirIntrinsic::FAsinF64 => (17, None),
        MirIntrinsic::FAcosF64 => (18, None),
        MirIntrinsic::SecretMarkBuf => (19, None),
        MirIntrinsic::OnceGet { id, elem_ty, .. } => {
            h.update_u64(20);
            h.update_u64(u64::from(*id));
            hash_type_key(h, module, elem_ty);
            return;
        }
        _ => (255, None),
    };
    h.update_u64(tag);
    if let Some(t) = ty {
        hash_type_key(h, module, t);
    }
}

#[inline(never)]
fn hash_function_canonical(h: &mut Sha256, module: &Module, func: &Function) {
    h.update_str(&func.name);
    hash_type_key(h, module, &func.ret_ty);
    let nparams = func.param_count.min(func.locals.len());
    h.update_u64(nparams as u64);
    for p in &func.locals[..nparams] {
        hash_type_key(h, module, &p.ty);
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

#[inline(never)]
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
fn hash_fn_name(h: &mut Sha256, module: &Module, fid: FuncId) {
    let name = module.functions.get(fid.index()).map(|f| f.name.as_str()).unwrap_or("");
    h.update_str(name);
}

#[inline(never)]
fn hash_opt_fn_name(h: &mut Sha256, module: &Module, fid: Option<FuncId>) {
    h.update_u64(u64::from(fid.is_some()));
    if let Some(id) = fid {
        hash_fn_name(h, module, id);
    }
}

#[inline(never)]
fn hash_opt_place(h: &mut Sha256, place: Option<&Place>) {
    h.update_u64(u64::from(place.is_some()));
    if let Some(p) = place {
        hash_place(h, p);
    }
}

#[inline(never)]
fn hash_ops(h: &mut Sha256, module: &Module, ops: &[Operand]) {
    h.update_u64(ops.len() as u64);
    for op in ops {
        hash_operand_canonical(h, module, op);
    }
}

#[inline(never)]
fn hash_table_elem_key(h: &mut Sha256, module: &Module, elem_type: slime_mir::ElemTypeId) {
    if let Some(tb) = module.table_types.get(elem_type.index()) {
        hash_type_key(h, module, &tb.elem_ty);
    } else {
        h.update_u64(0xFFFF_0000 | u64::from(elem_type.0));
    }
}

#[inline(never)]
fn hash_table_key(h: &mut Sha256, module: &Module, table_id: slime_mir::TableId) {
    if let Some(t) = module.tables.get(table_id.index()) {
        hash_table_elem_key(h, module, t.elem_type);
    } else {
        h.update_u64(0xFFFE_0000 | u64::from(table_id.0));
    }
}

#[inline(never)]
fn hash_enum_key(h: &mut Sha256, module: &Module, enum_id: slime_mir::EnumId) {
    if let Some(e) = module.enums.get(enum_id.index()) {
        h.update_str(&e.name);
    } else {
        h.update_u64(0xFFFD_0000 | u64::from(enum_id.0));
    }
}

#[inline(never)]
fn hash_place_op(h: &mut Sha256, module: &Module, tag: u64, place: &Place, op: &Operand) {
    h.update_u64(tag);
    hash_place(h, place);
    hash_operand_canonical(h, module, op);
}

#[inline(never)]
fn hash_place_cb(h: &mut Sha256, module: &Module, tag: u64, place: &Place, cb: FuncId, extra: &[Operand]) {
    h.update_u64(tag);
    hash_place(h, place);
    hash_fn_name(h, module, cb);
    hash_ops(h, module, extra);
}

#[inline(never)]
fn hash_rvalue_canonical(h: &mut Sha256, module: &Module, rv: &Rvalue) {
    match rv {
        Rvalue::Use(op) | Rvalue::HandleParts(op) => {
            h.update_u64(if matches!(rv, Rvalue::Use(_)) { 1 } else { 27 });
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
            match kind {
                slime_mir::AggregateKind::Struct(id) => {
                    h.update_u64(1);
                    hash_type_key(h, module, &Type::Struct(*id));
                }
                slime_mir::AggregateKind::Enum { enum_id, variant } => {
                    h.update_u64(2);
                    h.update_u64(u64::from(*variant));
                    hash_enum_key(h, module, *enum_id);
                }
                slime_mir::AggregateKind::Array(ty) => {
                    h.update_u64(3);
                    hash_type_key(h, module, ty);
                }
                slime_mir::AggregateKind::Tuple => h.update_u64(4),
                slime_mir::AggregateKind::Vec2 => h.update_u64(5),
                slime_mir::AggregateKind::Vec3 => h.update_u64(6),
                slime_mir::AggregateKind::Vec4 => h.update_u64(7),
                slime_mir::AggregateKind::Mat4 => h.update_u64(8),
            }
            hash_ops(h, module, operands);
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
        Rvalue::Borrow { mutable, place }
        | Rvalue::BufferView { table: place, mutable } => {
            let base = if matches!(rv, Rvalue::Borrow { .. }) { 7 } else { 18 };
            h.update_u64(base + u64::from(*mutable));
            hash_place(h, place);
        }
        Rvalue::TableMetric { table, metric } => {
            h.update_u64(41);
            h.update_u64(*metric as u64);
            hash_place(h, table);
        }
        Rvalue::EnumTag(p)
        | Rvalue::Len(p)
        | Rvalue::TableLen { table: p }
        | Rvalue::BufferCapacity { table: p }
        | Rvalue::FreezeBuffer { table: p }
        | Rvalue::ColumnsLen { columns: p }
        | Rvalue::ColumnsCap { columns: p }
        | Rvalue::ColumnsViewLen { view: p }
        | Rvalue::TableIntoColumns { table: p } => {
            let tag = match rv {
                Rvalue::EnumTag(_) => 9,
                Rvalue::Len(_) => 10,
                Rvalue::TableLen { .. } => 15,
                Rvalue::BufferCapacity { .. } => 40,
                Rvalue::FreezeBuffer { .. } => 20,
                Rvalue::ColumnsLen { .. } => 29,
                Rvalue::ColumnsCap { .. } => 30,
                Rvalue::ColumnsViewLen { .. } => 35,
                _ => 37,
            };
            h.update_u64(tag);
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
            hash_table_key(h, module, *table_id);
            hash_operand_canonical(h, module, capacity);
        }
        Rvalue::ColumnsIntoTable { columns, table_id } => {
            h.update_u64(38);
            hash_place(h, columns);
            hash_table_key(h, module, *table_id);
        }
        Rvalue::TableInsert { table, value: op }
        | Rvalue::TableContains { table, handle: op }
        | Rvalue::TableGet { table, handle: op }
        | Rvalue::TableGetMut { table, handle: op }
        | Rvalue::TableGetAt { table, dense_index: op }
        | Rvalue::TableHandleAt { table, dense_index: op }
        | Rvalue::ColumnsGetAt { columns: table, index: op } => {
            let tag = match rv {
                Rvalue::TableInsert { .. } => 14,
                Rvalue::TableContains { .. } => 21,
                Rvalue::TableGet { .. } => 23,
                Rvalue::TableGetMut { .. } => 24,
                Rvalue::TableGetAt { .. } => 25,
                Rvalue::TableHandleAt { .. } => 26,
                _ => 32,
            };
            hash_place_op(h, module, tag, table, op);
        }
        Rvalue::SliceOffset { base, sub } => {
            h.update_u64(16);
            hash_place(h, base);
            hash_place(h, sub);
        }
        Rvalue::ReadGlobal(gid) => {
            h.update_u64(17);
            if let Some(g) = module.globals.get(gid.index()) {
                h.update_str(&g.name);
                hash_type_key(h, module, &g.ty);
                hash_operand_canonical(h, module, &Operand::Const(g.init.clone()));
            }
        }
        Rvalue::TableTryInsert { table, value, result_enum }
        | Rvalue::ColumnsTryPush { columns: table, value, result_enum } => {
            let tag = if matches!(rv, Rvalue::TableTryInsert { .. }) { 22 } else { 31 };
            hash_place_op(h, module, tag, table, value);
            hash_enum_key(h, module, *result_enum);
        }
        Rvalue::ColumnsNew { elem_type, capacity } => {
            h.update_u64(28);
            hash_table_elem_key(h, module, *elem_type);
            hash_operand_canonical(h, module, capacity);
        }
        Rvalue::ColumnsProject { columns, fields, mutable } => {
            h.update_u64(33 + u64::from(*mutable));
            hash_place(h, columns);
            h.update_u64(fields.len() as u64);
            for &f in fields {
                h.update_u64(u64::from(f));
            }
        }
        Rvalue::ColumnsViewField { view, field_pos } => {
            h.update_u64(36);
            hash_place(h, view);
            h.update_u64(u64::from(*field_pos));
        }
        Rvalue::Alloc { ty, count } => {
            h.update_u64(39);
            hash_type_key(h, module, ty);
            hash_operand_canonical(h, module, count);
        }
    }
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
        Statement::TableSet { table, handle: idx, value, .. }
        | Statement::TableSetAt { table, dense_index: idx, value, .. }
        | Statement::ColumnsSetAt { columns: table, index: idx, value, .. } => {
            let tag = match stmt {
                Statement::TableSet { .. } => 3,
                Statement::TableSetAt { .. } => 4,
                _ => 19,
            };
            hash_place_op(h, module, tag, table, idx);
            hash_operand_canonical(h, module, value);
        }
        Statement::TableReserve { table, additional: op, .. }
        | Statement::ColumnsReserve { columns: table, additional: op, .. }
        | Statement::ColumnsPush { columns: table, value: op, .. } => {
            let tag = match stmt {
                Statement::TableReserve { .. } => 5,
                Statement::ColumnsReserve { .. } => 16,
                _ => 18,
            };
            hash_place_op(h, module, tag, table, op);
        }
        Statement::Swap { a, b, .. } => {
            h.update_u64(6);
            hash_place(h, a);
            hash_place(h, b);
        }
        Statement::Drop { place, .. } | Statement::ColumnsClear { columns: place, .. } => {
            h.update_u64(if matches!(stmt, Statement::Drop { .. }) { 7 } else { 17 });
            hash_place(h, place);
        }
        Statement::WriteGlobal { global, value, .. } => {
            h.update_u64(8);
            h.update_u64(u64::from(global.0));
            hash_operand_canonical(h, module, value);
        }
        Statement::TableRemove { table, handle: idx, dst, .. }
        | Statement::TableSwapRemove { table, handle: idx, dst, .. }
        | Statement::ColumnsRemove { columns: table, index: idx, dst, .. }
        | Statement::ColumnsSwapRemove { columns: table, index: idx, dst, .. } => {
            let tag = match stmt {
                Statement::TableRemove { .. } => 9,
                Statement::TableSwapRemove { .. } => 10,
                Statement::ColumnsRemove { .. } => 21,
                _ => 22,
            };
            hash_place_op(h, module, tag, table, idx);
            hash_opt_place(h, dst.as_ref());
        }
        Statement::TableTake { table, handle, swap, dst, .. } => {
            hash_place_op(h, module, 11 + u64::from(*swap), table, handle);
            hash_place(h, dst);
        }
        Statement::TableRetainMut { table, callback, extra_args, .. }
        | Statement::TableForEachPairMut { table, callback, extra_args, .. }
        | Statement::ColumnsRetainMut { columns: table, callback, extra_args, .. } => {
            let tag = match stmt {
                Statement::TableRetainMut { .. } => 13,
                Statement::TableForEachPairMut { .. } => 15,
                _ => 23,
            };
            hash_place_cb(h, module, tag, table, *callback, extra_args);
        }
        Statement::TablePairMut { table, handle_a, handle_b, callback, extra_args, .. } => {
            hash_place_cb(h, module, 14, table, *callback, extra_args);
            hash_operand_canonical(h, module, handle_a);
            hash_operand_canonical(h, module, handle_b);
        }
        Statement::ColumnsPop { columns, dst, .. } => {
            h.update_u64(20);
            hash_place(h, columns);
            hash_opt_place(h, dst.as_ref());
        }
        Statement::ColumnsWithAt { columns, index, mutable, callback, extra_args, dst, .. } => {
            hash_place_cb(h, module, 24 + u64::from(*mutable), columns, *callback, extra_args);
            hash_operand_canonical(h, module, index);
            hash_opt_place(h, dst.as_ref());
        }
        Statement::CapabilityCall { cap, method, args, dst, .. } => {
            h.update_u64(26);
            h.update_str(cap);
            h.update_str(method);
            hash_ops(h, module, args);
            hash_opt_place(h, dst.as_ref());
        }
        Statement::Print { format, value, newline, .. } => {
            h.update_u64(27 + u64::from(*newline));
            h.update_u64(*format as u64);
            h.update_u64(u64::from(value.is_some()));
            if let Some(v) = value {
                hash_operand_canonical(h, module, v);
            }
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
