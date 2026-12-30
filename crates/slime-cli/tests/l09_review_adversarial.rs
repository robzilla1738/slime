//! Independent blind adversarial review tests for L09 (everyday stdlib).
//! Covers edge cases, error paths, unicode/overflow/empty inputs, randomized
//! model checks, RFC/Python oracle vectors, and VM/JIT/native parity.

use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn run_on_all_backends(name: &str, src: &str) {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("slime_l09_rev_{name}_{}_{id}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("main.slime");
    fs::write(&path, src).expect("write slime");

    let mut outputs = Vec::new();
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&path)
            .args(["--backend", backend])
            .output()
            .expect("run slime");
        assert!(
            out.status.success(),
            "{name} failed on {backend} (code={:?}):\nstdout:\n{}\nstderr:\n{}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((backend, String::from_utf8_lossy(&out.stdout).into_owned()));
    }
    assert_eq!(outputs[0].1, outputs[1].1, "{name}: vm vs jit stdout mismatch");
    assert_eq!(outputs[0].1, outputs[2].1, "{name}: vm vs native stdout mismatch");
    let _ = fs::remove_dir_all(&dir);
}

fn run_expect_trap_all_backends(name: &str, src: &str) {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("slime_l09_rev_trap_{name}_{}_{id}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("main.slime");
    fs::write(&path, src).expect("write slime");

    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&path)
            .args(["--backend", backend])
            .output()
            .expect("run slime");
        assert!(
            !out.status.success(),
            "{name} unexpectedly succeeded on {backend}:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn review_graph_adversarial_vm_jit_native() {
    let src = r#"
use std.graph.{Graph}

pub fn main() {
    // Empty graph invariants.
    let mut g = Graph.new()
    assert g.node_count() == 0usize
    assert g.edge_count() == 0usize
    assert g.node_ids.len() == 0usize
    assert !g.has_cycle()

    let a = g.add_node(1)
    let b = g.add_node(2)
    let c = g.add_node(3)
    let d = g.add_node(4)
    let _ = g.add_edge(a, b, 10)
    let _ = g.add_edge(b, c, 20)
    let _ = g.add_edge(a, c, 30)
    let _ = g.add_edge(a, c, 31) // multi-edge
    let _ = g.add_edge(c, a, 40)
    let self1 = match g.add_edge(c, c, 50) { Some(x) => x, None => { assert false; return } }
    let self2 = match g.add_edge(c, c, 51) { Some(x) => x, None => { assert false; return } }
    assert g.edge_count() == 7usize
    assert g.out_degree(a) == 3usize
    assert g.in_degree(a) == 1usize
    assert g.out_degree(c) == 3usize
    assert g.in_degree(c) == 5usize
    assert g.has_cycle()

    // Remove one self-loop, double-remove must return None.
    assert g.remove_edge(self1).is_some()
    assert g.remove_edge(self1).is_none()
    assert g.edge_count() == 6usize
    assert g.out_degree(c) == 2usize
    assert g.in_degree(c) == 4usize
    assert g.has_cycle()

    // Remove node c: detaches outgoing, incoming, multi-edge, and remaining self-loop.
    assert g.remove_node(c).is_some()
    assert g.remove_node(c).is_none()
    assert g.remove_edge(self2).is_none()
    assert !g.has_node(c)
    assert g.node_label(c) == None
    assert g.node_count() == 3usize
    assert g.node_ids.len() == 3usize
    assert g.edge_count() == 1usize
    assert g.out_degree(a) == 1usize
    assert g.in_degree(a) == 0usize
    assert g.out_degree(b) == 0usize
    assert g.in_degree(b) == 1usize
    assert g.out_degree(c) == 0usize
    assert g.in_degree(c) == 0usize
    assert g.reachable_count(c) == 0usize
    assert !g.has_cycle()

    // Generational slot reuse must not revive stale handle c.
    let e = g.add_node(99)
    assert !g.has_node(c)
    assert g.has_node(e)
    assert g.node_label(e) == Some(99)
    assert g.add_edge(c, d, 1).is_none()
    assert g.add_edge(d, c, 1).is_none()

    // Churn 200 add/remove cycles: node_ids must stay compacted.
    let mut i = 0
    while i < 200 {
        let tmp = g.add_node(i)
        let _ = g.add_edge(d, tmp, i)
        let _ = g.add_edge(tmp, d, i)
        assert g.remove_node(tmp).is_some()
        i += 1
    }
    assert g.node_count() == 4usize
    assert g.node_ids.len() == 4usize
    assert g.edge_count() == 1usize
    assert g.out_degree(d) == 0usize
    assert g.in_degree(d) == 0usize

    // Remove sole node path.
    let mut single = Graph.new()
    let s0 = single.add_node(7)
    let _ = single.add_edge(s0, s0, 1)
    assert single.remove_node(s0).is_some()
    assert single.node_count() == 0usize
    assert single.node_ids.len() == 0usize
    assert single.edge_count() == 0usize
    assert !single.has_cycle()

    // Deep chain (1500 nodes) exercises iterative reachability & cycle checks.
    let mut deep = Graph.new()
    let first = deep.add_node(0)
    let mut prev = first
    let mut k = 1
    while k < 1500 {
        let cur = deep.add_node(k)
        assert deep.add_edge(prev, cur, 1).is_some()
        prev = cur
        k += 1
    }
    assert deep.reachable_count(first) == 1500usize
    assert !deep.has_cycle()
    assert deep.add_edge(prev, first, 1).is_some()
    assert deep.has_cycle()
    assert deep.remove_node(prev).is_some()
    assert deep.edge_count() == 1498usize
    assert !deep.has_cycle()
    println("graph_ok")
}
"#;
    run_on_all_backends("graph", src);
}

#[test]
fn review_ordered_map_randomized_model_check_vm_jit_native() {
    let src = r#"
use std.ordered_map.{OrderedMap, omap_new, omap_len, omap_is_empty, omap_insert, omap_get, omap_remove, omap_min, omap_max, omap_keys, omap_values, omap_range_keys}

fn model_find(ks: [i32], key: i32) -> Option<usize> {
    let mut i = 0usize
    while i < ks.len() {
        if ks[i] == key { return Some(i) }
        i += 1usize
    }
    None
}

pub fn main() {
    let mut m: OrderedMap<i32, i32> = omap_new()
    let mut ref_k: Vec<i32> = Vec.new()
    let mut ref_v: Vec<i32> = Vec.new()
    assert omap_is_empty(m)
    assert omap_min(m) == None
    assert omap_max(m) == None
    assert omap_remove(mut m, 42) == None
    assert omap_range_keys(m, 0, 10).len() == 0usize

    // Boundary i32::MIN / i32::MAX keys.
    assert omap_insert(mut m, -2147483648, 1) == None
    assert omap_insert(mut m, 2147483647, 2) == None
    assert omap_min(m) == Some((-2147483648, 1))
    assert omap_max(m) == Some((2147483647, 2))
    assert omap_range_keys(m, 2147483647, -2147483648).len() == 0usize
    assert omap_remove(mut m, -2147483648) == Some(1)
    assert omap_remove(mut m, 2147483647) == Some(2)
    assert omap_is_empty(m)

    // Deterministic LCG randomized insert/overwrite/remove/range model check.
    let mut seed = 0x12345678u32
    let mut step = 0
    while step < 300 {
        seed = seed.wrapping_mul(1664525u32).wrapping_add(1013904223u32)
        let op = seed % 5u32
        seed = seed.wrapping_mul(1664525u32).wrapping_add(1013904223u32)
        let key = (seed % 40u32).to_i32() - 20
        let val = step
        if op < 3u32 {
            let got = omap_insert(mut m, key, val)
            match model_find(ref_k.as_slice(), key) {
                Some(idx) => {
                    assert got == Some(ref_v[idx])
                    ref_v[idx] = val
                }
                None => {
                    assert got == None
                    ref_k.push(key)
                    ref_v.push(val)
                }
            }
        } else {
            let got = omap_remove(mut m, key)
            match model_find(ref_k.as_slice(), key) {
                Some(idx) => {
                    assert got == Some(ref_v[idx])
                    let _ = ref_k.swap_remove(idx)
                    let _ = ref_v.swap_remove(idx)
                }
                None => {
                    assert got == None
                }
            }
        }
        assert omap_len(m) == ref_k.len()
        // Check sortedness and exact key/value correspondence.
        let ks = omap_keys(m)
        let vs = omap_values(m)
        assert ks.len() == ref_k.len()
        assert vs.len() == ref_k.len()
        let mut i = 0usize
        while i < ks.len() {
            if i > 0usize { assert ks[i - 1usize] < ks[i] }
            assert omap_get(m, ks[i]) == Some(vs[i])
            let Some(ridx) = model_find(ref_k.as_slice(), ks[i]) else { assert false; return }
            assert ref_v[ridx] == vs[i]
            i += 1usize
        }
        if ks.len() == 0usize {
            assert omap_min(m) == None && omap_max(m) == None
        } else {
            assert omap_min(m) == Some((ks[0usize], vs[0usize]))
            assert omap_max(m) == Some((ks[ks.len() - 1usize], vs[vs.len() - 1usize]))
        }
        if step % 15 == 0 {
            let rk = omap_range_keys(m, -7, 8)
            let mut expected = 0usize
            let mut j = 0usize
            while j < ks.len() {
                if ks[j] >= -7 && ks[j] <= 8 {
                    assert rk[expected] == ks[j]
                    expected += 1usize
                }
                j += 1usize
            }
            assert rk.len() == expected
        }
        step += 1
    }

    // Drain completely to 0 and refill.
    let rem = omap_keys(m)
    let mut r = 0usize
    while r < rem.len() {
        assert omap_remove(mut m, rem[r]).is_some()
        r += 1usize
    }
    assert omap_is_empty(m) && omap_min(m) == None && omap_max(m) == None
    assert omap_insert(mut m, 7, 77) == None
    assert omap_get(m, 7) == Some(77)
    println("omap_ok")
}
"#;
    run_on_all_backends("ordered_map", src);
}

#[test]
fn review_collections_and_hash_adversarial_vm_jit_native() {
    let src = r#"
use std.hash.{SipHasher, siphash24}
use std.interner.{Interner, Symbol}
use std.bitset.{BitSet}
use std.slotmap.{SlotMap, SlotKey, slotmap_new, slotmap_len, slotmap_insert, slotmap_get, slotmap_set, slotmap_remove, slotmap_keys}
use std.ring.{Ring, ring_with_capacity, ring_len, ring_is_empty, ring_is_full, ring_try_push, ring_push_overwrite, ring_pop, ring_peek, ring_peek_back, ring_get, ring_clear}
use std.smallvec.{SmallVec8, smallvec_new, smallvec_len, smallvec_is_spilled, smallvec_get, smallvec_set, smallvec_push, smallvec_pop, smallvec_swap_remove, smallvec_clear, smallvec_to_vec}

pub fn main() {
    // 1. SipHash-2-4 Python oracle vectors including lengths 0,1,7,8,9,15,16,17,255,256,257,260.
    let k0 = 0x0706050403020100u64
    let k1 = 0x0f0e0d0c0b0a0908u64
    let mut buf: Vec<u8> = Vec.with_capacity(260usize)
    let mut bi = 0usize
    while bi < 260usize {
        buf.push((bi & 255usize).to_u8())
        bi += 1usize
    }
    let s = buf.as_slice()
    assert siphash24(k0, k1, s[0usize..0usize]) == 0x726fdb47dd0e0e31u64
    assert siphash24(k0, k1, s[0usize..1usize]) == 0x74f839c593dc67fdu64
    assert siphash24(k0, k1, s[0usize..7usize]) == 0xab0200f58b01d137u64
    assert siphash24(k0, k1, s[0usize..8usize]) == 0x93f5f5799a932462u64
    assert siphash24(k0, k1, s[0usize..9usize]) == 0x9e0082df0ba9e4b0u64
    assert siphash24(k0, k1, s[0usize..15usize]) == 0xa129ca6149be45e5u64
    assert siphash24(k0, k1, s[0usize..16usize]) == 0x3f2acc7f57c29bdbu64
    assert siphash24(k0, k1, s[0usize..17usize]) == 0x699ae9f52cbe4794u64
    assert siphash24(k0, k1, s[0usize..255usize]) == 0xa9c169fec74db21au64
    assert siphash24(k0, k1, s[0usize..256usize]) == 0x999d0526d2a7bfd7u64
    assert siphash24(k0, k1, s[0usize..257usize]) == 0x8a817b8d55b29748u64
    assert siphash24(k0, k1, s[0usize..260usize]) == 0x4029ad35f90022d5u64
    // Byte-by-byte streaming must match single-shot across 260 bytes.
    let mut h = SipHasher.new(k0, k1)
    let mut j = 0usize
    while j < 260usize {
        h.write_bytes(s[j..j + 1usize])
        j += 1usize
    }
    assert h.finish() == 0x4029ad35f90022d5u64

    // 2. Interner: empty, unicode, resize churn, clear + deterministic reset.
    let mut it = Interner.new()
    assert it.is_empty() && it.get("x") == None && it.resolve(Symbol { id: 0u32 }) == None
    let sym_e = it.intern("")
    let sym_u = it.intern("é🦀日本語")
    assert sym_e.id == 0u32 && sym_u.id == 1u32
    assert it.resolve(sym_e) == Some("")
    assert it.resolve(sym_u) == Some("é🦀日本語")
    let mut n = 0
    while n < 100 {
        let key = "item_{n}"
        let sy = it.intern(key.as_str())
        assert sy.id == (n + 2).to_u32()
        assert it.get(key.as_str()) == Some(sy)
        n += 1
    }
    assert it.len() == 102usize
    assert it.intern("é🦀日本語").id == 1u32
    it.clear()
    assert it.is_empty() && it.get("é🦀日本語") == None && it.resolve(sym_u) == None
    assert it.intern("reset").id == 0u32

    // 3. BitSet boundaries, empty ops, algebra, clear.
    let mut bs0 = BitSet.new()
    assert bs0.is_empty() && !bs0.clear_bit(0usize) && bs0.next_set_bit(0usize) == None
    assert bs0.next_set_bit(0xffffffffffffffffusize) == None
    assert bs0.set(63usize) && bs0.set(64usize) && bs0.set(127usize) && bs0.set(128usize) && bs0.set(255usize)
    assert bs0.len() == 5usize
    assert bs0.toggle(64usize) == false && !bs0.contains(64usize)
    assert bs0.toggle(64usize) == true && bs0.contains(64usize)
    let mut bs1 = BitSet.new()
    assert bs1.set(63usize) && bs1.set(255usize)
    assert bs1.is_subset(bs0) && !bs0.is_subset(bs1)
    assert bs0.intersection(bs1).to_vec().len() == 2usize
    assert bs0.difference(bs1).len() == 3usize
    assert bs0.symmetric_difference(bs1).len() == 3usize
    let tv = bs0.to_vec()
    assert tv[0usize] == 63usize && tv[1usize] == 64usize && tv[2usize] == 127usize && tv[3usize] == 128usize && tv[4usize] == 255usize
    bs0.clear()
    assert bs0.is_empty() && bs0.next_set_bit(0usize) == None && bs0.to_vec().len() == 0usize

    // 4. SlotMap stale/zero-gen/OOB/double-remove/ordering.
    let mut sm: SlotMap<i32> = slotmap_new()
    assert slotmap_get(sm, SlotKey { index: 0u32, gen: 0u32 }) == None
    assert !slotmap_set(mut sm, SlotKey { index: 0u32, gen: 1u32 }, 1)
    let sk0 = slotmap_insert(mut sm, 10)
    let sk1 = slotmap_insert(mut sm, 20)
    assert slotmap_remove(mut sm, sk0) == Some(10)
    assert slotmap_remove(mut sm, sk0) == None
    assert slotmap_len(sm) == 1usize
    assert !slotmap_set(mut sm, sk0, 99)
    assert slotmap_get(sm, SlotKey { index: sk0.index, gen: 0u32 }) == None
    assert slotmap_get(sm, SlotKey { index: 99u32, gen: 1u32 }) == None
    let sk2 = slotmap_insert(mut sm, 30)
    assert sk2.index == sk0.index && sk2.gen == sk0.gen + 1u32
    let skeys = slotmap_keys(sm)
    assert skeys.len() == 2usize && skeys[0usize].index == 0u32 && skeys[1usize].index == 1u32
    assert slotmap_get(sm, sk1) == Some(20)

    // 5. Ring cap=0, cap=1, cap=4 overwrite/FIFO model.
    let mut r0 = ring_with_capacity(0usize, 0)
    assert ring_is_empty(r0) && ring_is_full(r0) && ring_pop(mut r0) == None
    assert ring_try_push(mut r0, 5) == Err(5) && ring_push_overwrite(mut r0, 5) == Some(5)
    let mut r1 = ring_with_capacity(1usize, 0)
    assert ring_try_push(mut r1, 10).is_ok()
    assert ring_push_overwrite(mut r1, 20) == Some(10)
    assert ring_peek(r1) == Some(20) && ring_peek_back(r1) == Some(20)
    assert ring_pop(mut r1) == Some(20) && ring_is_empty(r1)
    let mut r4 = ring_with_capacity(4usize, 0)
    for i in 1..6 {
        let ev = ring_push_overwrite(mut r4, i)
        if i <= 4 { assert ev == None } else { assert ev == Some(1) }
    }
    assert ring_get(r4, 0usize) == Some(2) && ring_get(r4, 3usize) == Some(5) && ring_get(r4, 4usize) == None
    ring_clear(mut r4)
    assert ring_is_empty(r4) && ring_try_push(mut r4, 99).is_ok() && ring_peek(r4) == Some(99)

    // 6. SmallVec8 inline/spill/empty/clear/swap_remove.
    let mut sv = smallvec_new(0)
    assert smallvec_pop(mut sv) == None && smallvec_swap_remove(mut sv, 0usize) == None
    assert !smallvec_set(mut sv, 0usize, 1)
    for i in 0..8 { smallvec_push(mut sv, i) }
    assert !smallvec_is_spilled(sv) && smallvec_len(sv) == 8usize
    assert smallvec_set(mut sv, 7usize, 77) && !smallvec_set(mut sv, 8usize, 88)
    assert smallvec_swap_remove(mut sv, 8usize) == None
    smallvec_push(mut sv, 8)
    assert smallvec_is_spilled(sv) && smallvec_len(sv) == 9usize
    assert smallvec_swap_remove(mut sv, 0usize) == Some(0)
    assert smallvec_get(sv, 0usize) == Some(8)
    while smallvec_pop(mut sv).is_some() {}
    assert smallvec_len(sv) == 0usize && smallvec_is_spilled(sv)
    smallvec_push(mut sv, 42)
    smallvec_clear(mut sv)
    assert smallvec_len(sv) == 0usize && smallvec_to_vec(sv).len() == 0usize

    // 7. Built-in Map/Set deterministic order under deletion churn.
    let mut mp: Map<i32, i32> = Map.new()
    let mut k = 0
    while k < 100 {
        mp.insert(k, k * 10)
        k += 1
    }
    mp.insert(5, 555) // update preserves position
    k = 0
    while k < 100 {
        if k % 3 == 0 { let _ = mp.remove(k) }
        k += 3
    }
    let mks = mp.keys()
    assert mks.len() == 66usize
    assert mks[0usize] == 1 && mks[3usize] == 5
    assert mp.get(5) == Some(555)
    println("collections_ok")
}
"#;
    run_on_all_backends("collections", src);
}

#[test]
fn review_vec_str_utf8_iter_adversarial_vm_jit_native() {
    let src = r#"
use std.iter.{RangeIter, RepeatIter}
use std.rand.{Rng}

pub fn main() {
    // Empty & unicode Vec<String>.
    let mut vs: Vec<String> = Vec.new()
    vs.reverse()
    vs.truncate(0usize)
    vs.truncate(5usize)
    vs.dedup()
    assert vs.min().is_none() && vs.max().is_none()
    assert vs.chunks(2usize).len() == 0usize
    assert vs.windows(2usize).len() == 0usize
    assert vs.drain(0usize..0usize).len() == 0usize
    assert vs.drain(100usize..2usize).len() == 0usize
    vs.push(String.from(""))
    vs.push(String.from("é"))
    vs.push(String.from("é"))
    vs.push(String.from("日本語"))
    vs.push(String.from("🦀"))
    vs.push(String.from("é")) // non-adjacent duplicate must stay
    vs.dedup()
    assert vs.len() == 5usize
    assert vs[0usize].as_str() == "" && vs[4usize].as_str() == "é"
    vs.insert(0usize, String.from("head"))
    assert vs.len() == 6usize && vs[0usize].as_str() == "head"
    let d_rev = vs.drain((1usize..4usize).rev())
    assert d_rev.len() == 3usize && d_rev[0usize].as_str() == "日本語" && d_rev[2usize].as_str() == ""
    assert vs.len() == 3usize && vs[0usize].as_str() == "head" && vs[1usize].as_str() == "🦀" && vs[2usize].as_str() == "é"

    // Drain on Vec<i32> (contiguous + clipped + empty).
    let mut nums: Vec<i32> = Vec.new()
    for i in 0..8 { nums.push(i) }
    let drained = nums.drain(1usize..5usize)
    assert drained.len() == 4usize && drained[0usize] == 1 && drained[3usize] == 4
    assert nums.len() == 4usize && nums[0usize] == 0 && nums[3usize] == 7
    let clipped = nums.drain(3usize..10usize)
    assert clipped.len() == 1usize && clipped[0usize] == 7 && nums.len() == 3usize

    // UTF-8 validation boundaries.
    let empty_u8: [u8; 0] = []
    assert String.from_utf8(empty_u8.as_slice()).unwrap().len() == 0usize
    let nul_u8: [u8; 1] = [0u8]
    assert String.from_utf8(nul_u8.as_slice()).unwrap().len() == 1usize
    let valid_bounds: [u8; 21] = [
        0x7fu8,
        0xc2u8, 0x80u8,
        0xdfu8, 0xbfu8,
        0xe0u8, 0xa0u8, 0x80u8,
        0xedu8, 0x9fu8, 0xbfu8,
        0xeeu8, 0x80u8, 0x80u8,
        0xefu8, 0xbfu8, 0xbfu8,
        0xf0u8, 0x90u8, 0x80u8, 0x80u8,
    ]
    assert String.from_utf8(valid_bounds.as_slice()).is_ok()
    let max_cp: [u8; 4] = [0xf4u8, 0x8fu8, 0xbfu8, 0xbfu8]
    assert String.from_utf8(max_cp.as_slice()).is_ok()
    assert String.from_utf8([0x80u8].as_slice()).is_err()
    assert String.from_utf8([0xc0u8, 0xafu8].as_slice()).is_err()
    assert String.from_utf8([0xc1u8, 0xbfu8].as_slice()).is_err()
    assert String.from_utf8([0xe0u8, 0x80u8, 0xafu8].as_slice()).is_err()
    assert String.from_utf8([0xedu8, 0xa0u8, 0x80u8].as_slice()).is_err()
    assert String.from_utf8([0xedu8, 0xbfu8, 0xbfu8].as_slice()).is_err()
    assert String.from_utf8([0xf0u8, 0x80u8, 0x80u8, 0xafu8].as_slice()).is_err()
    assert String.from_utf8([0xf4u8, 0x90u8, 0x80u8, 0x80u8].as_slice()).is_err()
    assert String.from_utf8([0xf5u8, 0x80u8, 0x80u8, 0x80u8].as_slice()).is_err()
    assert String.from_utf8([0xc2u8].as_slice()).is_err()
    assert String.from_utf8([0xe2u8, 0x82u8].as_slice()).is_err()
    assert String.from_utf8([0xf0u8, 0x9fu8, 0xa6u8].as_slice()).is_err()
    assert String.from_utf8([0x61u8, 0xffu8, 0x62u8].as_slice()).is_err()

    // String comparisons (unsigned bytes), repeat(0), integer bounds.
    assert "".cmp("") == 0 && "".cmp("a") < 0 && "z".cmp("é") < 0
    assert "é🦀".repeat(0usize).len() == 0usize
    assert "".repeat(10000usize).len() == 0usize
    assert "é".to_uppercase().as_str() == "é" || "é".to_uppercase().as_str() == "É"
    assert (-9223372036854775808i64).to_string().as_str() == "-9223372036854775808"
    assert 9223372036854775807i64.to_string().as_str() == "9223372036854775807"
    assert 18446744073709551615u64.to_string().as_str() == "18446744073709551615"

    // RangeIter & RepeatIter edge cases.
    assert RangeIter.new(5i64, 5i64).count() == 0usize
    assert RangeIter.new(10i64, 2i64).rev().count() == 0usize
    let mut neg = RangeIter.with_step(10i64, 0i64, -3i64)
    assert neg.next() == Some(10i64) && neg.next() == Some(7i64) && neg.next() == Some(4i64) && neg.next() == Some(1i64) && neg.next() == None
    let mut srev = RangeIter.with_step(0i64, 10i64, 3i64).rev()
    assert srev.next() == Some(9i64) && srev.next() == Some(6i64) && srev.next() == Some(3i64) && srev.next() == Some(0i64) && srev.next() == None
    assert RepeatIter.new(1, 0usize).next() == None

    // Option/Result lazy evaluation & ErrorTrace truncation.
    let mut calls = 0
    let some_i: Option<i32> = Some(42)
    assert some_i.unwrap_or_else(|| { calls += 1; 99 }) == 42
    assert calls == 0
    let err_r: Result<i32, i32> = Err(9)
    match err_r.trace(0) {
        Ok(_) => { assert false }
        Err(t0) => {
            let t1 = t0.push_step(1)
            let t2 = t1.push_step(2)
            let t3 = t2.push_step(3)
            let t4 = t3.push_step(4)
            let t5 = t4.push_step(5)
            let t6 = t5.push_step(6)
            let t7 = t6.push_step(7)
            let t8 = t7.push_step(8)
            let t = t8.push_step(9)
            assert t.cause == 9 && t.depth == 8u32 && t.truncated
            assert t.steps[0] == Some(0) && t.steps[7] == Some(7)
        }
    }

    // std.rand seed(0) & full i32 span.
    let mut r = Rng.seed(0u32)
    assert r.next_u32() != 0u32
    assert r.range_i32(5, 5) == 5 && r.range_i32(10, 5) == 10
    let _ = r.range_i32(-2147483648, 2147483647)
    println("vec_str_ok")
}
"#;
    run_on_all_backends("vec_str", src);
}

#[test]
fn review_vec_chunks_usize_max_does_not_wrap() {
    let src = r#"
pub fn main() {
    let mut v: Vec<i32> = Vec.new()
    v.push(1)
    v.push(2)
    let cs = v.chunks(0xffffffffffffffffusize)
    assert cs.len() == 1usize && cs[0usize].len() == 2usize
    println("chunks_ok")
}
"#;
    run_on_all_backends("chunks_max", src);
}

#[test]
fn review_vec_and_iter_traps_on_invalid_args() {
    run_expect_trap_all_backends(
        "chunks_zero",
        "pub fn main() { let v: Vec<i32> = Vec.new(); let _ = v.chunks(0usize) }",
    );
    run_expect_trap_all_backends(
        "windows_zero",
        "pub fn main() { let v: Vec<i32> = Vec.new(); let _ = v.windows(0usize) }",
    );
    run_expect_trap_all_backends(
        "insert_oob",
        "pub fn main() { let mut v: Vec<i32> = Vec.new(); v.insert(1usize, 5) }",
    );
    run_expect_trap_all_backends(
        "range_step_zero",
        "use std.iter.{RangeIter}\npub fn main() { let _ = RangeIter.with_step(0i64, 10i64, 0i64) }",
    );
}

#[test]
fn review_path_posix_and_non_unicode_vm_jit_native() {
    let src = r#"
use std.path.{OsPath, PathFlavor, PathError}

pub fn main() {
    let raw: [u8; 7] = [97u8, 0xffu8, 0xfeu8, 0x80u8, 0xc0u8, 0xafu8, 98u8]
    let p = OsPath.from_bytes(raw.as_slice())
    assert p.as_bytes().len() == 7usize
    assert p.to_str().is_err()
    let lossy = p.to_string_lossy()
    assert lossy.as_bytes()[0usize] == 97u8 && lossy.as_bytes()[lossy.len() - 1usize] == 98u8

    let root = OsPath.from_str("/srv/data")
    assert root.join_checked("".as_bytes(), PathFlavor.Posix).unwrap().to_str().unwrap().as_str() == "/srv/data"
    assert root.join_checked(".".as_bytes(), PathFlavor.Posix).unwrap().to_str().unwrap().as_str() == "/srv/data"
    assert root.join_checked("a/./b/../c".as_bytes(), PathFlavor.Posix).unwrap().to_str().unwrap().as_str() == "/srv/data/a/c"
    assert root.join_checked("../a".as_bytes(), PathFlavor.Posix) == Err(PathError.EscapesRoot)
    assert root.join_checked("a/../../b".as_bytes(), PathFlavor.Posix) == Err(PathError.EscapesRoot)
    assert root.join_checked("/abs".as_bytes(), PathFlavor.Posix) == Err(PathError.AbsoluteOverride)
    assert root.join_checked("a\0b".as_bytes(), PathFlavor.Posix) == Err(PathError.ContainsNul)

    assert OsPath.from_str(".bashrc").extension(PathFlavor.Posix).is_none()
    assert OsPath.from_str(".foo.txt").extension(PathFlavor.Posix).unwrap().to_str().unwrap().as_str() == "txt"
    assert OsPath.from_str("dir.v1/file").extension(PathFlavor.Posix).is_none()
    assert OsPath.from_str("..foo").extension(PathFlavor.Posix).unwrap().to_str().unwrap().as_str() == "foo"
    assert OsPath.from_str("/").parent(PathFlavor.Posix).is_none()
    assert OsPath.from_str("/foo").parent(PathFlavor.Posix).unwrap().to_str().unwrap().as_str() == "/"
    println("path_posix_ok")
}
"#;
    run_on_all_backends("path_posix", src);
}

#[test]
fn review_path_windows_security_and_unc_vm_jit_native() {
    let src = r#"
use std.path.{OsPath, PathFlavor, PathError}

pub fn main() {
    let root = OsPath.from_str("C:\\app")
    assert root.join_checked("D:\\evil".as_bytes(), PathFlavor.Windows).is_err()
    assert root.join_checked("\\\\server\\share\\x".as_bytes(), PathFlavor.Windows).is_err()
    // Root-relative and drive-relative Windows paths must NOT join under root.
    assert root.join_checked("\\Windows\\System32".as_bytes(), PathFlavor.Windows).is_err()
    assert root.join_checked("/etc/passwd".as_bytes(), PathFlavor.Windows).is_err()
    assert root.join_checked("C:..\\secret".as_bytes(), PathFlavor.Windows).is_err()
    assert root.join_checked("C:secret".as_bytes(), PathFlavor.Windows).is_err()
    // Windows root parent & UNC normalize preservation.
    let p1 = OsPath.from_str("C:\\file.txt").parent(PathFlavor.Windows).unwrap().to_str().unwrap()
    assert p1.as_str() == "C:\\"
    assert OsPath.from_str("C:\\").parent(PathFlavor.Windows).is_none()
    let unc = OsPath.from_str("\\\\server\\share\\a\\..\\b").normalize(PathFlavor.Windows).to_str().unwrap()
    assert unc.as_str() == "\\\\server\\share\\b"
    assert OsPath.from_str("\\\\server\\share\\file.txt").parent(PathFlavor.Windows).unwrap().to_str().unwrap().as_str() == "\\\\server\\share\\"
    assert OsPath.from_str("\\\\server\\share\\").parent(PathFlavor.Windows).is_none()
    println("path_win_ok")
}
"#;
    run_on_all_backends("path_windows", src);
}

#[test]
fn review_time_cli_term_adversarial_vm_jit_native() {
    let src = r#"
use std.time.{CivilDate, CivilTime, DateTime, TzOffset, Weekday, MonotonicInstant, TimeError, days_from_civil, civil_from_days, weekday, parse_rfc3339, fmt_rfc3339, validate_date}
use std.cli.{CliSpec, OptKind, Shell, CliError}
use std.term.{AnsiColor, TermStyle, KeyEvent, should_color, style_text, strip_ansi, parse_key_event}

pub fn main() {
    // 1. Time Python-verified vectors & error paths.
    assert days_from_civil(CivilDate { year: 1969i64, month: 12u32, day: 31u32 }) == -1i64
    assert days_from_civil(CivilDate { year: 1i64, month: 1u32, day: 1u32 }) == -719162i64
    assert weekday(CivilDate { year: 1969i64, month: 12u32, day: 31u32 }) == Weekday.Wed
    assert weekday(CivilDate { year: 1970i64, month: 1u32, day: 1u32 }) == Weekday.Thu
    assert weekday(CivilDate { year: 2000i64, month: 2u32, day: 29u32 }) == Weekday.Tue
    assert weekday(CivilDate { year: 2026i64, month: 12u32, day: 30u32 }) == Weekday.Wed
    assert civil_from_days(-719162i64).year == 1i64
    assert validate_date(CivilDate { year: 1900i64, month: 2u32, day: 29u32 }) == Err(TimeError.InvalidDate)
    assert validate_date(CivilDate { year: 2024i64, month: 2u32, day: 29u32 }).is_ok()
    assert parse_rfc3339("2026-12-30T10:15:30Zextra").is_err()
    assert parse_rfc3339("2026-12-30T10:15:30+24:00") == Err(TimeError.InvalidOffset)
    assert parse_rfc3339("2026-12-30T10:15:30-00:60") == Err(TimeError.InvalidOffset)
    let mut tiny = [0u8; 19]
    let dt = DateTime {
        date: CivilDate { year: 2026i64, month: 12u32, day: 30u32 },
        time: CivilTime { hour: 10u32, minute: 15u32, second: 30u32, nanos: 0u32 },
        offset: TzOffset { minutes: 0i32 },
    }
    assert fmt_rfc3339(dt, mut tiny.as_mut_slice()) == Err(TimeError.BufferTooSmall)
    let t_max = MonotonicInstant.from_ns(0xffffffffffffffffu64)
    assert t_max.checked_add_ns(1u64) == Err(TimeError.Overflow)
    assert MonotonicInstant.from_ns(10u64).elapsed_since(MonotonicInstant.from_ns(20u64)) == 0u64

    // 2. CLI edge cases.
    let mut spec = CliSpec.new("demo", "Help")
    spec.add_flag("verbose", "v", "It's verbose")
    spec.add_option("count", "c", "N", "Signed count", "", OptKind.Int, true)
    spec.add_option("port", "p", "P", "Port", "8080", OptKind.UInt, false)
    spec.add_option("tag", "t", "T", "Tag", "", OptKind.Str, false)
    let empty: [str; 0] = []
    assert spec.parse(empty).is_err() // missing required count
    let ok_args = ["--verbose", "--no-verbose", "--count", "-5", "--tag=a=b=c", "-", "--", "--help"]
    let Ok(parsed) = spec.parse(ok_args) else { assert false; return }
    assert !parsed.flag("verbose")
    assert parsed.get_i64("count") == Ok(Some(-5i64))
    assert parsed.get_u64("port") == Ok(Some(8080u64))
    assert parsed.get_str("tag").unwrap().as_str() == "a=b=c"
    assert parsed.positionals.len() == 2usize && parsed.positionals[0usize].as_str() == "-" && parsed.positionals[1usize].as_str() == "--help"
    assert spec.parse(["--count", "1", "--verbose=maybe"]).is_err()
    assert spec.parse(["--count", "1", "--port=-1"]).is_err()
    assert spec.parse(["--count", "1", "-vp"]).is_err()
    assert spec.parse(["--count", "1", "--port"]).is_err()
    let fish = spec.render_completion(Shell.Fish)
    assert fish.contains("'It'\\''s verbose'")

    // 3. Term edge cases.
    assert should_color(Some(""), Some("xterm-256color"), true)
    assert !should_color(Some("1"), Some("xterm-256color"), true)
    assert !should_color(None, Some("dumb"), true)
    assert !should_color(None, Some("xterm-256color"), false)
    let mut st = TermStyle.fg(AnsiColor.Rgb(10u8, 20u8, 30u8))
    st.bg = AnsiColor.Ansi256(200u8)
    st.bold = true
    st.underline = true
    assert strip_ansi(style_text("é🦀ok", st, true).as_str()).as_str() == "é🦀ok"
    assert strip_ansi("\x1b[31").len() == 0usize
    let empty_key: [u8; 0] = []
    assert parse_key_event(empty_key.as_slice()) == (KeyEvent.Incomplete, 0usize)
    assert parse_key_event([27u8].as_slice()) == (KeyEvent.Escape, 1usize)
    assert parse_key_event([27u8, 91u8].as_slice()) == (KeyEvent.Incomplete, 0usize)
    assert parse_key_event([27u8, 91u8, 51u8].as_slice()) == (KeyEvent.Incomplete, 0usize)
    assert parse_key_event([27u8, 91u8, 51u8, 126u8].as_slice()) == (KeyEvent.Delete, 4usize)
    println("tct_ok")
}
"#;
    run_on_all_backends("time_cli_term", src);
}

#[test]
fn review_cli_bash_hyphen_and_term_csi_framing() {
    let src = r#"
use std.cli.{CliSpec, Shell}
use std.term.{KeyEvent, parse_key_event}

pub fn main() {
    // Bash completion function names with hyphens (valid in bash 3.2/5.3) and Zsh escaping/short flags.
    let mut spec = CliSpec.new("my-tool", "Hyphenated command")
    spec.add_flag("verbose", "v", "It's [verbose]")
    let bash = spec.render_completion(Shell.Bash)
    assert bash.contains("complete -F _my-tool_complete my-tool")
    let zsh = spec.render_completion(Shell.Zsh)
    assert zsh.contains("(-v --verbose)") && zsh.contains("\\[verbose\\]")

    // Multi-byte CSI sequences must be consumed completely (no leftover '~' or ';5A' as Char events).
    let pgup: [u8; 4] = [27u8, 91u8, 53u8, 126u8]
    let (_, consumed_pgup) = parse_key_event(pgup.as_slice())
    assert consumed_pgup == 4usize
    let ctrl_up: [u8; 6] = [27u8, 91u8, 49u8, 59u8, 53u8, 65u8]
    let (_, consumed_ctrl_up) = parse_key_event(ctrl_up.as_slice())
    assert consumed_ctrl_up == 6usize
    let trunc_csi: [u8; 5] = [27u8, 91u8, 49u8, 59u8, 53u8]
    assert parse_key_event(trunc_csi.as_slice()) == (KeyEvent.Incomplete, 0usize)
    println("cli_term_framing_ok")
}
"#;
    run_on_all_backends("cli_term_framing", src);
}

#[test]
fn review_compress_interop_and_large_window_vm_jit_native() {
    let src = r#"
use std.compress.{crc32, adler32, zlib_compress, zlib_decompress, gzip_compress, gzip_decompress, deflate_decompress, CompressError}

pub fn main() {
    let empty: [u8; 0] = []
    assert crc32(empty.as_slice()) == 0u32
    assert adler32(empty.as_slice()) == 1u32
    assert zlib_decompress(zlib_compress(empty.as_slice()).as_slice()).unwrap().len() == 0usize
    assert gzip_decompress(gzip_compress(empty.as_slice()).as_slice()).unwrap().len() == 0usize

    // Python zlib.compress(b"") and stored block level=0.
    let z_empty: [u8; 8] = [120u8, 156u8, 3u8, 0u8, 0u8, 0u8, 0u8, 1u8]
    assert zlib_decompress(z_empty.as_slice()).unwrap().len() == 0usize
    let z_stored: [u8; 35] = [120u8, 1u8, 1u8, 24u8, 0u8, 231u8, 255u8, 104u8, 101u8, 108u8, 108u8, 111u8, 32u8, 119u8, 111u8, 114u8, 108u8, 100u8, 32u8, 115u8, 116u8, 111u8, 114u8, 101u8, 100u8, 32u8, 98u8, 108u8, 111u8, 99u8, 107u8, 115u8, 216u8, 9u8, 57u8]
    let st = zlib_decompress(z_stored.as_slice()).unwrap()
    assert st.len() == 24usize && st[0usize] == 104u8 && st[23usize] == 107u8

    // Python gzip with FHCRC | FEXTRA | FNAME | FCOMMENT.
    let gz_ok: [u8; 61] = [31u8, 139u8, 8u8, 30u8, 0u8, 0u8, 0u8, 0u8, 0u8, 255u8, 3u8, 0u8, 88u8, 89u8, 90u8, 110u8, 111u8, 116u8, 101u8, 46u8, 116u8, 120u8, 116u8, 0u8, 99u8, 111u8, 109u8, 109u8, 101u8, 110u8, 116u8, 0u8, 241u8, 37u8, 203u8, 72u8, 205u8, 201u8, 201u8, 87u8, 72u8, 175u8, 202u8, 44u8, 80u8, 72u8, 203u8, 73u8, 76u8, 47u8, 86u8, 4u8, 0u8, 150u8, 151u8, 236u8, 128u8, 17u8, 0u8, 0u8, 0u8]
    let go = gzip_decompress(gz_ok.as_slice()).unwrap()
    assert go.len() == 17usize && go[0usize] == 104u8 && go[16usize] == 33u8

    // Overlapping LZ77 dist=1 ("a"*1000) and dist=3 ("abc"*500), plus 40 KB (> 32 KiB window).
    let mut run_a: Vec<u8> = Vec.with_capacity(1000usize)
    for _ in 0..1000 { run_a.push(97u8) }
    let za = zlib_compress(run_a.as_slice())
    assert za.len() < 40usize
    let ua = zlib_decompress(za.as_slice()).unwrap()
    assert ua.len() == 1000usize && ua[0usize] == 97u8 && ua[999usize] == 97u8

    let mut big: Vec<u8> = Vec.with_capacity(40000usize)
    let mut seed = 42u32
    let mut i = 0usize
    while i < 40000usize {
        if i % 100usize < 60usize {
            big.push((i % 26usize + 65usize).to_u8())
        } else {
            seed = seed.wrapping_mul(1664525u32).wrapping_add(1013904223u32)
            big.push((seed >> 24u32).to_u8())
        }
        i += 1usize
    }
    let gb = gzip_compress(big.as_slice())
    let ub = gzip_decompress(gb.as_slice()).unwrap()
    assert ub.len() == big.len()
    assert crc32(ub.as_slice()) == crc32(big.as_slice())

    // FDICT set -> UnsupportedMethod; bad Adler -> ChecksumMismatch.
    let fdict: [u8; 6] = [0x78u8, 0xbbu8, 3u8, 0u8, 0u8, 1u8]
    assert zlib_decompress(fdict.as_slice()) == Err(CompressError.UnsupportedMethod)
    let mut bad_adler = z_empty
    bad_adler[7] = 2u8
    assert zlib_decompress(bad_adler.as_slice()) == Err(CompressError.ChecksumMismatch)
    println("compress_interop_ok")
}
"#;
    run_on_all_backends("compress_interop", src);
}

#[test]
fn review_compress_strict_rfc_rejections() {
    let src = r#"
use std.compress.{deflate_decompress, gzip_decompress, zlib_decompress}

pub fn main() {
    // 1. Dynamic Huffman bit-length repeat overflowing hlit + hdist (rejected by Python zlib).
    let bad_repeat: [u8; 13] = [5u8, 192u8, 33u8, 9u8, 0u8, 0u8, 0u8, 0u8, 160u8, 255u8, 175u8, 237u8, 0u8]
    assert deflate_decompress(bad_repeat.as_slice()).is_err()

    // 2. Gzip with corrupted FHCRC header checksum.
    let gz_bad_fhcrc: [u8; 61] = [31u8, 139u8, 8u8, 30u8, 0u8, 0u8, 0u8, 0u8, 0u8, 255u8, 3u8, 0u8, 88u8, 89u8, 90u8, 110u8, 111u8, 116u8, 101u8, 46u8, 116u8, 120u8, 116u8, 0u8, 99u8, 111u8, 109u8, 109u8, 101u8, 110u8, 116u8, 0u8, 197u8, 55u8, 203u8, 72u8, 205u8, 201u8, 201u8, 87u8, 72u8, 175u8, 202u8, 44u8, 80u8, 72u8, 203u8, 73u8, 76u8, 47u8, 86u8, 4u8, 0u8, 150u8, 151u8, 236u8, 128u8, 17u8, 0u8, 0u8, 0u8]
    assert gzip_decompress(gz_bad_fhcrc.as_slice()).is_err()

    // 3. Zlib with trailing garbage between DEFLATE end and Adler-32 trailer.
    let z_trail: [u8; 15] = [120u8, 156u8, 75u8, 76u8, 74u8, 6u8, 0u8, 222u8, 173u8, 190u8, 239u8, 2u8, 77u8, 1u8, 39u8]
    assert zlib_decompress(z_trail.as_slice()).is_err()
    println("compress_strict_ok")
}
"#;
    run_on_all_backends("compress_strict", src);
}
