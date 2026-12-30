//! Failing-first proofs and passing controls for L03 (recursive structures,
//! Box projection/replacement, iterative deep destruction, struct/tuple/Id keys
//! in Map/Set, Weak<T>, generational arenas/graphs, and region-view escape).

use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static FIXTURE_SEQ: AtomicUsize = AtomicUsize::new(0);

fn slime_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_slime"))
}

fn fixture_file(name: &str, src: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_l03_{}_{}_{}",
        name,
        std::process::id(),
        seq
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create fixture directory");
    let file = dir.join("main.slime");
    std::fs::write(&file, src).expect("write test fixture");
    (dir, file)
}

fn run_backends(name: &str, src: &str, backends: &[&str], expected_stdout: &str) {
    let (dir, file) = fixture_file(name, src);
    let chk = Command::new(slime_bin())
        .args(["check"])
        .arg(&file)
        .output()
        .expect("run slime check");
    assert!(
        chk.status.success(),
        "{name}: slime check failed:\n{}",
        String::from_utf8_lossy(&chk.stderr)
    );
    for backend in backends {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&file)
            .args(["--backend", backend])
            .output()
            .expect("run slime run");
        assert!(
            out.status.success(),
            "{name} [{backend}] failed (status {:?}):\nstdout: {}\nstderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(stdout, expected_stdout, "{name} [{backend}] stdout mismatch");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn assert_check_fails_with(name: &str, src: &str, expected_code: &str) {
    let (dir, file) = fixture_file(name, src);
    let chk = Command::new(slime_bin())
        .args(["check"])
        .arg(&file)
        .output()
        .expect("run slime check");
    let stderr = String::from_utf8_lossy(&chk.stderr);
    let stdout = String::from_utf8_lossy(&chk.stdout);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        !chk.status.success() && (stderr.contains(expected_code) || stdout.contains(expected_code)),
        "{name}: expected check failure containing {expected_code}, status={:?}\nstdout: {stdout}\nstderr: {stderr}",
        chk.status
    );
}

// --- Passing controls (baseline ee3fffaf) ---

#[test]
fn control_direct_unboxed_cycle_rejected_e0408() {
    let src = r#"
struct Bad {
    next: Bad,
}
pub fn main() {}
"#;
    assert_check_fails_with("ctrl_e0408", src, "E0408");
}

#[test]
fn control_shared_interior_mutability_rejected_e0330() {
    let src = r#"
struct CellWrap {
    inner: Lock<i32>,
}
pub fn main() {
    let _s = Shared.new(CellWrap { inner: Lock.new(1) })
}
"#;
    assert_check_fails_with("ctrl_e0330", src, "E0330");
}

#[test]
fn control_table_stale_and_wrong_table_rejected_safely() {
    let src = r#"
@copy struct Node { val: i32 }
pub fn main() {
    let mut a: table<Node> = table.new()
    let mut b: table<Node> = table.new()
    let id = a.insert(Node { val: 7 })
    match a.get(id) {
        Some(n) => assert n.val == 7
        None => assert false
    }
    match b.get(id) {
        Some(_) => assert false
        None => assert true
    }
    let _ = a.remove(id)
    match a.get(id) {
        Some(_) => assert false
        None => assert true
    }
    let id2 = a.insert(Node { val: 99 })
    match a.get(id) {
        Some(_) => assert false
        None => assert true
    }
    match a.get(id2) {
        Some(n) => assert n.val == 99
        None => assert false
    }
    println("ok")
}
"#;
    run_backends("ctrl_stale_wrong", src, &["vm", "jit", "native"], "ok\n");
}

#[test]
fn control_map_string_and_int_keys() {
    let src = r#"
pub fn main() {
    let mut m: Map<String, i32> = Map.new()
    m.insert(String.from("alpha"), 10)
    m.insert(String.from("beta"), 20)
    let mut n: Map<i32, i32> = Map.new()
    n.insert(3, 30)
    match (m.get("beta"), n.get(3)) {
        (Some(a), Some(b)) => println(a + b),
        _ => println(-1),
    }
}
"#;
    run_backends("ctrl_map_basic", src, &["vm", "jit", "native"], "50\n");
}

#[test]
fn control_non_hashable_struct_key_with_float_rejected_e0301() {
    let src = r#"
@copy
struct BadKey { x: f32, y: i32 }
pub fn main() {
    let mut m: Map<BadKey, i32> = Map.new()
    m.insert(BadKey { x: 1.0, y: 2 }, 3)
}
"#;
    assert_check_fails_with("ctrl_float_key", src, "E0301");
}

// --- Failing proofs (Phase A: disjoint scope) ---

#[test]
fn map_and_set_copy_struct_and_tuple_keys_on_all_backends() {
    let src = r#"
@copy
struct Coord {
    x: i32,
    y: i32,
}

pub fn main() {
    let mut m: Map<Coord, i32> = Map.new()
    for i in 0..40 {
        m.insert(Coord { x: i, y: i * 2 }, i * 10)
    }
    // Overwrite existing key and check order + length stability.
    m.insert(Coord { x: 5, y: 10 }, 555)
    assert m.len() == 40usize
    assert m.get(Coord { x: 5, y: 10 }) == Some(555)
    assert m.get(Coord { x: 39, y: 78 }) == Some(390)
    assert m.get(Coord { x: 5, y: 11 }) == None
    assert m.remove(Coord { x: 10, y: 20 }) == Some(100)
    assert !m.contains_key(Coord { x: 10, y: 20 })
    assert m.len() == 39usize

    let mut s: Set<Coord> = Set.new()
    assert s.insert(Coord { x: 1, y: 2 })
    assert !s.insert(Coord { x: 1, y: 2 })
    assert s.insert(Coord { x: 2, y: 1 })
    assert s.contains(Coord { x: 2, y: 1 })
    assert s.remove(Coord { x: 1, y: 2 })
    assert !s.contains(Coord { x: 1, y: 2 })
    assert s.len() == 1usize

    let mut tm: Map<(i32, i32), i32> = Map.new()
    tm.insert((7, 9), 79)
    tm.insert((9, 7), 97)
    assert tm.get((7, 9)) == Some(79)
    assert tm.get((9, 7)) == Some(97)
    assert tm.get((7, 7)) == None

    println("ok")
}
"#;
    run_backends("struct_tuple_keys", src, &["vm", "jit", "native"], "ok\n");
}

#[test]
fn map_nested_and_string_field_struct_keys_on_all_backends() {
    let src = r#"
@copy
struct Pair {
    a: u16,
    b: bool,
}

@copy
enum Tag {
    A,
    B(i32),
}

struct RouteKey {
    pair: Pair,
    tag: Tag,
    path: String,
}

pub fn main() {
    let mut m: Map<RouteKey, i32> = Map.new()
    m.insert(RouteKey { pair: Pair { a: 1u16, b: true }, tag: Tag.B(4), path: String.from("/home") }, 1)
    m.insert(RouteKey { pair: Pair { a: 1u16, b: false }, tag: Tag.B(4), path: String.from("/home") }, 2)
    m.insert(RouteKey { pair: Pair { a: 1u16, b: true }, tag: Tag.A, path: String.from("/home") }, 3)
    m.insert(RouteKey { pair: Pair { a: 1u16, b: true }, tag: Tag.B(4), path: String.from("/about") }, 4)
    assert m.len() == 4usize
    assert m.get(RouteKey { pair: Pair { a: 1u16, b: true }, tag: Tag.B(4), path: String.from("/home") }) == Some(1)
    assert m.get(RouteKey { pair: Pair { a: 1u16, b: false }, tag: Tag.B(4), path: String.from("/home") }) == Some(2)
    assert m.get(RouteKey { pair: Pair { a: 1u16, b: true }, tag: Tag.A, path: String.from("/home") }) == Some(3)
    assert m.get(RouteKey { pair: Pair { a: 1u16, b: true }, tag: Tag.B(4), path: String.from("/about") }) == Some(4)
    m.insert(RouteKey { pair: Pair { a: 1u16, b: true }, tag: Tag.B(4), path: String.from("/home") }, 99)
    assert m.len() == 4usize
    assert m.get(RouteKey { pair: Pair { a: 1u16, b: true }, tag: Tag.B(4), path: String.from("/home") }) == Some(99)
    println("ok")
}
"#;
    run_backends("nested_string_struct_keys", src, &["vm", "jit", "native"], "ok\n");
}

#[test]
fn map_scalar_narrow_and_char_keys_on_all_backends() {
    let src = r#"
pub fn main() {
    let mut mc: Map<char, i32> = Map.new()
    mc.insert('a', 1)
    mc.insert('z', 26)
    assert mc.get('a') == Some(1)
    assert mc.get('z') == Some(26)

    let mut mu: Map<u8, i32> = Map.new()
    mu.insert(255u8, 7)
    assert mu.get(255u8) == Some(7)

    let mut mi: Map<i16, i32> = Map.new()
    mi.insert(-12i16, 42)
    assert mi.get(-12i16) == Some(42)

    println("ok")
}
"#;
    run_backends("narrow_char_keys", src, &["vm", "jit", "native"], "ok\n");
}

#[test]
fn deep_box_chain_drop_200k_native_and_jit() {
    let src = r#"
enum List {
    Nil,
    Cons(i32, Box<List>),
}

fn build_and_drop(n: i32, early: bool) -> i32 {
    let mut head: List = List.Nil
    let mut i = 0
    while i < n {
        head = List.Cons(i, Box.new(head))
        i += 1
    }
    if early {
        return 11
    }
    22
}

pub fn main() {
    println(build_and_drop(200000, false))
    println(build_and_drop(200000, true))
}
"#;
    run_backends("deep_box_drop_200k", src, &["vm", "jit", "native"], "22\n11\n");
}

#[test]
fn map_non_copy_struct_key_entry_iter_index_remove_and_length_prefix() {
    let src = r#"
struct StrPair {
    a: String,
    b: String,
}

enum KeyKind {
    Empty,
    Named(String),
    Num(i32),
}

pub fn main() {
    let mut pm: Map<StrPair, i32> = Map.new()
    pm.insert(StrPair { a: String.from("ab"), b: String.from("c") }, 1)
    pm.insert(StrPair { a: String.from("a"), b: String.from("bc") }, 2)
    assert pm.len() == 2usize
    assert pm.get(StrPair { a: String.from("ab"), b: String.from("c") }) == Some(1)
    assert pm.get(StrPair { a: String.from("a"), b: String.from("bc") }) == Some(2)
    let slot = pm.entry(StrPair { a: String.from("ab"), b: String.from("c") }).or_insert(99)
    slot += 10
    assert pm.get(StrPair { a: String.from("ab"), b: String.from("c") }) == Some(11)
    let _ = pm.entry(StrPair { a: String.from("x"), b: String.from("yz") }).or_insert(77)
    assert pm.get(StrPair { a: String.from("x"), b: String.from("yz") }) == Some(77)
    assert pm.len() == 3usize
    assert pm.remove(StrPair { a: String.from("a"), b: String.from("bc") }) == Some(2)
    assert pm.len() == 2usize
    let mut sum = 0
    for k, v in pm {
        sum += v + k.a.len().to_i32()
    }
    assert sum == 11 + 2 + 77 + 1

    let mut ms: Map<StrPair, String> = Map.new()
    ms.insert(StrPair { a: String.from("k"), b: String.from("1") }, String.from("one"))
    ms.insert(StrPair { a: String.from("k"), b: String.from("2") }, String.from("two"))
    assert ms.len() == 2usize
    match ms.remove(StrPair { a: String.from("k"), b: String.from("1") }) {
        Some(v) => assert v == "one"
        None => assert false
    }
    assert ms.len() == 1usize

    let mut sm: Set<KeyKind> = Set.new()
    assert sm.insert(KeyKind.Empty)
    assert !sm.insert(KeyKind.Empty)
    assert sm.insert(KeyKind.Named(String.from("hi")))
    assert sm.insert(KeyKind.Num(4))
    assert sm.contains(KeyKind.Named(String.from("hi")))
    assert sm.remove(KeyKind.Num(4))
    assert !sm.contains(KeyKind.Num(4))
    assert sm.len() == 2usize

    let mut am: Map<[i32; 3], i32> = Map.new()
    am.insert([1, 2, 3], 123)
    am.insert([3, 2, 1], 321)
    assert am.get([1, 2, 3]) == Some(123)
    assert am.get([3, 2, 1]) == Some(321)

    let mut om: Map<Option<i32>, i32> = Map.new()
    om.insert(None, 0)
    om.insert(Some(5), 50)
    assert om.get(None) == Some(0)
    assert om.get(Some(5)) == Some(50)

    println("ok")
}
"#;
    run_backends("map_non_copy_full", src, &["vm", "jit", "native"], "ok\n");
}

#[test]
fn map_rejects_unhashable_nested_types_e0301() {
    let cases = [
        ("lock_field", "struct K { x: Lock<i32> }\npub fn main() { let mut m: Map<K, i32> = Map.new(); m.insert(K { x: Lock.new(1) }, 2) }"),
        ("vec_field", "struct K { xs: Vec<i32> }\npub fn main() { let mut m: Map<K, i32> = Map.new(); m.insert(K { xs: Vec.new() }, 2) }"),
        ("enum_float", "@copy enum K { A, B(f64) }\npub fn main() { let mut m: Map<K, i32> = Map.new(); m.insert(K.B(1.0f64), 2) }"),
        ("box_key", "pub fn main() { let mut m: Map<Box<i32>, i32> = Map.new(); m.insert(Box.new(1), 2) }"),
        ("shared_key", "pub fn main() { let mut m: Map<Shared<i32>, i32> = Map.new(); m.insert(Shared.new(1), 2) }"),
        ("view_struct", "view struct K { s: str }\npub fn main() { let mut m: Map<K, i32> = Map.new(); m.insert(K { s: \"a\" }, 2) }"),
    ];
    for (name, src) in cases {
        assert_check_fails_with(name, src, "E0301");
    }
}

#[test]
fn deep_mutual_recursion_and_vec_tree_drop_native_and_jit() {
    let mutual_src = r#"
struct NodeA {
    v: i32,
    b: Option<Box<NodeB>>,
}

struct NodeB {
    v: i32,
    a: Option<Box<NodeA>>,
}

fn build_mutual(n: i32, early: bool) -> i32 {
    let mut head: Option<Box<NodeA>> = None
    let mut i = 0
    while i < n {
        let b = NodeB { v: i, a: head }
        head = Some(Box.new(NodeA { v: i, b: Some(Box.new(b)) }))
        i += 1
    }
    if early {
        return 33
    }
    44
}

pub fn main() {
    println(build_mutual(100000, false))
    println(build_mutual(100000, true))
}
"#;
    run_backends("deep_mutual_drop", mutual_src, &["vm", "jit", "native"], "44\n33\n");

    let vec_tree_src = r#"
struct VNode {
    v: i32,
    kids: Vec<VNode>,
}

fn build_vec_chain(n: i32) -> i32 {
    let mut cur = VNode { v: 0, kids: Vec.new() }
    let mut i = 1
    while i < n {
        let mut kids: Vec<VNode> = Vec.new()
        kids.push(cur)
        cur = VNode { v: i, kids }
        i += 1
    }
    cur.v
}

pub fn main() {
    println(build_vec_chain(100000))
}
"#;
    run_backends("deep_vec_tree_drop", vec_tree_src, &["vm", "jit", "native"], "99999\n");
}

#[test]
fn native_recursive_drop_uses_iterative_scc_worklist_ir() {
    let src = r#"
enum List {
    Nil,
    Cons(i32, Box<List>),
}
pub fn main() {
    let mut head: List = List.Nil
    for i in 0..5 {
        head = List.Cons(i, Box.new(head))
    }
    println(1)
}
"#;
    let (dir, file) = fixture_file("ir_scc_drop", src);
    let out_dir = dir.join("out");
    let out = Command::new(slime_bin())
        .args(["build", "--target", "native", "--emit-llvm"])
        .arg(&file)
        .args(["--out"])
        .arg(&out_dir)
        .output()
        .expect("build --emit-llvm");
    let mut ir = String::new();
    if let Ok(entries) = std::fs::read_dir(&out_dir) {
        for e in entries.flatten() {
            if e.path().extension().and_then(|s| s.to_str()) == Some("ll") {
                ir.push_str(&std::fs::read_to_string(e.path()).unwrap_or_default());
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "build --emit-llvm failed: {}", String::from_utf8_lossy(&out.stderr));
    assert!(ir.contains("@__slime_drop_drain_scc_"), "missing iterative SCC drain helper in IR");
    assert!(ir.contains("@__slime_drop_wl_push"), "missing heap worklist push helper in IR");
}

#[test]
fn table_pair_mut_rejects_aliased_ids_on_all_backends() {
    let src = r#"
@copy struct Node { val: i32 }
pub fn main() {
    let mut t: table<Node> = table.new()
    let a = t.insert(Node { val: 1 })
    let _ = t.pair_mut(a, a, |mut x, mut y| { x.val += y.val })
}
"#;
    let (dir, file) = fixture_file("pair_mut_alias", src);
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&file)
            .args(["--backend", backend])
            .output()
            .expect("run pair_mut alias");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && (stderr.contains("AliasedPairMut") || stderr.contains("aliased") || stderr.contains("trap")),
            "pair_mut_alias [{backend}] expected AliasedPairMut trap, status={:?}, stderr={stderr}",
            out.status
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// --- Failing proofs (Phase B: requires L07/B04 locks after they land) ---

#[test]
fn box_field_projection_and_replacement_in_place() {
    let src = r#"
struct Node {
    val: i32,
    next: Option<Box<Node>>,
}

pub fn main() {
    let mut root: Box<Node> = Box.new(Node {
        val: 1,
        next: Some(Box.new(Node { val: 2, next: None })),
    })
    root.val = 10
    let old = root.replace(Node { val: 20, next: None })
    println(old.val)
    println(root.val)
}
"#;
    run_backends("box_proj_replace", src, &["vm", "jit", "native"], "10\n20\n");
}

#[test]
fn weak_shared_breaks_cycle_and_upgrades_safely() {
    let src = r#"
pub fn main() {
    let s = Shared.new(42)
    let w = s.downgrade()
    assert w.strong_count() == 1u64
    match w.upgrade() {
        Some(s2) => println(s2.get()),
        None => println(-1),
    }
}
"#;
    run_backends("weak_shared", src, &["vm", "jit", "native"], "42\n");
}

#[test]
fn box_nested_inplace_edit_zero_alloc_and_methods() {
    let src = r#"
struct Node {
    val: i32,
    next: Option<Box<Node>>,
}

fn edit_root_val(mut r: Box<Node>, v: i32) {
    r.val = v
}

pub fn main() {
    let mut b: Box<Node> = Box.new(Node {
        val: 1,
        next: Some(Box.new(Node { val: 2, next: None })),
    })
    b.val = 10
    {
        let mut mv = b.get_mut()
        mv.val = 15
    }
    assert b.val == 15
    b.set(Node { val: 25, next: None })
    assert b.val == 25
    let inner = b.into_inner()
    assert inner.val == 25

    let mut c: Box<Node> = Box.new(Node { val: 3, next: None })
    edit_root_val(mut c, 99)
    assert c.val == 99
    println("ok")
}
"#;
    run_backends("box_methods", src, &["vm", "jit", "native"], "ok\n");

    let (dir, file) = fixture_file("box_zero_alloc_ir", src);
    let out_dir = dir.join("out");
    let out = Command::new(slime_bin())
        .args(["build", "--target", "native", "--emit-llvm"])
        .arg(&file)
        .args(["--out"])
        .arg(&out_dir)
        .output()
        .expect("build --emit-llvm");
    let mut ir = String::new();
    if let Ok(entries) = std::fs::read_dir(&out_dir) {
        for e in entries.flatten() {
            if e.path().extension().and_then(|s| s.to_str()) == Some("ll") {
                ir.push_str(&std::fs::read_to_string(e.path()).unwrap_or_default());
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "emit-llvm failed: {}", String::from_utf8_lossy(&out.stderr));
    let fn_start = ir.find("@edit_root_val(").expect("edit_root_val in IR");
    let fn_body = &ir[fn_start..];
    let fn_end = fn_body.find("\n}\n").expect("end of edit_root_val");
    let body = &fn_body[..fn_end];
    assert!(
        !body.contains("@__slime_alloc") && !body.contains("_insert("),
        "edit_root_val unexpectedly allocated or inserted:\n{body}"
    );
}

#[test]
fn box_overlapping_mutation_and_escaping_view_rejected() {
    let escape_src = r#"
struct Node { val: i32, next: Option<Box<Node>> }
fn leak() -> view Node {
    let b: Box<Node> = Box.new(Node { val: 1, next: None })
    b.get()
}
pub fn main() {}
"#;
    assert_check_fails_with("box_escape_view", escape_src, "E0409");

    let overlap_src = r#"
struct Node { val: i32, next: Option<Box<Node>> }
pub fn main() {
    let mut b: Box<Node> = Box.new(Node { val: 1, next: None })
    let v = b.get()
    b.val = 2
    println(v.val)
}
"#;
    assert_check_fails_with("box_overlap_mut", overlap_src, "E0409");
}

#[test]
fn weak_shared_lifecycle_drop_and_counts() {
    let src = r#"
fn make_dead_weak() -> Weak<i32> {
    let s = Shared.new(77)
    s.downgrade()
}

fn check_upgrade_in_scope(w: Weak<i32>) {
    match w.upgrade() {
        Some(s2) => {
            assert s2.get() == 77
            assert w.strong_count() == 2u64
        }
        None => { assert false }
    }
}

fn check_expired() -> i32 {
    let s = Shared.new(77)
    let w = s.downgrade()
    let w2 = w.clone()
    assert w.strong_count() == 1u64
    assert w.weak_count() == 2u64
    check_upgrade_in_scope(w)
    assert w.strong_count() == 1u64
    assert w2.weak_count() == 2u64
    let dead = make_dead_weak()
    assert dead.strong_count() == 0u64
    assert dead.weak_count() == 1u64
    match dead.upgrade() {
        Some(_) => { assert false }
        None => { assert true }
    }
    77
}

pub fn main() {
    let v = check_expired()
    assert v == 77
    println("ok")
}
"#;
    run_backends("weak_lifecycle", src, &["vm", "jit", "native"], "ok\n");
}

#[test]
fn map_and_set_id_keys_distinguish_generations() {
    let src = r#"
@copy
struct Node { val: i32 }

@copy
struct EdgeKey {
    from: Id<Node>,
    to: Id<Node>,
}

pub fn main() {
    let mut t: table<Node> = table.new()
    let a = t.insert(Node { val: 1 })
    let b = t.insert(Node { val: 2 })
    let mut labels: Map<Id<Node>, i32> = Map.new()
    labels.insert(a, 100)
    labels.insert(b, 200)
    assert labels.get(a) == Some(100)
    assert labels.get(b) == Some(200)

    let mut seen: Set<Id<Node>> = Set.new()
    assert seen.insert(a)
    assert !seen.insert(a)
    assert seen.contains(a)
    assert !seen.contains(b)

    let mut edges: Map<EdgeKey, i32> = Map.new()
    edges.insert(EdgeKey { from: a, to: b }, 55)
    assert edges.get(EdgeKey { from: a, to: b }) == Some(55)
    assert edges.get(EdgeKey { from: b, to: a }) == None

    let _ = t.remove(a)
    let a2 = t.insert(Node { val: 3 })
    assert labels.get(a2) == None
    assert labels.get(a) == Some(100)
    assert !seen.contains(a2)
    println("ok")
}
"#;
    run_backends("id_keys_gen", src, &["vm", "jit", "native"], "ok\n");
}

#[test]
fn arena_escaping_handle_rejected_e0409_and_bundled_allowed() {
    let leak = r#"
@copy struct Node { val: i32 }
fn bad() -> Id<Node> {
    let mut arena: table<Node> = table.new()
    arena.insert(Node { val: 1 })
}
pub fn main() {}
"#;
    assert_check_fails_with("arena_leak", leak, "E0409");

    let leak_local = r#"
@copy struct Node { val: i32 }
fn bad() -> Option<Id<Node>> {
    let mut arena: table<Node> = table.new()
    let id = arena.insert(Node { val: 1 })
    Some(id)
}
pub fn main() {}
"#;
    assert_check_fails_with("arena_leak_opt", leak_local, "E0409");

    let ok_src = r#"
@copy struct Node { val: i32 }
struct Tree {
    nodes: table<Node>,
    root: Id<Node>,
}
fn add_node(mut arena: table<Node>, v: i32) -> Id<Node> {
    arena.insert(Node { val: v })
}
fn make_tree() -> Tree {
    let mut nodes: table<Node> = table.new()
    let root = add_node(mut nodes, 42)
    Tree { nodes: nodes, root: root }
}
pub fn main() {
    let tr = make_tree()
    match tr.nodes.get(tr.root) {
        Some(n) => println(n.val)
        None => println(-1)
    }
}
"#;
    run_backends("arena_bundle_ok", ok_src, &["vm", "jit", "native"], "42\n");
}

#[test]
fn proof_tree_editor_graph_and_dom_on_all_backends() {
    let src = r#"
enum Tree {
    Leaf(i32),
    Branch(i32, Box<Tree>, Box<Tree>),
}

fn tree_sum(take root: Tree) -> i32 {
    let mut total = 0
    let mut stack: Vec<Tree> = Vec.new()
    stack.push(root)
    while stack.len() > 0usize {
        match stack.pop() {
            Some(node) => {
                match node {
                    Tree.Leaf(v) => { total += v }
                    Tree.Branch(v, l, r) => {
                        total += v
                        stack.push(l.into_inner())
                        stack.push(r.into_inner())
                    }
                }
            }
            None => break
        }
    }
    total
}

@copy
struct DomNode {
    tag: i32,
    first_child: Option<Id<DomNode>>,
    next_sibling: Option<Id<DomNode>>,
}

@copy
struct AttrKey {
    node: Id<DomNode>,
    attr: i32,
}

fn proof_dom() -> i32 {
    let mut dom: table<DomNode> = table.new()
    let root = dom.insert(DomNode { tag: 1, first_child: None, next_sibling: None })
    let c1 = dom.insert(DomNode { tag: 2, first_child: None, next_sibling: None })
    let c2 = dom.insert(DomNode { tag: 3, first_child: None, next_sibling: Some(c1) })
    let _ = dom.set(root, DomNode { tag: 1, first_child: Some(c2), next_sibling: None })

    let mut attrs: Map<AttrKey, String> = Map.new()
    attrs.insert(AttrKey { node: c1, attr: 7 }, String.from("btn"))
    attrs.insert(AttrKey { node: c2, attr: 7 }, String.from("hdr"))

    let mut sum = 0
    let mut stack: Vec<Id<DomNode>> = Vec.new()
    stack.push(root)
    while stack.len() > 0usize {
        match stack.pop() {
            Some(id) => {
                match dom.get(id) {
                    Some(n) => {
                        sum += n.tag
                        match n.first_child {
                            Some(ch) => { stack.push(ch) }
                            None => {}
                        }
                        match n.next_sibling {
                            Some(sib) => { stack.push(sib) }
                            None => {}
                        }
                    }
                    None => {}
                }
            }
            None => break
        }
    }
    match attrs.get(AttrKey { node: c1, attr: 7 }) {
        Some(s) => { assert s.as_str() == "btn" }
        None => { assert false }
    }
    assert dom.pair_mut(c1, c2, |mut a, mut b| { a.tag += b.tag }) != None
    match dom.get(c1) {
        Some(n) => assert n.tag == 5
        None => assert false
    }
    let _ = dom.remove(c2)
    assert dom.get(c2) == None
    sum
}

pub fn main() {
    let t = Tree.Branch(
        10,
        Box.new(Tree.Leaf(2)),
        Box.new(Tree.Branch(3, Box.new(Tree.Leaf(4)), Box.new(Tree.Leaf(5)))),
    )
    assert tree_sum(t) == 24
    assert proof_dom() == 6
    println("ok")
}
"#;
    run_backends("tree_dom_proof", src, &["vm", "jit", "native"], "ok\n");
}

#[test]
fn round2_cross_table_id_isolation_and_map_keys() {
    let map_src = r#"
@copy
struct Ent { v: i32 }
pub fn main() {
    let mut a: table<Ent> = table.new()
    let mut b: table<Ent> = table.new()
    let ida = a.insert(Ent { v: 111 })
    let idb = b.insert(Ent { v: 222 })
    assert a.get(idb) == None
    assert !a.set(idb, Ent { v: 999 })
    match a.get(ida) {
        Some(e) => assert e.v == 111
        None => assert false
    }
    assert a.remove(idb) == None
    match a.get(ida) {
        Some(e) => assert e.v == 111
        None => assert false
    }
    let mut m: Map<Id<Ent>, i32> = Map.new()
    m.insert(ida, 1)
    m.insert(idb, 2)
    assert m.len() == 2usize
    assert m.get(ida) == Some(1)
    assert m.get(idb) == Some(2)
    println("ok")
}
"#;
    run_backends("r2_xtable_map", map_src, &["vm", "jit", "native"], "ok\n");
}

#[test]
fn round2_table_remove_non_copy_row_no_uaf() {
    let src = r#"
struct Row { s: String, b: Box<i32> }
pub fn main() {
    let mut t: table<Row> = table.new()
    let id1 = t.insert(Row { s: String.from("alpha-long-string-for-heap"), b: Box.new(42) })
    let id2 = t.insert(Row { s: String.from("beta-long-string-for-heap"), b: Box.new(99) })
    match t.remove(id1) {
        Some(r) => {
            assert r.s.as_str() == "alpha-long-string-for-heap"
            assert r.b.get() == 42
        }
        None => assert false
    }
    match t.swap_remove(id2) {
        Some(r) => {
            assert r.s.as_str() == "beta-long-string-for-heap"
            assert r.b.get() == 99
        }
        None => assert false
    }
    let bs = Box.new(String.from("boxed-string-value"))
    let s = bs.into_inner()
    assert s.as_str() == "boxed-string-value"
    println("ok")
}
"#;
    run_backends("r2_tbl_rm_noncopy", src, &["vm", "jit", "native"], "ok\n");
}

#[test]
fn round2_shared_get_returns_view_for_non_copy() {
    let src = r#"
struct Payload { text: String, items: Vec<i32> }
struct Tree { val: i32, child: Option<Box<Tree>>, back: Vec<Weak<Tree>> }

fn sum(t: view Tree) -> i32 {
    let mut total = t.val
    match t.child {
        Some(b) => { total += sum(b.get()) }
        None => {}
    }
    total
}

pub fn main() {
    let mut items: Vec<i32> = Vec.new()
    items.push(1)
    items.push(2)
    let p = Shared.new(Payload { text: String.from("alive"), items: items })
    assert p.get().text.len() == 5usize
    assert p.get().items.len() == 2usize

    let root = Shared.new(Tree {
        val: 10,
        child: Some(Box.new(Tree { val: 5, child: None, back: Vec.new() })),
        back: Vec.new(),
    })
    let w = root.downgrade()
    println(sum(root.get()))
    match w.upgrade() {
        Some(s) => println(s.get().val)
        None => println(-1)
    }
    println(w.strong_count())
}
"#;
    run_backends("r2_shared_view", src, &["vm", "jit", "native"], "15\n10\n1\n");
}

#[test]
fn round2_escaping_table_handle_bypasses_rejected_e0409() {
    let wrap_src = r#"
@copy
struct N { v: i32 }
@copy
struct Wrap { id: Id<N> }
fn leak() -> Wrap {
    let mut t: table<N> = table.new()
    let w = Wrap { id: t.insert(N { v: 1 }) }
    w
}
pub fn main() { let _ = leak() }
"#;
    assert_check_fails_with("r2_esc_wrap", wrap_src, "E0409");

    let wrong_tbl_src = r#"
@copy
struct N { v: i32 }
fn leak() -> (table<i32>, Id<N>) {
    let mut t: table<N> = table.new()
    let other: table<i32> = table.new()
    (other, t.insert(N { v: 1 }))
}
pub fn main() { let _ = leak() }
"#;
    assert_check_fails_with("r2_esc_wrong_tbl", wrong_tbl_src, "E0409");

    let graph_src = r#"
use std.graph.{Graph, GNode}
fn leak() -> Id<GNode> {
    let mut g = Graph.new()
    g.add_node(7)
}
pub fn main() { let _ = leak() }
"#;
    assert_check_fails_with("r2_esc_graph", graph_src, "E0409");

    let ok_src = r#"
use std.graph.{Graph, GNode}
fn make_graph() -> (Graph, Id<GNode>) {
    let mut g = Graph.new()
    let n = g.add_node(7)
    (g, n)
}
pub fn main() {
    let (g, n) = make_graph()
    assert g.reachable_count(n) == 1
    println("ok")
}
"#;
    run_backends("r2_esc_graph_ok", ok_src, &["vm", "jit", "native"], "ok\n");
}

#[test]
fn round2_set_tuple_keys_on_all_backends() {
    let src = r#"
pub fn main() {
    let mut s1: Set<(i32, i32)> = Set.new()
    s1.insert((1, 2))
    s1.insert((1, 3))
    s1.insert((1, 2))
    assert s1.len() == 2usize
    assert s1.contains((1, 2))
    assert !s1.contains((2, 1))
    assert s1.remove((1, 2))
    assert s1.len() == 1usize

    let mut s2: Set<(Option<i32>, [i32; 2])> = Set.new()
    s2.insert((Some(7), [1, 2]))
    s2.insert((None, [1, 2]))
    s2.insert((Some(7), [1, 2]))
    assert s2.len() == 2usize
    assert s2.contains((Some(7), [1, 2]))
    assert s2.contains((None, [1, 2]))
    assert !s2.contains((Some(8), [1, 2]))
    println("ok")
}
"#;
    run_backends("r2_set_tuple", src, &["vm", "jit", "native"], "ok\n");
}

#[test]
fn round2_vm_return_deep_box_chain() {
    let src = r#"
enum Node {
    Nil,
    Cons(i32, Box<Node>),
}
fn build(d: i32) -> Box<Node> {
    let mut cur = Box.new(Node.Nil)
    let mut i = 0
    while i < d {
        cur = Box.new(Node.Cons(i, cur))
        i += 1
    }
    cur
}
fn count(take root: Box<Node>) -> i32 {
    let mut cur = root.into_inner()
    let mut n = 0
    loop {
        match cur {
            Node.Nil => break
            Node.Cons(_, next) => {
                n += 1
                cur = next.into_inner()
            }
        }
    }
    n
}
pub fn main() {
    let tree = build(2000)
    println(count(tree))
}
"#;
    run_backends("r2_vm_ret_box", src, &["vm", "jit", "native"], "2000\n");
}

#[test]
fn round2_nested_box_into_inner_and_mut_box_params() {
    let src = r#"
struct Leaf { val: i32 }
struct Branch { right: Box<Leaf> }
struct Root { branch: Box<Branch> }
struct Pair { left: Box<Leaf>, right: Box<Leaf> }

fn bump_both(mut a: Leaf, mut b: Leaf) {
    a.val += 10
    b.val += 20
}

pub fn main() {
    let mut r = Root { branch: Box.new(Branch { right: Box.new(Leaf { val: 7 }) }) }
    let leaf = r.branch.right.into_inner()
    assert leaf.val == 7

    let mut p = Pair { left: Box.new(Leaf { val: 1 }), right: Box.new(Leaf { val: 2 }) }
    bump_both(mut p.left, mut p.right)
    assert p.left.val == 11
    assert p.right.val == 22
    println("ok")
}
"#;
    run_backends("r2_nested_box", src, &["vm", "jit", "native"], "ok\n");
}

#[test]
fn round2_unhashable_map_and_set_without_method_call_rejected_e0301() {
    for (name, ty) in [
        ("bad_float", "Map<Bad, i32>"),
        ("bad_set", "Set<Bad>"),
        ("bad_box", "Map<Box<i32>, i32>"),
        ("bad_shared", "Map<Shared<i32>, i32>"),
        ("bad_weak", "Map<Weak<i32>, i32>"),
        ("bad_vec", "Map<Vec<i32>, i32>"),
    ] {
        let ctor = if ty.starts_with("Set") { "Set.new()" } else { "Map.new()" };
        let src = format!(
            r#"
struct Bad {{ x: f64 }}
pub fn main() {{
    let mut m: {ty} = {ctor}
}}
"#
        );
        assert_check_fails_with(&format!("r2_unhashable_{name}"), &src, "E0301");
    }
}

#[test]
fn round3_vm_match_deep_box_tree_view() {
    let src = r#"
enum Tree {
    Leaf(String),
    Node(i32, Box<Tree>, Box<Tree>),
}
struct Wrap {
    tag: i32,
    next: Option<Box<Wrap>>,
}
pub fn main() {
    let mut c = Box.new(Tree.Leaf(String.from("root")))
    let mut i = 0
    while i < 2000 {
        c = Box.new(Tree.Node(i, c, Box.new(Tree.Leaf(String.from("x")))))
        i += 1
    }
    match c.get() {
        Tree.Node(v, _, _) => println(v)
        Tree.Leaf(_) => println(-1)
    }

    let mut w = Box.new(Wrap { tag: 0, next: None })
    let mut j = 1
    while j <= 2000 {
        w = Box.new(Wrap { tag: j, next: Some(w) })
        j += 1
    }
    println(w.get().tag)
}
"#;
    run_backends("r3_vm_match_view_tree", src, &["vm", "jit", "native"], "1999\n2000\n");
}
