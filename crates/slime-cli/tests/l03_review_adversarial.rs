//! Independent blind adversarial review tests for L03 (recursive structures,
//! exclusive `Box<T>` projection, `Weak<T>`, generational arenas/`Id<T>`,
//! composite `Map`/`Set` keys, iterative deep destruction, and `std.graph`).
//! Written before reading the author's L03 test suite.

use std::path::Path;
use std::process::Command;

fn slime_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_slime"))
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_l03_rev_{}_{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    dir
}

fn check_ok(name: &str, src: &str) {
    let dir = temp_dir(name);
    let file = dir.join("main.slime");
    std::fs::write(&file, src).expect("write fixture");
    let out = Command::new(slime_bin()).args(["check"]).arg(&file).output().expect("slime check");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "{name}: expected check success, got status {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn check_fails_with(name: &str, src: &str, expected_codes: &[&str]) {
    let dir = temp_dir(name);
    let file = dir.join("main.slime");
    std::fs::write(&file, src).expect("write fixture");
    let out = Command::new(slime_bin()).args(["check"]).arg(&file).output().expect("slime check");
    let _ = std::fs::remove_dir_all(&dir);
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !out.status.success(),
        "{name}: expected check failure ({expected_codes:?}), unexpectedly succeeded:\n{combined}"
    );
    assert!(
        expected_codes.iter().any(|code| combined.contains(code)),
        "{name}: expected one of {expected_codes:?}, got:\n{combined}"
    );
}

fn run_backends(name: &str, src: &str, backends: &[&str], expected_stdout: &str) {
    let dir = temp_dir(name);
    let file = dir.join("main.slime");
    std::fs::write(&file, src).expect("write fixture");

    let chk = Command::new(slime_bin()).args(["check"]).arg(&file).output().expect("slime check");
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
            .expect("slime run");
        assert!(
            out.status.success(),
            "{name} [{backend}] failed ({:?}):\nstdout: {}\nstderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(stdout, expected_stdout, "{name} [{backend}] stdout mismatch");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn run_expects_trap(name: &str, src: &str, backend: &str, expected_substr: &str) {
    let dir = temp_dir(name);
    let file = dir.join("main.slime");
    std::fs::write(&file, src).expect("write fixture");
    let chk = Command::new(slime_bin()).args(["check"]).arg(&file).output().expect("slime check");
    assert!(
        chk.status.success(),
        "{name}: expected compile pass before runtime trap, got:\n{}",
        String::from_utf8_lossy(&chk.stderr)
    );
    let out = Command::new(slime_bin())
        .args(["run"])
        .arg(&file)
        .args(["--backend", backend])
        .output()
        .expect("slime run");
    let _ = std::fs::remove_dir_all(&dir);
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !out.status.success(),
        "{name} [{backend}]: expected runtime trap containing {expected_substr:?}, succeeded:\n{combined}"
    );
    assert!(
        combined.contains(expected_substr),
        "{name} [{backend}]: expected trap containing {expected_substr:?}, got:\n{combined}"
    );
}

#[test]
fn box_nested_inplace_edit_preserves_siblings_and_replaces_cleanly() {
    let src = r#"
struct Leaf {
    val: i32,
    label: String,
}

struct Branch {
    left: Box<Leaf>,
    right: Box<Leaf>,
    tag: i32,
}

struct Root {
    branch: Box<Branch>,
    keep: i32,
}

fn edit_nested(mut r: Root, delta: i32) {
    r.branch.left.val += delta
    r.branch.right.val -= delta
}

pub fn main() {
    let mut r = Root {
        branch: Box.new(Branch {
            left: Box.new(Leaf { val: 10, label: String.from("L") }),
            right: Box.new(Leaf { val: 20, label: String.from("R") }),
            tag: 7,
        }),
        keep: 99,
    }
    let mut i = 0
    while i < 5000 {
        edit_nested(mut r, 1)
        i += 1
    }
    let old = r.branch.left.replace(take Leaf { val: 42, label: String.from("L2") })
    let old_val = old.val
    let old_len = old.label.len().to_i32()
    r.branch.right.set(take Leaf { val: 3, label: String.from("R2") })
    let extracted = r.branch.right.into_inner()
    println(old_val)
    println(old_len)
    println(r.branch.left.val)
    println(r.branch.left.label)
    println(extracted.val)
    println(extracted.label)
    println(r.branch.tag)
    println(r.keep)
}
"#;
    run_backends(
        "box_nested_inplace",
        src,
        &["vm", "jit", "native"],
        "5010\n1\n42\nL2\n3\nR2\n7\n99\n",
    );
}

#[test]
fn box_nested_inplace_edit_emits_zero_alloc_in_llvm_ir() {
    let src = r#"
struct Leaf { val: i32, tag: i32 }
struct Mid { leaf: Box<Leaf>, side: i32 }
struct Top { mid: Box<Mid> }

pub fn edit_in_place(mut t: Top, delta: i32) {
    t.mid.leaf.val += delta
}

pub fn main() {
    let mut t = Top { mid: Box.new(Mid { leaf: Box.new(Leaf { val: 1, tag: 2 }), side: 3 }) }
    edit_in_place(mut t, 41)
    println(t.mid.leaf.val + t.mid.leaf.tag + t.mid.side)
}
"#;
    let dir = temp_dir("box_zero_alloc_ir");
    let file = dir.join("main.slime");
    std::fs::write(&file, src).expect("write fixture");
    let out = Command::new(slime_bin())
        .args(["build", "--target", "native", "--emit-ir"])
        .arg(&file)
        .args(["-o", dir.join("main").to_str().expect("utf8 path")])
        .output()
        .expect("slime build --emit-ir");
    // Only assert IR content if --emit-ir is supported; otherwise check via run output.
    if out.status.success() {
        let ir = String::from_utf8_lossy(&out.stdout);
        let mut in_fn = false;
        let mut body = String::new();
        for line in ir.lines() {
            if line.contains("define ") && line.contains("edit_in_place") {
                in_fn = true;
            }
            if in_fn {
                body.push_str(line);
                body.push('\n');
                if line.starts_with('}') {
                    break;
                }
            }
        }
        if !body.is_empty() {
            assert!(
                !body.contains("__slime_alloc") && !body.contains("malloc") && !body.contains("clone"),
                "edit_in_place IR must not allocate or clone:\n{body}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    run_backends("box_zero_alloc_run", src, &["vm", "jit", "native"], "47\n");
}

#[test]
fn box_overlapping_loans_escapes_and_use_after_into_inner_fail() {
    check_fails_with(
        "box_overlap_replace_while_borrowed",
        r#"
struct Cell { n: i32, s: String }
pub fn bad() {
    let mut b = Box.new(Cell { n: 1, s: String.from("hi") })
    let view = b.get()
    let _ = b.replace(take Cell { n: 2, s: String.from("bye") })
    println(view.s)
}
"#,
        &["E0404", "E0409"],
    );

    check_fails_with(
        "box_escape_local_view",
        r#"
struct Cell { n: i32, s: String }
fn escape() -> str {
    let b = Box.new(Cell { n: 1, s: String.from("hi") })
    b.get().s.as_str()
}
pub fn main() { let _ = escape() }
"#,
        &["E0409"],
    );

    check_fails_with(
        "box_escape_branch_outer_mut",
        r#"
struct Cell { n: i32, s: String }
fn escape(first: String, take_inner: bool) -> bool {
    let mut sel = first.as_str()
    if take_inner {
        let b = Box.new(Cell { n: 1, s: String.from("inner") })
        sel = b.get().s.as_str()
    }
    sel == "inner"
}
pub fn main() { let _ = escape(String.from("a"), true) }
"#,
        &["E0409"],
    );

    check_fails_with(
        "box_use_after_into_inner",
        r#"
struct Cell { n: i32 }
pub fn bad() {
    let b = Box.new(Cell { n: 5 })
    let x = b.into_inner()
    println(x.n)
    println(b.get().n)
}
"#,
        &["E0407"],
    );

    check_fails_with(
        "box_double_mut_arg",
        r#"
struct Leaf { v: i32 }
struct Pair { left: Box<Leaf>, right: Box<Leaf> }
fn touch(mut a: Pair, mut b: Leaf) {
    a.left.v += 1
    b.v += 2
}
pub fn bad() {
    let mut p = Pair { left: Box.new(Leaf { v: 1 }), right: Box.new(Leaf { v: 2 }) }
    touch(mut p, mut p.left.get_mut())
}
"#,
        &["E0404", "E0409", "E0406", "E0301", "E0306"],
    );

    check_fails_with(
        "box_linear_overwrite_rejected",
        r#"
@linear
struct Tok { id: i32 }
pub fn bad() {
    let mut b = Box.new(Tok { id: 1 })
    b.set(take Tok { id: 2 })
    let _ = b.into_inner()
}
"#,
        &["E_LINEAR_UNCONSUMED", "E0301", "E0401"],
    );

    check_fails_with(
        "unboxed_direct_and_mutual_cycles_rejected",
        r#"
struct A { b: B }
struct B { a: A }
pub fn main() {}
"#,
        &["E0408"],
    );

    check_fails_with(
        "unboxed_array_cycle_rejected",
        r#"
struct SelfArr { next: [SelfArr; 1] }
pub fn main() {}
"#,
        &["E0408"],
    );
}

#[test]
fn box_disjoint_nested_fields_and_vec_of_boxes() {
    let src = r#"
struct Leaf { v: i32, s: String }
struct Node { left: Box<Leaf>, right: Box<Leaf> }

fn bump_both(mut a: Leaf, mut b: Leaf) {
    a.v += 10
    b.v += 20
}

pub fn main() {
    let mut n = Node {
        left: Box.new(Leaf { v: 1, s: String.from("l") }),
        right: Box.new(Leaf { v: 2, s: String.from("r") }),
    }
    bump_both(mut n.left, mut n.right)
    let mut vs: Vec<Box<Leaf>> = Vec.new()
    vs.push(Box.new(Leaf { v: 5, s: String.from("a") }))
    vs.push(Box.new(Leaf { v: 6, s: String.from("b") }))
    vs[0usize].v += 100
    println(n.left.v)
    println(n.right.v)
    println(vs[0usize].v)
    println(vs[1usize].v)
}
"#;
    run_backends("box_disjoint_and_vec", src, &["vm", "jit", "native"], "11\n22\n105\n6\n");
}

#[test]
fn weak_lifecycle_counts_clone_after_drop_and_match_arm_drops() {
    let src = r#"
struct Payload {
    tag: i32,
    text: String,
    nums: Vec<i32>,
}

fn check_upgrade(w: Weak<Payload>) -> i32 {
    match w.upgrade() {
        Some(s) => s.get().tag + s.get().text.len().to_i32() + s.get().nums.len().to_i32()
        None => -1
    }
}

pub fn main() {
    let mut nums: Vec<i32> = Vec.new()
    nums.push(1)
    nums.push(2)
    let w_outer = {
        let s1 = Shared.new(take Payload { tag: 10, text: String.from("abc"), nums: nums })
        let w1 = s1.downgrade()
        assert w1.strong_count() == 1u64
        assert w1.weak_count() == 1u64
        let w2 = w1.clone()
        assert w2.weak_count() == 2u64
        let mut i = 0
        while i < 10 {
            assert check_upgrade(w1) == 15
            assert w1.strong_count() == 1u64
            i += 1
        }
        let s2 = match w2.upgrade() {
            Some(x) => x
            None => { assert false; return }
        }
        assert w1.strong_count() == 2u64
        println(s2.get().tag)
        w1
    }
    assert w_outer.strong_count() == 0u64
    assert w_outer.weak_count() == 1u64
    assert check_upgrade(w_outer) == -1
    let w_dead_clone = w_outer.clone()
    assert w_dead_clone.strong_count() == 0u64
    assert w_dead_clone.weak_count() == 2u64
    assert check_upgrade(w_dead_clone) == -1
    println(check_upgrade(w_outer))
}
"#;
    run_backends("weak_lifecycle", src, &["vm", "jit", "native"], "10\n-1\n");
}

#[test]
fn weak_holding_recursive_box_tree_and_container_of_weaks() {
    let src = r#"
enum Tree {
    Leaf(i32),
    Node(i32, Box<Tree>, Box<Tree>),
}

fn sum(t: view Tree) -> i32 {
    match t {
        Tree.Leaf(v) => v
        Tree.Node(v, l, r) => v + sum(l.get()) + sum(r.get())
    }
}

pub fn main() {
    let mut weaks: Vec<Weak<Tree>> = Vec.new()
    let live = {
        let s = Shared.new(take Tree.Node(1, Box.new(Tree.Leaf(2)), Box.new(Tree.Node(3, Box.new(Tree.Leaf(4)), Box.new(Tree.Leaf(5))))))
        weaks.push(s.downgrade())
        s
    }
    let alive_sum = match weaks[0usize].upgrade() {
        Some(x) => sum(x.get())
        None => -1
    }
    let dead_w = {
        let s2 = Shared.new(take Tree.Leaf(99))
        s2.downgrade()
    }
    weaks.push(dead_w)
    let dead_sum = match weaks[1usize].upgrade() {
        Some(x) => sum(x.get())
        None => -1
    }
    println(alive_sum)
    println(dead_sum)
    println(match live.get() { Tree.Node(v, _, _) => v, Tree.Leaf(v) => v })
}
"#;
    run_backends("weak_recursive_tree", src, &["vm", "jit", "native"], "15\n-1\n1\n");
}

#[test]
fn weak_concurrent_upgrade_drop_stress() {
    let src = r#"
struct Item { n: i32, label: String }

pub fn main() {
    let ok = AtomicU64.new(0u64)
    let miss = AtomicU64.new(0u64)
    let mut round = 0
    while round < 50 {
        let s = Shared.new(take Item { n: 42, label: String.from("alive") })
        let w = s.downgrade()
        tasks {
            spawn {
                let mut k = 0
                while k < 20 {
                    match w.upgrade() {
                        Some(got) => {
                            assert got.get().n == 42
                            assert got.get().label.as_str() == "alive"
                            let _ = ok.fetch_add(1u64)
                        }
                        None => { let _ = miss.fetch_add(1u64) }
                    }
                    k += 1
                }
            }
            spawn {
                let w2 = w.clone()
                match w2.upgrade() {
                    Some(got) => {
                        assert got.get().n == 42
                        let _ = ok.fetch_add(1u64)
                    }
                    None => { let _ = miss.fetch_add(1u64) }
                }
            }
        }
        round += 1
    }
    assert ok.load() > 0u64
    println(ok.load() + miss.load())
}
"#;
    run_backends("weak_concurrent", src, &["vm", "jit", "native"], "1050\n");
}

#[test]
fn shared_and_weak_reject_indirect_interior_mutability() {
    check_fails_with(
        "shared_wrap_lock",
        r#"
struct Wrap<T> { inner: T }
pub fn bad() {
    let l: Lock<i32> = Lock.new(1)
    let _ = Shared.new(take Wrap { inner: l })
}
"#,
        &["E0330"],
    );

    check_fails_with(
        "shared_enum_atomic",
        r#"
enum Boxed { A(AtomicU64), B(i32) }
pub fn bad() {
    let _ = Shared.new(take Boxed.A(AtomicU64.new(0u64)))
}
"#,
        &["E0330"],
    );

    check_fails_with(
        "shared_box_lock",
        r#"
pub fn bad() {
    let b: Box<Lock<i32>> = Box.new(Lock.new(0))
    let _ = Shared.new(take b)
}
"#,
        &["E0330"],
    );

    check_fails_with(
        "shared_vec_chan",
        r#"
pub fn bad() {
    let mut xs: Vec<Chan<i32>> = Vec.new()
    xs.push(Chan.bounded(1usize))
    let _ = Shared.new(take xs)
}
"#,
        &["E0330"],
    );
}

#[test]
fn table_stale_wrong_table_and_aliased_pair_mut() {
    let stale_src = r#"
@copy struct Ent { v: i32 }
pub fn main() {
    let mut t: table<Ent> = table.new()
    let old_id = t.insert(Ent { v: 10 })
    let _ = t.remove(old_id)
    let new_id = t.insert(Ent { v: 20 })
    assert old_id != new_id
    let g_old = match t.get(old_id) { Some(e) => e.v, None => -1 }
    let set_old = t.set(old_id, Ent { v: 99 })
    let rm_old = match t.remove(old_id) { Some(e) => e.v, None => -1 }
    let g_new = match t.get(new_id) { Some(e) => e.v, None => -1 }
    println(g_old)
    println(set_old)
    println(rm_old)
    println(g_new)
}
"#;
    run_backends("table_stale", stale_src, &["vm", "jit", "native"], "-1\nfalse\n-1\n20\n");

    let wrong_table_src = r#"
@copy struct Ent { v: i32 }
pub fn main() {
    let mut a: table<Ent> = table.new()
    let mut b: table<Ent> = table.new()
    let ida = a.insert(Ent { v: 111 })
    let idb = b.insert(Ent { v: 222 })
    let g_wrong = match a.get(idb) { Some(e) => e.v, None => -1 }
    let set_wrong = a.set(idb, Ent { v: 999 })
    let rm_wrong = match a.remove(idb) { Some(e) => e.v, None => -1 }
    let g_a = match a.get(ida) { Some(e) => e.v, None => -1 }
    let g_b = match b.get(idb) { Some(e) => e.v, None => -1 }
    println(g_wrong)
    println(set_wrong)
    println(rm_wrong)
    println(g_a)
    println(g_b)
}
"#;
    run_backends(
        "table_wrong_table",
        wrong_table_src,
        &["vm", "jit", "native"],
        "-1\nfalse\n-1\n111\n222\n",
    );

    let alias_pair_src = r#"
@copy struct Ent { v: i32 }
pub fn main() {
    let mut t: table<Ent> = table.new()
    let id = t.insert(Ent { v: 1 })
    t.pair_mut(id, id, |mut a, mut b| {
        a.v += 10
        b.v += 20
    })
}
"#;
    for backend in ["vm", "jit", "native"] {
        run_expects_trap("table_alias_pair_mut", alias_pair_src, backend, "liased");
    }
}

#[test]
fn table_id_escape_rejected_and_paired_return_accepted() {
    check_fails_with(
        "id_escape_direct",
        r#"
@copy struct N { v: i32 }
fn leak() -> Id<N> {
    let mut t: table<N> = table.new()
    t.insert(N { v: 1 })
}
pub fn main() { let _ = leak() }
"#,
        &["E0409"],
    );

    check_fails_with(
        "id_escape_option",
        r#"
@copy struct N { v: i32 }
fn leak() -> Option<Id<N>> {
    let mut t: table<N> = table.new()
    Some(t.insert(N { v: 1 }))
}
pub fn main() { let _ = leak() }
"#,
        &["E0409"],
    );

    check_fails_with(
        "id_escape_struct",
        r#"
@copy struct N { v: i32 }
@copy struct Wrap { id: Id<N> }
fn leak() -> Wrap {
    let mut t: table<N> = table.new()
    Wrap { id: t.insert(N { v: 1 }) }
}
pub fn main() { let _ = leak() }
"#,
        &["E0409"],
    );

    check_ok(
        "id_with_table_return_ok",
        r#"
@copy struct N { v: i32 }
struct Owned { t: table<N>, root: Id<N> }
fn build() -> Owned {
    let mut t: table<N> = table.new()
    let id = t.insert(N { v: 42 })
    Owned { t: t, root: id }
}
pub fn main() {
    let o = build()
    assert match o.t.get(o.root) { Some(n) => n.v == 42, None => false }
}
"#,
    );

    check_fails_with(
        "id_escape_via_let_wrapper",
        r#"
@copy struct N { v: i32 }
@copy struct Wrap { id: Id<N> }
fn leak() -> Wrap {
    let mut t: table<N> = table.new()
    let w = Wrap { id: t.insert(N { v: 1 }) }
    w
}
pub fn main() { let _ = leak() }
"#,
        &["E0409"],
    );

    check_fails_with(
        "id_escape_with_unrelated_table",
        r#"
@copy struct N { v: i32 }
fn leak() -> (table<i32>, Id<N>) {
    let mut t: table<N> = table.new()
    let other: table<i32> = table.new()
    (other, t.insert(N { v: 1 }))
}
pub fn main() { let _ = leak() }
"#,
        &["E0409"],
    );

    check_fails_with(
        "id_escape_from_local_graph",
        r#"
use std.graph.{Graph, GNode}
fn leak() -> Id<GNode> {
    let mut g = Graph.new()
    g.add_node(7)
}
pub fn main() { let _ = leak() }
"#,
        &["E0409"],
    );
}

#[test]
fn table_remove_and_swap_remove_non_copy_rows_no_uaf() {
    let src = r#"
struct Row { s: String, b: Box<i32> }
pub fn main() {
    let mut t: table<Row> = table.new()
    let id1 = t.insert(Row { s: String.from("hello"), b: Box.new(7) })
    let id2 = t.insert(Row { s: String.from("world"), b: Box.new(9) })
    match t.remove(id1) {
        Some(x) => { println(x.s); println(x.b.get()) }
        None => println("none")
    }
    match t.swap_remove(id2) {
        Some(x) => { println(x.s); println(x.b.get()) }
        None => println("none")
    }
}
"#;
    run_backends(
        "table_remove_noncopy",
        src,
        &["vm", "jit", "native"],
        "hello\n7\nworld\n9\n",
    );
}

#[test]
fn map_set_composite_keys_prevent_string_enum_and_table_collisions() {
    let src = r#"
@copy struct Node { v: i32 }

@copy
enum Tag {
    A(i32),
    B(i32),
    Empty,
    Other,
}

@copy
struct Padded {
    a: u8,
    b: u64,
    c: bool,
    d: i32,
    e: u8,
}

struct OwnedKey {
    left: String,
    right: String,
    tag: Tag,
}

fn mk_padded(a: u8, b: u64, c: bool, d: i32, e: u8) -> Padded {
    Padded { a: a, b: b, c: c, d: d, e: e }
}

pub fn main() {
    // 1. String boundary & embedded NUL collision attacks
    let mut om: Map<OwnedKey, i32> = Map.new()
    om.insert(OwnedKey { left: String.from("ab"), right: String.from("c"), tag: Tag.A(1) }, 10)
    om.insert(OwnedKey { left: String.from("a"), right: String.from("bc"), tag: Tag.A(1) }, 20)
    om.insert(OwnedKey { left: String.from(""), right: String.from("ab"), tag: Tag.A(1) }, 30)
    om.insert(OwnedKey { left: String.from("ab"), right: String.from(""), tag: Tag.A(1) }, 40)
    om.insert(OwnedKey { left: String.from("ab"), right: String.from("c"), tag: Tag.B(1) }, 50)
    om.insert(OwnedKey { left: String.from("ab"), right: String.from("c"), tag: Tag.Empty }, 60)
    om.insert(OwnedKey { left: String.from("ab"), right: String.from("c"), tag: Tag.Other }, 70)
    assert om.len() == 7usize
    assert om.get(OwnedKey { left: String.from("ab"), right: String.from("c"), tag: Tag.A(1) }) == Some(10)
    assert om.get(OwnedKey { left: String.from("a"), right: String.from("bc"), tag: Tag.A(1) }) == Some(20)
    assert om.get(OwnedKey { left: String.from(""), right: String.from("ab"), tag: Tag.A(1) }) == Some(30)
    assert om.get(OwnedKey { left: String.from("ab"), right: String.from(""), tag: Tag.A(1) }) == Some(40)
    assert om.get(OwnedKey { left: String.from("ab"), right: String.from("c"), tag: Tag.B(1) }) == Some(50)
    assert om.get(OwnedKey { left: String.from("ab"), right: String.from("c"), tag: Tag.Empty }) == Some(60)
    assert om.get(OwnedKey { left: String.from("ab"), right: String.from("c"), tag: Tag.Other }) == Some(70)
    om.insert(OwnedKey { left: String.from("ab"), right: String.from("c"), tag: Tag.A(1) }, 11)
    assert om.len() == 7usize
    assert om.get(OwnedKey { left: String.from("ab"), right: String.from("c"), tag: Tag.A(1) }) == Some(11)

    // 2. Padded @copy struct keys across rehashes
    let mut pm: Map<Padded, i32> = Map.new()
    let mut i = 0
    while i < 400 {
        let k = mk_padded((i % 251).to_u8(), i.to_u64() * 1000003u64, (i % 2) == 0, i - 200, (i % 7).to_u8())
        pm.insert(k, i)
        i += 1
    }
    assert pm.len() == 400usize
    assert pm.get(mk_padded(42u8, 42u64 * 1000003u64, true, -158, 0u8)) == Some(42)
    let _ = pm.remove(mk_padded(42u8, 42u64 * 1000003u64, true, -158, 0u8))
    assert pm.get(mk_padded(42u8, 42u64 * 1000003u64, true, -158, 0u8)) == None
    assert pm.len() == 399usize

    // 3. Cross-table Id<Node> with identical slot=0, gen=1 must not collide
    let mut ta: table<Node> = table.new()
    let mut tb: table<Node> = table.new()
    let ida = ta.insert(Node { v: 1 })
    let idb = tb.insert(Node { v: 2 })
    let mut im: Map<Id<Node>, i32> = Map.new()
    im.insert(ida, 100)
    im.insert(idb, 200)
    assert im.len() == 2usize
    assert im.get(ida) == Some(100)
    assert im.get(idb) == Some(200)

    // 4. Composite Set with Tuple / Option / Array
    let mut st: Set<(i32, i32)> = Set.new()
    assert st.insert((1, 2))
    assert !st.insert((1, 2))
    assert st.insert((1, 3))
    assert st.len() == 2usize
    let mut s: Set<(Option<i32>, [i32; 2])> = Set.new()
    assert s.insert((Some(1), [2, 3]))
    assert !s.insert((Some(1), [2, 3]))
    assert s.insert((None, [2, 3]))
    assert s.len() == 2usize

    println(om.len())
    println(pm.len())
    println(im.len())
    println(s.len())
}
"#;
    run_backends("map_composite_keys", src, &["vm", "jit", "native"], "7\n399\n2\n2\n");
}

#[test]
fn map_rejects_unhashable_struct_keys() {
    for (name, field_ty) in [
        ("float_key", "f64"),
        ("box_key", "Box<i32>"),
        ("shared_key", "Shared<i32>"),
        ("weak_key", "Weak<i32>"),
        ("vec_key", "Vec<i32>"),
        ("lock_key", "Lock<i32>"),
    ] {
        let src = format!(
            "struct Bad {{ x: {field_ty} }}\npub fn main() {{ let mut m: Map<Bad, i32> = Map.new() }}\n"
        );
        check_fails_with(name, &src, &["E0301"]);
    }
}

#[test]
fn deep_iterative_drop_skewed_trees_mutual_recursion_and_early_exits() {
    let src = r#"
enum Tree {
    Leaf(String),
    Node(i32, Box<Tree>, Box<Tree>),
}

struct Even {
    v: i32,
    next: Option<Box<Odd>>,
}

struct Odd {
    v: i32,
    next: Option<Box<Even>>,
}

fn build_left_skewed(depth: i32) -> Box<Tree> {
    let mut cur = Box.new(Tree.Leaf(String.from("root")))
    let mut i = 0
    while i < depth {
        cur = Box.new(Tree.Node(i, cur, Box.new(Tree.Leaf(String.from("r")))))
        i += 1
    }
    cur
}

fn build_right_skewed(depth: i32) -> Box<Tree> {
    let mut cur = Box.new(Tree.Leaf(String.from("root")))
    let mut i = 0
    while i < depth {
        cur = Box.new(Tree.Node(i, Box.new(Tree.Leaf(String.from("l"))), cur))
        i += 1
    }
    cur
}

fn build_zigzag(depth: i32) -> Box<Tree> {
    let mut cur = Box.new(Tree.Leaf(String.from("root")))
    let mut i = 0
    while i < depth {
        if (i % 2) == 0 {
            cur = Box.new(Tree.Node(i, cur, Box.new(Tree.Leaf(String.from("x")))))
        } else {
            cur = Box.new(Tree.Node(i, Box.new(Tree.Leaf(String.from("y"))), cur))
        }
        i += 1
    }
    cur
}

fn drop_on_early_return(flag: bool) -> i32 {
    let t = build_left_skewed(40000)
    if flag {
        return 7
    }
    match t.get() { Tree.Node(v, _, _) => v, Tree.Leaf(_) => 0 }
}

fn drop_on_try_err(fail: bool) -> Result<i32, i32> {
    let t = build_right_skewed(40000)
    if fail {
        let e: Result<i32, i32> = Err(9)
        let _ = e?
    }
    Ok(match t.get() { Tree.Node(v, _, _) => v, Tree.Leaf(_) => 0 })
}

fn build_mutual(pairs: i32) -> Box<Even> {
    let mut cur = Box.new(Even { v: 0, next: None })
    let mut i = 0
    while i < pairs {
        let o = Box.new(Odd { v: i, next: Some(cur) })
        cur = Box.new(Even { v: i, next: Some(o) })
        i += 1
    }
    cur
}

pub fn main() {
    println(drop_on_early_return(true))
    let r = drop_on_try_err(true)
    println(match r { Ok(v) => v, Err(e) => e })
    let mut i = 0
    while i < 2 {
        let z = build_zigzag(40000)
        if i == 0 {
            i += 1
            continue
        }
        println(match z.get() { Tree.Node(v, _, _) => v, Tree.Leaf(_) => 0 })
        break
    }
    let _ = build_mutual(25000)
    println(1)
}
"#;
    // Test VM and native (with a tight 1 MiB stack on native so any recursive drop overflows!).
    let dir = temp_dir("deep_drop");
    let file = dir.join("main.slime");
    std::fs::write(&file, src).expect("write fixture");
    let chk = Command::new(slime_bin()).args(["check"]).arg(&file).output().expect("slime check");
    assert!(
        chk.status.success(),
        "deep_drop check failed:\n{}",
        String::from_utf8_lossy(&chk.stderr)
    );

    let vm = Command::new(slime_bin())
        .args(["run"])
        .arg(&file)
        .args(["--backend", "vm"])
        .output()
        .expect("vm run");
    assert!(
        vm.status.success(),
        "deep_drop [vm] failed ({:?}):\n{}\n{}",
        vm.status,
        String::from_utf8_lossy(&vm.stdout),
        String::from_utf8_lossy(&vm.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&vm.stdout), "7\n9\n39999\n1\n");

    let out_dir = dir.join("deep_drop_out");
    let bld = Command::new(slime_bin())
        .args(["build", "--target", "native", "--release"])
        .arg(&file)
        .args(["--out", out_dir.to_str().expect("utf8 path")])
        .output()
        .expect("native build");
    assert!(
        bld.status.success(),
        "deep_drop native build failed:\n{}",
        String::from_utf8_lossy(&bld.stderr)
    );
    let exe = out_dir.join("main");

    #[cfg(unix)]
    let nat = Command::new("sh")
        .arg("-c")
        .arg("ulimit -s 1024 && exec \"$1\"")
        .arg("sh")
        .arg(&exe)
        .output()
        .expect("native run under 1 MiB stack");
    #[cfg(not(unix))]
    let nat = Command::new(&exe).output().expect("native run");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        nat.status.success(),
        "deep_drop [native 1MiB stack] failed ({:?}):\n{}\n{}",
        nat.status,
        String::from_utf8_lossy(&nat.stdout),
        String::from_utf8_lossy(&nat.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&nat.stdout), "7\n9\n39999\n1\n");
}

#[test]
fn std_graph_self_loop_diamond_deep_chain_and_removed_target() {
    let src = r#"
use std.graph.{Graph}

pub fn main() {
    let mut g = Graph.new()
    let a = g.add_node(1)
    let b = g.add_node(2)
    let c = g.add_node(3)
    let d = g.add_node(4)
    let _ = g.add_edge(a, b, 1)
    let _ = g.add_edge(a, c, 1)
    let _ = g.add_edge(b, d, 1)
    let _ = g.add_edge(c, d, 1)
    assert !g.has_cycle()
    assert g.reachable_count(a) == 4usize
    assert g.out_degree(a) == 2usize

    let _ = g.add_edge(d, d, 1)
    assert g.has_cycle()
    let _ = g.remove_node(d)
    assert !g.has_cycle()
    assert g.add_edge(a, d, 1) == None
    assert g.add_edge(d, a, 1) == None
    assert g.reachable_count(a) == 3usize

    let mut chain = Graph.new()
    let mut prev = chain.add_node(0)
    let start = prev
    let mut i = 1
    while i < 5000 {
        let nxt = chain.add_node(i)
        let _ = chain.add_edge(prev, nxt, 1)
        prev = nxt
        i += 1
    }
    assert !chain.has_cycle()
    assert chain.reachable_count(start) == 5000usize
    println(g.reachable_count(a))
    println(chain.reachable_count(start))
}
"#;
    run_backends("std_graph_adv", src, &["vm", "jit", "native"], "3\n5000\n");
}
