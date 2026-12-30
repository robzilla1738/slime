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

    /// Finalizes the digest and returns lowercase hex.
    #[inline(never)]
    pub fn finish_hex(mut self) -> String {
        let bit_len = self.total_len.wrapping_mul(8);
        self.update(&[0x80]);
        let zeros = [0u8; 64];
        if self.buf_len > 56 {
            self.update(&zeros[..64 - self.buf_len]);
        }
        self.update(&zeros[..56 - self.buf_len]);
        self.update(&bit_len.to_be_bytes());
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for word in self.state {
            for b in word.to_be_bytes() {
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            }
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
