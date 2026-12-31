//! Independent blind differential tests for mixed-field structs in fixed-size
//! arrays `[S; N]` across VM, Cranelift JIT, LLVM `-O0`, LLVM `-O3`,
//! LLVM `-O3` with ASan+UBSan (on Linux/Unix where supported), and Wasm32.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_cranelift::{JitOptions, LiveSession};
use slime_hir::PointerWidth;
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_lower::{compile_to_mir_for_target, verify_mir, BuildProfile};
use slime_mir::Module;
use slime_vm::{Value, Vm};

const PURE_SRC: &str = r#"
type Byte1 = u8
type Byte4 = [Byte1; 4]
type Byte4Alias = Byte4
type SmallU16 = u16

@copy struct JpegExact {
    id: u8,
    h_samp: u8,
    v_samp: u8,
    tq: u8,
    td: u8,
    ta: u8,
    dc_pred: i32,
}

@copy struct PadA {
    a: u8,
    b: i64,
    c: u8,
}

@copy struct PadB {
    a: i32,
    b: u8,
}

@copy struct PadC {
    a: f64,
    b: bool,
}

@copy struct PadD {
    a: u8,
    b: SmallU16,
    c: u8,
    d: i32,
    e: u8,
}

@copy struct PadE {
    a: i8,
    b: i16,
    c: u8,
    d: i64,
}

@copy struct PadF {
    a: bool,
    b: f32,
    c: u8,
    d: f64,
    e: u16,
}

@copy struct Odd3 {
    x: u8,
    y: u8,
    z: u8,
}

@copy struct Odd6 {
    a: u8,
    b: u16,
    c: u8,
    d: u8,
}

@copy struct Leaf {
    a: u8,
    b: i64,
    c: u8,
}

@copy struct Mid {
    k: u16,
    leaves: [Leaf; 3],
    raw: [u8; 5],
    ok: bool,
}

@copy struct Root {
    hdr: u8,
    mids: [Mid; 2],
    tail: i32,
}

@copy struct AliasChain {
    tag: Byte1,
    single: Byte4,
    grid: [Byte4Alias; 2],
    sum: i64,
}

@copy struct MatrixU8 {
    tag: u8,
    rows: [[u8; 4]; 3],
    tail: u16,
}

@copy struct GenBox<T> {
    head: u8,
    payload: T,
    tail: u16,
}

@copy struct GenArr<T> {
    head: u8,
    arr: [T; 4],
    tail: u16,
}

@copy struct NarrowArrays {
    tag: u8,
    u16s: [u16; 3],
    i16s: [i16; 3],
    i8s: [i8; 4],
    tail: i64,
}

@copy struct LargeCopy {
    hdr: u8,
    buf: [u8; 80],
    tail: u16,
}

@copy struct TupleArrHolder {
    tag: u8,
    rows: [(u8, [u8; 4]); 2],
    tail: i64,
}

@copy struct TupleLargeHolder {
    tag: u8,
    big: (u8, [u8; 80]),
}

@copy struct MatrixLarge {
    tag: u8,
    grid: [[u8; 4]; 20],
}

@copy struct GenericTupleHolder<T> {
    tag: u8,
    items: [(u8, T); 2],
}

struct NonCopyVal {
    a: u8,
    b: i64,
    c: u16,
    flag: bool,
}

enum Slot {
    Empty,
    Full(PadA),
    Byte(u8),
    Pair(PadB, PadC),
}

fn hmix(h: u64, v: u64) -> u64 {
    (h ^ v).wrapping_mul(1099511628211u64)
}

fn hmix_i64(h: u64, v: i64) -> u64 {
    if v < 0i64 {
        hmix(h ^ 0x9E3779B97F4A7C15u64, (0i64 - (v + 1i64)).to_u64())
    } else {
        hmix(h, v.to_u64())
    }
}

fn hmix_bool(h: u64, v: bool) -> u64 {
    hmix(h, if v { 1u64 } else { 0u64 })
}

fn read_pad_a_val(x: PadA) -> u64 {
    let mut h = 14695981039346656037u64
    h = hmix(h, x.a.to_u64())
    h = hmix_i64(h, x.b)
    h = hmix(h, x.c.to_u64())
    h
}

fn mutate_pad_a(mut x: PadA, delta: u8, add_b: i64) {
    x.a = x.a.wrapping_add(delta)
    x.b = x.b.wrapping_add(add_b)
    x.c = x.c ^ 0x5Au8
}

fn mutate_u8_ref(mut x: u8, delta: u8) {
    x = x.wrapping_add(delta)
}

fn mutate_u8x4_ref(mut b: [u8; 4], k: u8) {
    let mut i: usize = 0usize
    while i < 4usize {
        b[i] = b[i].wrapping_add(k.wrapping_add(i.to_u8()))
        i = i + 1usize
    }
}

fn mutate_u8_slice(mut s: [u8], k: u8) {
    let mut i: usize = 0usize
    while i < s.len() {
        s[i] = s[i] ^ k
        i = i + 1usize
    }
}

fn sum_u8_slice(s: [u8]) -> u64 {
    let mut acc: u64 = 0u64
    let mut i: usize = 0usize
    while i < s.len() {
        acc = hmix(acc, s[i].to_u64())
        i = i + 1usize
    }
    acc
}

fn transform_pad_a_array_val(arr: [PadA; 4], bump: u8) -> [PadA; 4] {
    let mut out = arr
    let mut i: usize = 0usize
    while i < 4usize {
        out[i].a = out[i].a.wrapping_add(bump.wrapping_add(i.to_u8()))
        out[i].b = out[i].b.wrapping_sub((i.to_i64()) * 13i64)
        out[i].c = out[i].c.wrapping_add(9u8)
        i = i + 1usize
    }
    out
}

fn mutate_pad_a_array_ref(mut arr: [PadA; 4]) {
    let mut i: usize = 0usize
    while i < 4usize {
        mutate_pad_a(mut arr[i], (i + 1usize).to_u8(), (i.to_i64()) * 100i64)
        i = i + 1usize
    }
}

fn sum_pad_a_slice(xs: [PadA]) -> u64 {
    let mut h = 7u64
    let mut i: usize = 0usize
    while i < xs.len() {
        h = hmix(h, read_pad_a_val(xs[i]))
        i = i + 1usize
    }
    h
}

fn mutate_pad_a_slice(mut xs: [PadA]) {
    let mut i: usize = 0usize
    while i < xs.len() {
        xs[i].a = xs[i].a.wrapping_add(3u8)
        xs[i].b = xs[i].b ^ 0x1234i64
        xs[i].c = xs[i].c.wrapping_add(7u8)
        i = i + 1usize
    }
}

fn read_jpeg_val(c: JpegExact) -> u64 {
    let mut h = 3u64
    h = hmix(h, c.id.to_u64())
    h = hmix(h, c.h_samp.to_u64())
    h = hmix(h, c.v_samp.to_u64())
    h = hmix(h, c.tq.to_u64())
    h = hmix(h, c.td.to_u64())
    h = hmix(h, c.ta.to_u64())
    h = hmix_i64(h, c.dc_pred.to_i64())
    h
}

fn mutate_leaf_ref(mut l: Leaf, k: u8) {
    l.a = l.a.wrapping_add(k)
    l.b = l.b.wrapping_add(k.to_i64() * 1000i64)
    l.c = l.c ^ k
}

fn mutate_u16_slice(mut s: [u16], k: u16) {
    let mut i: usize = 0usize
    while i < s.len() {
        s[i] = s[i].wrapping_add(k.wrapping_add(i.to_u16()))
        i = i + 1usize
    }
}

fn mutate_u8_slice_chained(mut s: [u8], k: u8) {
    let mut i: usize = 0usize
    while i < s.len() {
        s[i] = s[i].wrapping_add(k)
        i = i + 1usize
    }
    if s.len() >= 2usize {
        mutate_u8_slice(mut s[0usize..2usize], k ^ 0x11u8)
    }
}

fn mutate_u16x3_ref(mut a: [u16; 3], k: u16) {
    a[0] = a[0].wrapping_add(k)
    a[2] = a[2] ^ k
}

fn mutate_i16_ref(mut x: i16, k: i16) {
    x = x.wrapping_sub(k)
}

fn read_nested_val(arr: [PadA; 4], idx: usize) -> PadA {
    arr[idx]
}

fn sum_tup_slice(xs: [(u8, [u8; 4])]) -> u64 {
    let mut h = 11u64
    let mut i: usize = 0usize
    while i < xs.len() {
        h = hmix(h, xs[i].0.to_u64())
        h = hmix(h, sum_u8_slice(xs[i].1[0usize..4usize]))
        i = i + 1usize
    }
    h
}

fn mutate_tup_slice(mut xs: [(u8, [u8; 4])], k: u8) {
    let mut i: usize = 0usize
    while i < xs.len() {
        xs[i].0 = xs[i].0.wrapping_add(k)
        mutate_u8_slice(mut xs[i].1[1usize..4usize], k)
        i = i + 1usize
    }
}

fn take_tup_large(t: (u8, [u8; 80])) -> u64 {
    let mut h = hmix(13u64, t.0.to_u64())
    h = hmix(h, sum_u8_slice(t.1[0usize..80usize]))
    h
}

fn mutate_tup_large(mut t: (u8, [u8; 80]), k: u8) {
    t.0 = t.0.wrapping_add(k)
    mutate_u8_slice(mut t.1[70usize..80usize], k)
}

fn sum_gen_tup_slice(xs: [(u8, [u16; 3])]) -> u64 {
    let mut h = 17u64
    let mut i: usize = 0usize
    while i < xs.len() {
        h = hmix(h, xs[i].0.to_u64())
        let mut j: usize = 0usize
        while j < 3usize {
            h = hmix(h, xs[i].1[j].to_u64())
            j = j + 1usize
        }
        i = i + 1usize
    }
    h
}

fn sum_2d_slice(xs: [[u8; 4]]) -> u64 {
    let mut h = 19u64
    let mut i: usize = 0usize
    while i < xs.len() {
        h = hmix(h, sum_u8_slice(xs[i][0usize..4usize]))
        i = i + 1usize
    }
    h
}

fn mutate_2d_slice(mut xs: [[u8; 4]], k: u8) {
    let mut i: usize = 0usize
    while i < xs.len() {
        mutate_u8_slice(mut xs[i][0usize..4usize], k.wrapping_add(i.to_u8()))
        i = i + 1usize
    }
}

fn make_tup_u8x4(seed: u8) -> (u8, [u8; 4]) {
    (seed, [seed.wrapping_add(1u8), seed.wrapping_add(2u8), seed.wrapping_add(3u8), seed.wrapping_add(4u8)])
}

@export pub fn blind_jpeg_and_padding() -> u64 {
    let mut h = 14695981039346656037u64

    // Exact #816 case with high-bit u8s and negative i32.
    let mut comps: [JpegExact; 4] = [
        JpegExact { id: 0u8, h_samp: 0u8, v_samp: 0u8, tq: 0u8, td: 0u8, ta: 0u8, dc_pred: 0i32 }; 4
    ]
    let mut c: usize = 0usize
    while c < 4usize {
        comps[c] = JpegExact {
            id: (c + 1usize).to_u8(),
            h_samp: ((c * 17usize + 200usize) % 256usize).to_u8(),
            v_samp: ((255usize - c * 13usize) % 256usize).to_u8(),
            tq: (c + 3usize).to_u8(),
            td: ((c * 5usize + 1usize) % 256usize).to_u8(),
            ta: ((c * 7usize + 129usize) % 256usize).to_u8(),
            dc_pred: -1000i32 + (c.to_i32()) * 777i32,
        }
        c = c + 1usize
    }
    c = 0usize
    while c < 4usize {
        comps[c].id = comps[c].id.wrapping_add(10u8)
        comps[c].dc_pred = comps[c].dc_pred + 5i32
        mutate_u8_ref(mut comps[c].ta, 2u8)
        c = c + 1usize
    }
    c = 0usize
    while c < 4usize {
        h = hmix(h, comps[c].id.to_u64())
        h = hmix(h, read_jpeg_val(comps[c]))
        c = c + 1usize
    }

    // PadA { a: u8, b: i64, c: u8 }
    let mut pa: [PadA; 5] = [PadA { a: 0u8, b: 0i64, c: 0u8 }; 5]
    let mut i: usize = 0usize
    while i < 5usize {
        pa[i] = PadA {
            a: (250u8.wrapping_sub(i.to_u8().wrapping_mul(31u8))),
            b: -900000000000i64 + i.to_i64() * 12345678901i64,
            c: (i.to_u8().wrapping_mul(53u8)).wrapping_add(1u8),
        }
        i = i + 1usize
    }
    pa[2] = pa[2]
    pa[0] = pa[4]
    pa[3].b = pa[3].b + 42i64
    pa[1].c = 0xFEu8
    i = 0usize
    while i < 5usize {
        h = hmix(h, pa[i].a.to_u64())
        h = hmix_i64(h, pa[i].b)
        h = hmix(h, pa[i].c.to_u64())
        i = i + 1usize
    }

    // PadB { a: i32, b: u8 }
    let mut pb: [PadB; 7] = [PadB { a: 0i32, b: 0u8 }; 7]
    i = 0usize
    while i < 7usize {
        pb[i] = PadB { a: -500i32 + i.to_i32() * 333i32, b: (0x80u8.wrapping_add(i.to_u8().wrapping_mul(19u8))) }
        i = i + 1usize
    }
    pb[4].b = pb[2].b ^ 0xFFu8
    i = 0usize
    while i < 7usize {
        h = hmix_i64(h, pb[i].a.to_i64())
        h = hmix(h, pb[i].b.to_u64())
        i = i + 1usize
    }

    // PadC { a: f64, b: bool }
    let mut pc: [PadC; 4] = [PadC { a: 0.0f64, b: false }; 4]
    i = 0usize
    while i < 4usize {
        pc[i] = PadC { a: (i.to_f64()) * 1.25f64 - 3.5f64, b: (i % 2usize) == 0usize }
        i = i + 1usize
    }
    pc[1].b = true
    pc[2].a = 99.5f64
    i = 0usize
    while i < 4usize {
        h = hmix(h, pc[i].a.to_bits())
        h = hmix_bool(h, pc[i].b)
        i = i + 1usize
    }

    // PadD, PadE (signed narrow!), PadF, Odd3, Odd6
    let mut pd: [PadD; 4] = [PadD { a: 0u8, b: 0u16, c: 0u8, d: 0i32, e: 0u8 }; 4]
    let mut pe: [PadE; 4] = [PadE { a: 0i8, b: 0i16, c: 0u8, d: 0i64 }; 4]
    let mut pf: [PadF; 3] = [PadF { a: false, b: 0.0f32, c: 0u8, d: 0.0f64, e: 0u16 }; 3]
    let mut o3: [Odd3; 8] = [Odd3 { x: 0u8, y: 0u8, z: 0u8 }; 8]
    let mut o6: [Odd6; 5] = [Odd6 { a: 0u8, b: 0u16, c: 0u8, d: 0u8 }; 5]
    i = 0usize
    while i < 4usize {
        pd[i] = PadD {
            a: (i.to_u8().wrapping_add(200u8)),
            b: (i.to_u16().wrapping_mul(10000u16).wrapping_add(32777u16)),
            c: (255u8.wrapping_sub(i.to_u8())),
            d: -77i32 + i.to_i32() * 999i32,
            e: (i.to_u8().wrapping_mul(33u8)),
        }
        pe[i] = PadE {
            a: (((-127i8).wrapping_sub(1i8)).wrapping_add(i.to_i8().wrapping_mul(41i8))),
            b: (((-32767i16).wrapping_sub(1i16)).wrapping_add(i.to_i16().wrapping_mul(10001i16))),
            c: (129u8.wrapping_add(i.to_u8().wrapping_mul(30u8))),
            d: -1i64 - i.to_i64() * 555555i64,
        }
        i = i + 1usize
    }
    i = 0usize
    while i < 3usize {
        pf[i] = PadF {
            a: i == 1usize,
            b: (i.to_f32()) * 0.5f32 - 1.5f32,
            c: (i.to_u8().wrapping_add(170u8)),
            d: (i.to_f64()) * 2.25f64,
            e: (i.to_u16().wrapping_mul(9001u16).wrapping_add(40000u16)),
        }
        i = i + 1usize
    }
    i = 0usize
    while i < 8usize {
        o3[i] = Odd3 { x: (i.to_u8().wrapping_mul(11u8)), y: (i.to_u8().wrapping_mul(23u8)), z: (i.to_u8().wrapping_mul(37u8)) }
        i = i + 1usize
    }
    i = 0usize
    while i < 5usize {
        o6[i] = Odd6 {
            a: (i.to_u8().wrapping_add(10u8)),
            b: (i.to_u16().wrapping_mul(7000u16).wrapping_add(333u16)),
            c: (i.to_u8().wrapping_add(20u8)),
            d: (i.to_u8().wrapping_add(30u8)),
        }
        i = i + 1usize
    }
    i = 0usize
    while i < 4usize {
        h = hmix(h, pd[i].a.to_u64())
        h = hmix(h, pd[i].b.to_u64())
        h = hmix(h, pd[i].c.to_u64())
        h = hmix_i64(h, pd[i].d.to_i64())
        h = hmix(h, pd[i].e.to_u64())
        h = hmix_i64(h, pe[i].a.to_i64())
        h = hmix_i64(h, pe[i].b.to_i64())
        h = hmix(h, pe[i].c.to_u64())
        h = hmix_i64(h, pe[i].d)
        i = i + 1usize
    }
    i = 0usize
    while i < 3usize {
        h = hmix_bool(h, pf[i].a)
        h = hmix(h, pf[i].b.to_bits().to_u64())
        h = hmix(h, pf[i].c.to_u64())
        h = hmix(h, pf[i].d.to_bits())
        h = hmix(h, pf[i].e.to_u64())
        i = i + 1usize
    }
    i = 0usize
    while i < 8usize {
        h = hmix(h, o3[i].x.to_u64())
        h = hmix(h, o3[i].y.to_u64())
        h = hmix(h, o3[i].z.to_u64())
        i = i + 1usize
    }
    i = 0usize
    while i < 5usize {
        h = hmix(h, o6[i].a.to_u64())
        h = hmix(h, o6[i].b.to_u64())
        h = hmix(h, o6[i].c.to_u64())
        h = hmix(h, o6[i].d.to_u64())
        i = i + 1usize
    }
    h
}

@export pub fn blind_nested_aliases_generics() -> u64 {
    let mut h = 14695981039346656037u64

    // 3-level nested structs-in-arrays-in-structs + slices of inner narrow arrays.
    let empty_leaf = Leaf { a: 0u8, b: 0i64, c: 0u8 }
    let empty_mid = Mid { k: 0u16, leaves: [empty_leaf; 3], raw: [0u8; 5], ok: false }
    let mut roots: [Root; 2] = [Root { hdr: 0u8, mids: [empty_mid; 2], tail: 0i32 }; 2]
    let mut r: usize = 0usize
    while r < 2usize {
        roots[r].hdr = (r.to_u8() + 11u8)
        roots[r].tail = -20i32 + r.to_i32() * 99i32
        let mut m: usize = 0usize
        while m < 2usize {
            roots[r].mids[m].k = ((r * 1000usize + m * 100usize + 50000usize) % 65536usize).to_u16()
            roots[r].mids[m].ok = ((r + m) % 2usize) == 1usize
            let mut l: usize = 0usize
            while l < 3usize {
                roots[r].mids[m].leaves[l] = Leaf {
                    a: ((r * 40usize + m * 10usize + l + 130usize) % 256usize).to_u8(),
                    b: -(r.to_i64() * 100000i64 + m.to_i64() * 1000i64 + l.to_i64() * 7i64),
                    c: ((250usize - r * 30usize - m * 12usize - l * 3usize) % 256usize).to_u8(),
                }
                l = l + 1usize
            }
            let mut k: usize = 0usize
            while k < 5usize {
                roots[r].mids[m].raw[k] = ((r * 50usize + m * 11usize + k * 3usize + 1usize) % 256usize).to_u8()
                k = k + 1usize
            }
            m = m + 1usize
        }
        r = r + 1usize
    }
    mutate_leaf_ref(mut roots[1].mids[0].leaves[2], 7u8)
    mutate_u8_slice(mut roots[0].mids[1].raw[1usize..4usize], 0x33u8)
    roots[0].mids[0] = roots[1].mids[1]
    r = 0usize
    while r < 2usize {
        h = hmix(h, roots[r].hdr.to_u64())
        h = hmix_i64(h, roots[r].tail.to_i64())
        let mut m: usize = 0usize
        while m < 2usize {
            h = hmix(h, roots[r].mids[m].k.to_u64())
            h = hmix_bool(h, roots[r].mids[m].ok)
            h = hmix(h, sum_u8_slice(roots[r].mids[m].raw[0usize..5usize]))
            let mut l: usize = 0usize
            while l < 3usize {
                let lf = roots[r].mids[m].leaves[l]
                h = hmix(h, lf.a.to_u64())
                h = hmix_i64(h, lf.b)
                h = hmix(h, lf.c.to_u64())
                l = l + 1usize
            }
            m = m + 1usize
        }
        r = r + 1usize
    }

    // Multi-hop type alias arrays.
    let mut ac: [AliasChain; 3] = [
        AliasChain { tag: 0u8, single: [0u8; 4], grid: [[0u8; 4]; 2], sum: 0i64 }; 3
    ]
    let mut i: usize = 0usize
    while i < 3usize {
        ac[i] = AliasChain {
            tag: (i + 201usize).to_u8(),
            single: [i.to_u8(), (i + 1usize).to_u8(), (i + 2usize).to_u8(), (i + 250usize).to_u8()],
            grid: [
                [(i * 4usize + 1usize).to_u8(), (i * 4usize + 2usize).to_u8(), (i * 4usize + 3usize).to_u8(), (i * 4usize + 4usize).to_u8()],
                [(i * 4usize + 5usize).to_u8(), (i * 4usize + 6usize).to_u8(), (i * 4usize + 7usize).to_u8(), (i * 4usize + 8usize).to_u8()],
            ],
            sum: -50i64 + i.to_i64() * 77i64,
        }
        i = i + 1usize
    }
    mutate_u8x4_ref(mut ac[1].single, 9u8)
    ac[2].grid[0][3] = 0xAAu8
    i = 0usize
    while i < 3usize {
        h = hmix(h, ac[i].tag.to_u64())
        h = hmix_i64(h, ac[i].sum)
        let mut j: usize = 0usize
        while j < 4usize {
            h = hmix(h, ac[i].single[j].to_u64())
            h = hmix(h, ac[i].grid[0][j].to_u64())
            h = hmix(h, ac[i].grid[1][j].to_u64())
            j = j + 1usize
        }
        i = i + 1usize
    }

    // 2D narrow array inside struct inside array.
    let mut gm: [MatrixU8; 3] = [MatrixU8 { tag: 0u8, rows: [[0u8; 4]; 3], tail: 0u16 }; 3]
    i = 0usize
    while i < 3usize {
        gm[i].tag = (i + 77usize).to_u8()
        gm[i].tail = (i * 3000usize + 40000usize).to_u16()
        let mut rr: usize = 0usize
        while rr < 3usize {
            let mut cc: usize = 0usize
            while cc < 4usize {
                gm[i].rows[rr][cc] = (i * 31usize + rr * 7usize + cc + 1u8.to_usize()).to_u8()
                cc = cc + 1usize
            }
            rr = rr + 1usize
        }
        i = i + 1usize
    }
    gm[0].rows[2] = gm[2].rows[1]
    i = 0usize
    while i < 3usize {
        h = hmix(h, gm[i].tag.to_u64())
        h = hmix(h, gm[i].tail.to_u64())
        let mut rr: usize = 0usize
        while rr < 3usize {
            let mut cc: usize = 0usize
            while cc < 4usize {
                h = hmix(h, gm[i].rows[rr][cc].to_u64())
                cc = cc + 1usize
            }
            rr = rr + 1usize
        }
        i = i + 1usize
    }

    // Generic structs with narrow header/tail AND narrow array fields.
    let mut g_u8: [GenArr<u8>; 3] = [GenArr { head: 0u8, arr: [0u8; 4], tail: 0u16 }; 3]
    let mut g_i16: [GenArr<i16>; 3] = [GenArr { head: 0u8, arr: [0i16; 4], tail: 0u16 }; 3]
    let mut g_b4: [GenArr<Byte4>; 2] = [GenArr { head: 0u8, arr: [[0u8; 4]; 4], tail: 0u16 }; 2]
    let mut na: [NarrowArrays; 4] = [
        NarrowArrays { tag: 0u8, u16s: [0u16; 3], i16s: [0i16; 3], i8s: [0i8; 4], tail: 0i64 }; 4
    ]
    i = 0usize
    while i < 3usize {
        g_u8[i].head = (i + 101usize).to_u8()
        g_u8[i].tail = (i + 55000usize).to_u16()
        g_i16[i].head = (i + 202usize).to_u8()
        g_i16[i].tail = (i + 45000usize).to_u16()
        let mut j: usize = 0usize
        while j < 4usize {
            g_u8[i].arr[j] = (i.to_u8().wrapping_mul(17u8).wrapping_add(j.to_u8().wrapping_add(130u8)))
            g_i16[i].arr[j] = (((-32000i16).wrapping_add(i.to_i16().wrapping_mul(5000i16))).wrapping_add(j.to_i16().wrapping_mul(111i16)))
            j = j + 1usize
        }
        i = i + 1usize
    }
    i = 0usize
    while i < 2usize {
        g_b4[i].head = (i + 33usize).to_u8()
        g_b4[i].tail = (i + 33000usize).to_u16()
        let mut j: usize = 0usize
        while j < 4usize {
            let mut k: usize = 0usize
            while k < 4usize {
                g_b4[i].arr[j][k] = (i.to_u8().wrapping_mul(73u8).wrapping_add(j.to_u8().wrapping_mul(11u8)).wrapping_add(k.to_u8()))
                k = k + 1usize
            }
            j = j + 1usize
        }
        i = i + 1usize
    }
    mutate_u8_slice_chained(mut g_u8[1].arr[1usize..4usize], 0x25u8)
    mutate_u8_slice_chained(mut g_b4[1].arr[2][0usize..4usize], 0x41u8)
    i = 0usize
    while i < 4usize {
        na[i] = NarrowArrays {
            tag: (i.to_u8().wrapping_add(240u8)),
            u16s: [
                i.to_u16().wrapping_mul(10000u16).wrapping_add(5u16),
                i.to_u16().wrapping_mul(9000u16).wrapping_add(40000u16),
                i.to_u16().wrapping_mul(8000u16).wrapping_add(60000u16),
            ],
            i16s: [
                (-10000i16).wrapping_add(i.to_i16().wrapping_mul(3000i16)),
                (-20000i16).wrapping_add(i.to_i16().wrapping_mul(7000i16)),
                (30000i16).wrapping_sub(i.to_i16().wrapping_mul(9999i16)),
            ],
            i8s: [
                (-100i8).wrapping_add(i.to_i8().wrapping_mul(33i8)),
                (-1i8).wrapping_sub(i.to_i8().wrapping_mul(40i8)),
                (120i8).wrapping_sub(i.to_i8().wrapping_mul(55i8)),
                (i.to_i8().wrapping_mul(19i8)),
            ],
            tail: -777777i64 + i.to_i64() * 88888i64,
        }
        i = i + 1usize
    }
    mutate_u16x3_ref(mut na[2].u16s, 1234u16)
    mutate_u16_slice(mut na[1].u16s[0usize..3usize], 77u16)
    mutate_i16_ref(mut na[3].i16s[1], 555i16)
    i = 0usize
    while i < 3usize {
        h = hmix(h, g_u8[i].head.to_u64())
        h = hmix(h, g_u8[i].tail.to_u64())
        h = hmix(h, g_i16[i].head.to_u64())
        h = hmix(h, g_i16[i].tail.to_u64())
        let mut j: usize = 0usize
        while j < 4usize {
            h = hmix(h, g_u8[i].arr[j].to_u64())
            h = hmix_i64(h, g_i16[i].arr[j].to_i64())
            j = j + 1usize
        }
        i = i + 1usize
    }
    i = 0usize
    while i < 2usize {
        h = hmix(h, g_b4[i].head.to_u64())
        h = hmix(h, g_b4[i].tail.to_u64())
        let mut j: usize = 0usize
        while j < 4usize {
            let mut k: usize = 0usize
            while k < 4usize {
                h = hmix(h, g_b4[i].arr[j][k].to_u64())
                k = k + 1usize
            }
            j = j + 1usize
        }
        i = i + 1usize
    }
    i = 0usize
    while i < 4usize {
        h = hmix(h, na[i].tag.to_u64())
        h = hmix_i64(h, na[i].tail)
        let mut j: usize = 0usize
        while j < 3usize {
            h = hmix(h, na[i].u16s[j].to_u64())
            h = hmix_i64(h, na[i].i16s[j].to_i64())
            j = j + 1usize
        }
        j = 0usize
        while j < 4usize {
            h = hmix_i64(h, na[i].i8s[j].to_i64())
            j = j + 1usize
        }
        i = i + 1usize
    }

    // Dynamic index passed directly into by-value helper.
    let mut pa_dyn: [PadA; 4] = [
        PadA { a: 1u8, b: -10i64, c: 250u8 },
        PadA { a: 2u8, b: -20i64, c: 251u8 },
        PadA { a: 3u8, b: -30i64, c: 252u8 },
        PadA { a: 4u8, b: -40i64, c: 253u8 },
    ]
    i = 0usize
    while i < 4usize {
        let pulled = read_nested_val(pa_dyn, 3usize - i)
        h = hmix(h, read_pad_a_val(pulled))
        i = i + 1usize
    }

    // Generic structs with narrow header/tail instantiated across scalar, struct, array, alias.
    let mut gi: [GenBox<i64>; 4] = [GenBox { head: 0u8, payload: 0i64, tail: 0u16 }; 4]
    let mut gu: [GenBox<u8>; 4] = [GenBox { head: 0u8, payload: 0u8, tail: 0u16 }; 4]
    let mut gp: [GenBox<PadC>; 3] = [GenBox { head: 0u8, payload: PadC { a: 0.0f64, b: false }, tail: 0u16 }; 3]
    let mut ga: [GenBox<Byte4>; 3] = [GenBox { head: 0u8, payload: [0u8; 4], tail: 0u16 }; 3]
    i = 0usize
    while i < 4usize {
        gi[i] = GenBox { head: (i + 150usize).to_u8(), payload: -12345i64 + i.to_i64() * 888i64, tail: (i * 11111u16.to_usize()).to_u16() }
        gu[i] = GenBox { head: (i + 20usize).to_u8(), payload: (240usize - i * 33usize).to_u8(), tail: (i + 50000usize).to_u16() }
        i = i + 1usize
    }
    i = 0usize
    while i < 3usize {
        gp[i] = GenBox { head: (i + 99usize).to_u8(), payload: PadC { a: i.to_f64() + 0.75f64, b: i != 1usize }, tail: (i + 60000usize).to_u16() }
        ga[i] = GenBox { head: (i + 88usize).to_u8(), payload: [i.to_u8(), (i + 9usize).to_u8(), (i + 99usize).to_u8(), (i + 200usize).to_u8()], tail: (i + 40000usize).to_u16() }
        i = i + 1usize
    }
    i = 0usize
    while i < 4usize {
        h = hmix(h, gi[i].head.to_u64())
        h = hmix_i64(h, gi[i].payload)
        h = hmix(h, gi[i].tail.to_u64())
        h = hmix(h, gu[i].head.to_u64())
        h = hmix(h, gu[i].payload.to_u64())
        h = hmix(h, gu[i].tail.to_u64())
        i = i + 1usize
    }
    i = 0usize
    while i < 3usize {
        h = hmix(h, gp[i].head.to_u64())
        h = hmix(h, gp[i].payload.a.to_bits())
        h = hmix_bool(h, gp[i].payload.b)
        h = hmix(h, gp[i].tail.to_u64())
        h = hmix(h, ga[i].head.to_u64())
        h = hmix(h, ga[i].tail.to_u64())
        h = hmix(h, ga[i].payload[2].to_u64())
        i = i + 1usize
    }
    h
}

@export pub fn blind_refs_slices_large_enums() -> u64 {
    let mut h = 14695981039346656037u64

    // Pass [PadA; 4] by value, by mut ref, and by slice / mut slice.
    let mut pa: [PadA; 4] = [
        PadA { a: 10u8, b: -5i64, c: 201u8 },
        PadA { a: 20u8, b: 100i64, c: 202u8 },
        PadA { a: 30u8, b: -999i64, c: 203u8 },
        PadA { a: 40u8, b: 7777i64, c: 204u8 },
    ]
    let pa2 = transform_pad_a_array_val(pa, 5u8)
    mutate_pad_a_array_ref(mut pa)
    mutate_pad_a_slice(mut pa[1usize..3usize])
    h = hmix(h, sum_pad_a_slice(pa[0usize..4usize]))
    h = hmix(h, sum_pad_a_slice(pa2[0usize..4usize]))

    // LargeCopy (>64B) exercises memset/memcpy/memmove paths + self/alias copies.
    let mut lg: [LargeCopy; 3] = [
        LargeCopy { hdr: 0u8, buf: [0u8; 80], tail: 0u16 }; 3
    ]
    let mut i: usize = 0usize
    while i < 3usize {
        lg[i].hdr = (i + 100usize).to_u8()
        lg[i].tail = (i * 1234usize + 55000usize).to_u16()
        let mut j: usize = 0usize
        while j < 80usize {
            lg[i].buf[j] = ((i * 61usize + j * 3usize + 7usize) % 256usize).to_u8()
            j = j + 1usize
        }
        i = i + 1usize
    }
    lg[1] = lg[1]
    lg[0] = lg[2]
    lg[2].hdr = 255u8
    lg[2].buf[79] = 0xEEu8
    i = 0usize
    while i < 3usize {
        h = hmix(h, lg[i].hdr.to_u64())
        h = hmix(h, lg[i].tail.to_u64())
        h = hmix(h, lg[i].buf[0].to_u64())
        h = hmix(h, lg[i].buf[39].to_u64())
        h = hmix(h, lg[i].buf[79].to_u64())
        i = i + 1usize
    }

    // Non-@copy value-only struct array (move/overwrite/partial update).
    let mut nc: [NonCopyVal; 4] = [
        NonCopyVal { a: 1u8, b: 10i64, c: 100u16, flag: false },
        NonCopyVal { a: 2u8, b: 20i64, c: 200u16, flag: true },
        NonCopyVal { a: 3u8, b: 30i64, c: 300u16, flag: false },
        NonCopyVal { a: 4u8, b: 40i64, c: 400u16, flag: true },
    ]
    i = 0usize
    while i < 4usize {
        nc[i] = NonCopyVal {
            a: (200usize + i * 7usize).to_u8(),
            b: -300i64 + i.to_i64() * 555i64,
            c: (40000usize + i * 3333usize).to_u16(),
            flag: i == 2usize,
        }
        i = i + 1usize
    }
    nc[1].a = nc[1].a.wrapping_add(11u8)
    nc[3].b = nc[3].b - 999i64
    nc[0] = NonCopyVal { a: 77u8, b: -7777i64, c: 55555u16, flag: true }
    i = 0usize
    while i < 4usize {
        h = hmix(h, nc[i].a.to_u64())
        h = hmix_i64(h, nc[i].b)
        h = hmix(h, nc[i].c.to_u64())
        h = hmix_bool(h, nc[i].flag)
        i = i + 1usize
    }

    // Enum and tuple arrays carrying padding-sensitive structs.
    let mut slots: [Slot; 4] = [
        Slot.Empty,
        Slot.Full(PadA { a: 251u8, b: -123456789i64, c: 9u8 }),
        Slot.Byte(0xABu8),
        Slot.Pair(PadB { a: -42i32, b: 199u8 }, PadC { a: 6.25f64, b: true }),
    ]
    slots[0] = Slot.Full(PadA { a: 12u8, b: 987654i64, c: 244u8 })
    i = 0usize
    while i < 4usize {
        match slots[i] {
            Slot.Empty => { h = hmix(h, 0u64) }
            Slot.Full(x) => { h = hmix(h, read_pad_a_val(x)) }
            Slot.Byte(b) => { h = hmix(h, b.to_u64()) }
            Slot.Pair(b, c) => {
                h = hmix_i64(h, b.a.to_i64())
                h = hmix(h, b.b.to_u64())
                h = hmix(h, c.a.to_bits())
                h = hmix_bool(h, c.b)
            }
        }
        i = i + 1usize
    }

    let mut tup: [(u8, PadA, bool); 4] = [
        (1u8, PadA { a: 11u8, b: -1i64, c: 211u8 }, true),
        (2u8, PadA { a: 22u8, b: -2i64, c: 222u8 }, false),
        (3u8, PadA { a: 33u8, b: -3i64, c: 233u8 }, true),
        (4u8, PadA { a: 44u8, b: -4i64, c: 244u8 }, false),
    ]
    tup[2].1.a = 99u8
    tup[2].1.b = 5555i64
    i = 0usize
    while i < 4usize {
        h = hmix(h, tup[i].0.to_u64())
        h = hmix(h, read_pad_a_val(tup[i].1))
        h = hmix_bool(h, tup[i].2)
        i = i + 1usize
    }
    h
}

@export pub fn blind_round2_narrow_shapes() -> u64 {
    let mut h = 14695981039346656037u64

    // 1. Struct holding [(u8, [u8; 4]); 2] sliced directly into [ (u8, [u8; 4]) ] callee (read + mut).
    let mut th = TupleArrHolder {
        tag: 251u8,
        rows: [
            (10u8, [1u8, 2u8, 3u8, 4u8]),
            (20u8, [10u8, 20u8, 30u8, 40u8]),
        ],
        tail: -98765i64,
    }
    h = hmix(h, sum_tup_slice(th.rows[0usize..2usize]))
    mutate_tup_slice(mut th.rows[0usize..2usize], 0x35u8)
    h = hmix(h, sum_tup_slice(th.rows[0usize..2usize]))
    h = hmix(h, th.tag.to_u64())
    h = hmix_i64(h, th.tail)

    // 2. Tuple holding [(u8, [u8; 4]); 2] and 2D array holding [[(u8, [u8; 4]); 2]; 2].
    let mut t_nested: (u8, [(u8, [u8; 4]); 2]) = (9u8, [(3u8, [5u8, 6u8, 7u8, 8u8]), (4u8, [9u8, 10u8, 11u8, 12u8])])
    h = hmix(h, sum_tup_slice(t_nested.1[0usize..2usize]))
    mutate_tup_slice(mut t_nested.1[1usize..2usize], 0x11u8)
    h = hmix(h, sum_tup_slice(t_nested.1[0usize..2usize]))

    let mut m_tup: [[(u8, [u8; 4]); 2]; 2] = [
        [(1u8, [11u8, 12u8, 13u8, 14u8]), (2u8, [21u8, 22u8, 23u8, 24u8])],
        [(3u8, [31u8, 32u8, 33u8, 34u8]), (4u8, [41u8, 42u8, 43u8, 44u8])],
    ]
    h = hmix(h, sum_tup_slice(m_tup[1][0usize..2usize]))
    mutate_tup_slice(mut m_tup[1][0usize..2usize], 0x22u8)
    h = hmix(h, sum_tup_slice(m_tup[1][0usize..2usize]))

    // 3. Generic struct holding [(u8, [u16; 3]); 2] sliced directly.
    let gt: GenericTupleHolder<[u16; 3]> = GenericTupleHolder {
        tag: 199u8,
        items: [
            (7u8, [100u16, 40000u16, 65000u16]),
            (8u8, [200u16, 50000u16, 65500u16]),
        ],
    }
    h = hmix(h, sum_gen_tup_slice(gt.items[0usize..2usize]))

    // 4. Slice of arrays [[u8; 4]] from local 2D array, GenArr<Byte4>, and MatrixLarge (>64B).
    let mut m2d: [[u8; 4]; 3] = [[1u8, 2u8, 3u8, 4u8], [5u8, 6u8, 7u8, 8u8], [9u8, 10u8, 11u8, 12u8]]
    h = hmix(h, sum_2d_slice(m2d[0usize..3usize]))
    mutate_2d_slice(mut m2d[1usize..3usize], 0x44u8)
    h = hmix(h, sum_2d_slice(m2d[0usize..3usize]))
    let mut gb: GenArr<Byte4> = GenArr {
        head: 55u8,
        arr: [[1u8, 2u8, 3u8, 4u8], [5u8, 6u8, 7u8, 8u8], [9u8, 10u8, 11u8, 12u8], [13u8, 14u8, 15u8, 16u8]],
        tail: 44444u16,
    }
    h = hmix(h, sum_2d_slice(gb.arr[1usize..4usize]))
    mutate_2d_slice(mut gb.arr[1usize..3usize], 0x55u8)
    h = hmix(h, sum_2d_slice(gb.arr[0usize..4usize]))

    // 5. Large (>64B) tuple and 2D array with narrow shape (indirect ABI + large copy paths).
    let mut tl = TupleLargeHolder { tag: 77u8, big: (88u8, [0u8; 80]) }
    let mut j: usize = 0usize
    while j < 80usize {
        tl.big.1[j] = (j.wrapping_mul(3usize).wrapping_add(11usize) % 256usize).to_u8()
        j = j + 1usize
    }
    h = hmix(h, take_tup_large(tl.big))
    mutate_tup_large(mut tl.big, 0x7Au8)
    h = hmix(h, take_tup_large(tl.big))

    let mut ml = MatrixLarge { tag: 33u8, grid: [[0u8; 4]; 20] }
    let mut r: usize = 0usize
    while r < 20usize {
        let mut c: usize = 0usize
        while c < 4usize {
            ml.grid[r][c] = ((r * 7usize + c * 13usize + 1usize) % 256usize).to_u8()
            c = c + 1usize
        }
        r = r + 1usize
    }
    ml.grid[19] = ml.grid[3]
    h = hmix(h, sum_2d_slice(ml.grid[0usize..20usize]))

    // 6. Function returning (u8, [u8; 4]) + slicing field + conditional join.
    let p0 = make_tup_u8x4(240u8)
    let p1 = make_tup_u8x4(100u8)
    let chosen = if th.tail < 0i64 { p0 } else { p1 }
    h = hmix(h, chosen.0.to_u64())
    h = hmix(h, sum_u8_slice(chosen.1[0usize..4usize]))

    // 7. Re-slicing a tuple-slice parameter (subslice of slice).
    let whole_tup_s = th.rows[0usize..2usize]
    h = hmix(h, sum_tup_slice(whole_tup_s[1usize..2usize]))
    h
}
"#;

const HEAP_NONCOPY_SRC: &str = r#"
@copy struct PadA {
    a: u8,
    b: i64,
    c: u8,
}

struct NonCopyHeap {
    id: u8,
    tag: u16,
    payload: Vec<u8>,
    weight: i64,
    active: bool,
    items: [PadA; 2],
}

struct NonCopyNestedShapes {
    tag: u8,
    v: Vec<u8>,
    rows: [(u8, [i16; 3]); 2],
    grid: [[u8; 4]; 2],
}

fn hmix(h: u64, v: u64) -> u64 {
    (h ^ v).wrapping_mul(1099511628211u64)
}

fn hmix_i64(h: u64, v: i64) -> u64 {
    if v < 0i64 {
        hmix(h ^ 0x9E3779B97F4A7C15u64, (0i64 - (v + 1i64)).to_u64())
    } else {
        hmix(h, v.to_u64())
    }
}

fn mutate_heap_elem(mut e: NonCopyHeap, k: u8) {
    e.id = e.id.wrapping_add(k)
    e.tag = e.tag.wrapping_add(k.to_u16().wrapping_mul(10u16))
    e.weight = e.weight + k.to_i64()
    e.payload.push(k)
    e.items[1].a = e.items[1].a ^ k
    e.items[0].b = e.items[0].b - k.to_i64()
}

fn make_elem(i: usize) -> NonCopyHeap {
    let mut v: Vec<u8> = Vec.new()
    v.push(((i + 1usize) % 256usize).to_u8())
    v.push(((i * 19usize + 130usize) % 256usize).to_u8())
    NonCopyHeap {
        id: ((250usize - (i % 8usize) * 17usize) % 256usize).to_u8(),
        tag: ((30000usize + i * 7777usize) % 65536usize).to_u16(),
        payload: v,
        weight: -1000i64 + i.to_i64() * 333i64,
        active: (i % 2usize) == 1usize,
        items: [
            PadA { a: ((i + 10usize) % 256usize).to_u8(), b: -50i64 - i.to_i64(), c: ((240usize - i) % 256usize).to_u8() },
            PadA { a: ((i + 20usize) % 256usize).to_u8(), b: 50i64 + i.to_i64(), c: ((230usize - i) % 256usize).to_u8() },
        ],
    }
}

@export pub fn blind_noncopy_heap_arrays() -> u64 {
    let mut h = 14695981039346656037u64
    let mut arr: [NonCopyHeap; 4] = [make_elem(0usize), make_elem(1usize), make_elem(2usize), make_elem(3usize)]
    let mut i: usize = 0usize
    while i < 4usize {
        // Dynamic loop overwrite drops the old Vec<u8> and replaces the mixed-field struct.
        arr[i] = make_elem(i + 10usize)
        i = i + 1usize
    }
    i = 0usize
    while i < 4usize {
        mutate_heap_elem(mut arr[i], (i + 5usize).to_u8())
        i = i + 1usize
    }
    // Partial field updates on non-@copy heap structs.
    arr[0].id = arr[0].id.wrapping_add(13u8)
    arr[2].weight = arr[2].weight - 777i64
    arr[3].items[0].a = 0xFAu8
    // Read back after loop overwrite, ref mutation, and partial updates.
    i = 0usize
    while i < 4usize {
        h = hmix(h, arr[i].id.to_u64())
        h = hmix(h, arr[i].tag.to_u64())
        h = hmix_i64(h, arr[i].weight)
        h = hmix(h, if arr[i].active { 1u64 } else { 0u64 })
        h = hmix(h, arr[i].payload.len().to_u64())
        let mut j: usize = 0usize
        while j < arr[i].payload.len() {
            h = hmix(h, arr[i].payload[j].to_u64())
            j = j + 1usize
        }
        h = hmix(h, arr[i].items[0].a.to_u64())
        h = hmix_i64(h, arr[i].items[0].b)
        h = hmix(h, arr[i].items[0].c.to_u64())
        h = hmix(h, arr[i].items[1].a.to_u64())
        h = hmix_i64(h, arr[i].items[1].b)
        h = hmix(h, arr[i].items[1].c.to_u64())
        i = i + 1usize
    }
    h
}

fn sum_u8_s(s: [u8]) -> u64 {
    let mut h = 5u64
    let mut i: usize = 0usize
    while i < s.len() { h = hmix(h, s[i].to_u64()); i = i + 1usize }
    h
}

fn sum_i16_s(s: [i16]) -> u64 {
    let mut h = 9u64
    let mut i: usize = 0usize
    while i < s.len() { h = hmix_i64(h, s[i].to_i64()); i = i + 1usize }
    h
}

@export pub fn blind_round2_vec_nested() -> u64 {
    let mut h = 14695981039346656037u64

    let mut v2d: Vec<[[u8; 4]; 2]> = Vec.new()
    v2d.push([[1u8, 2u8, 3u8, 4u8], [5u8, 6u8, 7u8, 8u8]])
    v2d.push([[10u8, 20u8, 30u8, 40u8], [250u8, 251u8, 252u8, 253u8]])
    h = hmix(h, sum_u8_s(v2d[1][1][0usize..4usize]))

    let mut vti: Vec<(u8, [i16; 3])> = Vec.new()
    vti.push((250u8, [-30000i16, 0i16, 30000i16]))
    vti.push((251u8, [-1i16, -2i16, -3i16]))
    h = hmix(h, vti[0].0.to_u64())
    h = hmix(h, sum_i16_s(vti[0].1[0usize..3usize]))
    h = hmix(h, vti[1].0.to_u64())
    h = hmix(h, sum_i16_s(vti[1].1[0usize..3usize]))

    let mut vta: Vec<[(u8, [u16; 2]); 2]> = Vec.new()
    vta.push([(1u8, [1000u16, 65000u16]), (2u8, [2000u16, 64000u16])])
    vta.push([(3u8, [3000u16, 63000u16]), (4u8, [4000u16, 62000u16])])
    let mut i: usize = 0usize
    while i < vta.len() {
        let mut j: usize = 0usize
        while j < 2usize {
            h = hmix(h, vta[i][j].0.to_u64())
            h = hmix(h, vta[i][j].1[0].to_u64())
            h = hmix(h, vta[i][j].1[1].to_u64())
            j = j + 1usize
        }
        i = i + 1usize
    }

    let mut arr_nc: [NonCopyNestedShapes; 2] = [
        NonCopyNestedShapes {
            tag: 1u8,
            v: Vec.new(),
            rows: [(10u8, [-100i16, 200i16, -300i16]), (20u8, [400i16, -500i16, 600i16])],
            grid: [[1u8, 2u8, 3u8, 4u8], [5u8, 6u8, 7u8, 8u8]],
        },
        NonCopyNestedShapes {
            tag: 2u8,
            v: Vec.new(),
            rows: [(30u8, [-1i16, -2i16, -3i16]), (40u8, [32000i16, -32000i16, 0i16])],
            grid: [[250u8, 251u8, 252u8, 253u8], [100u8, 101u8, 102u8, 103u8]],
        },
    ]
    arr_nc[0].v.push(7u8)
    arr_nc[1].v.push(9u8)
    arr_nc[0] = NonCopyNestedShapes {
        tag: 99u8,
        v: Vec.new(),
        rows: [(50u8, [-10i16, -20i16, -30i16]), (60u8, [10i16, 20i16, 30i16])],
        grid: [[9u8, 8u8, 7u8, 6u8], [5u8, 4u8, 3u8, 2u8]],
    }
    arr_nc[0].v.push(42u8)
    h = hmix(h, arr_nc[0].tag.to_u64())
    h = hmix(h, sum_i16_s(arr_nc[0].rows[1].1[0usize..3usize]))
    h = hmix(h, sum_u8_s(arr_nc[0].grid[0][0usize..4usize]))
    h = hmix(h, sum_u8_s(arr_nc[1].grid[0][0usize..4usize]))
    h = hmix(h, sum_i16_s(arr_nc[1].rows[1].1[0usize..3usize]))
    h = hmix(h, arr_nc[0].v[0].to_u64())
    h = hmix(h, arr_nc[1].v[0].to_u64())
    h
}
"#;

const PURE_EXPORTS: &[&str] = &[
    "blind_jpeg_and_padding",
    "blind_nested_aliases_generics",
    "blind_refs_slices_large_enums",
    "blind_round2_narrow_shapes",
];

const HEAP_EXPORTS: &[&str] = &["blind_noncopy_heap_arrays", "blind_round2_vec_nested"];

struct CleanDir(PathBuf);
impl Drop for CleanDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn compile_mir(name: &str, src: &str, width: PointerWidth) -> Module {
    let mut mir = compile_to_mir_for_target(name, src, BuildProfile::Release, width)
        .expect("compile to MIR");
    verify_mir(&mut mir).expect("verify MIR");
    mir
}

fn run_wasm(wasm_path: &Path, fn_name: &str) -> u64 {
    let script = format!(
        r#"
const fs = require("fs");
const bytes = fs.readFileSync({path:?});
(async () => {{
  const {{ instance }} = await WebAssembly.instantiate(bytes, {{}});
  const r = instance.exports[{fn_name:?}]();
  console.log(BigInt.asUintN(64, r).toString());
}})();
"#,
        path = wasm_path.to_str().expect("utf8"),
    );
    let out = Command::new("node").arg("-e").arg(script).output().expect("node");
    assert!(
        out.status.success(),
        "node failed for {fn_name}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().expect("u64")
}

fn run_asan_ubsan(dir: &Path, tag: &str, ir: &str, harness: &str, expected: &str) {
    let ll = dir.join(format!("{tag}_asan.ll"));
    let c = dir.join(format!("{tag}_asan.c"));
    let exe = dir.join(format!("{tag}_asan{}", if cfg!(windows) { ".exe" } else { "" }));
    fs::write(&ll, ir).expect("write ir");
    // Match compile_native's binary stdout when invoking Clang directly.
    let shim = format!(r#"#include <stdlib.h>
#include <stdint.h>
#ifdef _WIN32
#include <io.h>
#include <fcntl.h>
static void __attribute__((constructor)) binary_stdout(void) {{ if (_setmode(1, _O_BINARY) < 0) _Exit(98); }}
#endif
void __slime_trap(int32_t code) {{ _Exit(100 + code); }}
{harness}"#);
    fs::write(&c, shim).expect("write shim");
    let mut cc = Command::new("clang");
    cc.args(["-O3", "-g", "-fno-omit-frame-pointer", "-Wno-override-module"]);
    if !cfg!(windows) {
        cc.args(["-fsanitize=address,undefined", "-fno-sanitize-recover=all"]);
    }
    cc.arg(&ll).arg(&c);
    if !cfg!(windows) {
        cc.arg("-lm");
    }
    let status = cc.arg("-o").arg(&exe).output().expect("clang asan");
    assert!(
        status.status.success(),
        "clang ASan+UBSan build failed for {tag}:\n{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let mut run_cmd = Command::new(&exe);
    if !cfg!(windows) {
        run_cmd
            .env("ASAN_OPTIONS", "halt_on_error=1:abort_on_error=1:detect_leaks=1")
            .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1");
    }
    let out = run_cmd.output().expect("run asan");
    assert!(
        out.status.success(),
        "ASan+UBSan run failed for {tag}:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        expected,
        "LLVM -O3 ASan+UBSan mismatch on {tag}"
    );
}

#[test]
fn blind_pure_struct_arrays_all_backends() {
    let dir = std::env::temp_dir().join(format!("slime_blind_pure_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let _guard = CleanDir(dir.clone());

    let mir64 = compile_mir("blind_pure.slime", PURE_SRC, PointerWidth::W64);
    let mut vm = Vm::new(&mir64);
    let mut jit = LiveSession::new(mir64.clone(), JitOptions::default()).expect("Cranelift JIT");

    let mut expected = Vec::new();
    for &name in PURE_EXPORTS {
        let vm_val = match vm.call_by_name(name, vec![]).expect("VM run") {
            Value::U64(v) => v,
            other => panic!("unexpected VM value for {name}: {other:?}"),
        };
        let jit_val = match jit.call_by_name(name, vec![]).expect("JIT run") {
            Value::U64(v) => v,
            other => panic!("unexpected JIT value for {name}: {other:?}"),
        };
        assert_eq!(jit_val, vm_val, "Cranelift JIT mismatch vs VM on {name}");
        expected.push((name, vm_val));
    }

    let harness = r#"
#include <stdio.h>
#include <stdint.h>
extern uint64_t blind_jpeg_and_padding(void);
extern uint64_t blind_nested_aliases_generics(void);
extern uint64_t blind_refs_slices_large_enums(void);
extern uint64_t blind_round2_narrow_shapes(void);
int main(void) {
  printf("%llu\n%llu\n%llu\n%llu\n",
    (unsigned long long)blind_jpeg_and_padding(),
    (unsigned long long)blind_nested_aliases_generics(),
    (unsigned long long)blind_refs_slices_large_enums(),
    (unsigned long long)blind_round2_narrow_shapes());
  return 0;
}
"#;
    let expected_str = expected
        .iter()
        .map(|(_, v)| v.to_string())
        .collect::<Vec<_>>()
        .join("\n");

    for (tag, opt) in [("o0", OptLevel::O0), ("o3", OptLevel::O3)] {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level: opt,
            trap_mode: TrapMode::TrapCode,
            tree_shake: true,
            ..Default::default()
        };
        let em = emit_module(&mir64, &opts).expect("emit native LLVM IR");
        let exe = dir.join(format!("blind_pure_{tag}"));
        compile_native(&em.llvm_ir, &exe, &opts, Some(harness)).expect("compile native");
        let out = Command::new(&exe).output().expect("run native");
        assert!(out.status.success(), "native {tag} failed: {out:?}");
        let actual = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert_eq!(actual, expected_str, "LLVM native {tag} mismatch vs VM/JIT");
        if tag == "o3" {
            run_asan_ubsan(&dir, "pure", &em.llvm_ir, harness, &expected_str);
        }
    }

    let mir32 = compile_mir("blind_pure.slime", PURE_SRC, PointerWidth::W32);
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        wasm_exports: PURE_EXPORTS.iter().map(|s| (*s).to_owned()).collect(),
        ..Default::default()
    };
    let w_em = emit_module(&mir32, &w_opts).expect("emit wasm IR");
    let w_path = dir.join("blind_pure.wasm");
    compile_wasm(&w_em.llvm_ir, &w_path, &w_opts).expect("compile wasm");
    for (name, exp) in &expected {
        assert_eq!(run_wasm(&w_path, name), *exp, "Wasm32 mismatch vs VM/JIT on {name}");
    }
}

#[test]
fn blind_noncopy_heap_struct_arrays_native_asan() {
    let dir = std::env::temp_dir().join(format!("slime_blind_heap_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let _guard = CleanDir(dir.clone());

    let mir64 = compile_mir("blind_heap.slime", HEAP_NONCOPY_SRC, PointerWidth::W64);
    let mut vm = Vm::new(&mir64);
    let mut jit = LiveSession::new(mir64.clone(), JitOptions::default()).expect("Cranelift JIT");

    let mut expected = Vec::new();
    for &name in HEAP_EXPORTS {
        let vm_val = match vm.call_by_name(name, vec![]).expect("VM run") {
            Value::U64(v) => v,
            other => panic!("unexpected VM value for {name}: {other:?}"),
        };
        let jit_val = match jit.call_by_name(name, vec![]).expect("JIT run") {
            Value::U64(v) => v,
            other => panic!("unexpected JIT value for {name}: {other:?}"),
        };
        assert_eq!(jit_val, vm_val, "Cranelift JIT mismatch vs VM on {name}");
        expected.push((name, vm_val));
    }

    let harness = r#"
#include <stdio.h>
#include <stdint.h>
extern uint64_t blind_noncopy_heap_arrays(void);
extern uint64_t blind_round2_vec_nested(void);
int main(void) {
  printf("%llu\n%llu\n",
    (unsigned long long)blind_noncopy_heap_arrays(),
    (unsigned long long)blind_round2_vec_nested());
  return 0;
}
"#;
    let expected_str = expected
        .iter()
        .map(|(_, v)| v.to_string())
        .collect::<Vec<_>>()
        .join("\n");

    for (tag, opt) in [("o0", OptLevel::O0), ("o3", OptLevel::O3)] {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level: opt,
            trap_mode: TrapMode::TrapCode,
            tree_shake: true,
            ..Default::default()
        };
        let em = emit_module(&mir64, &opts).expect("emit native LLVM IR");
        let exe = dir.join(format!("blind_heap_{tag}"));
        compile_native(&em.llvm_ir, &exe, &opts, Some(harness)).expect("compile native");
        let out = Command::new(&exe).output().expect("run native");
        assert!(out.status.success(), "native {tag} failed: {out:?}");
        let actual = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert_eq!(actual, expected_str, "LLVM native {tag} mismatch vs VM/JIT");
        if tag == "o3" {
            run_asan_ubsan(&dir, "heap", &em.llvm_ir, harness, &expected_str);
        }
    }
}
