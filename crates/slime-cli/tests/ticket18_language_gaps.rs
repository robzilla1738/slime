//! Integration tests for Ticket 18 language ergonomics across vm, jit, and native.

use std::path::Path;
use std::process::Command;

fn slime_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_slime"))
}

fn run_all_backends(name: &str, src: &str, expected_stdout: &str) {
    let dir = std::env::temp_dir().join(format!("slime_t18_{}_{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create fixture directory");
    let file = dir.join("main.slime");
    std::fs::write(&file, src).expect("write test fixture");

    let chk = Command::new(slime_bin()).args(["check"]).arg(&file).output().expect("run Slime command");
    assert!(
        chk.status.success(),
        "{name}: slime check failed:\n{}",
        String::from_utf8_lossy(&chk.stderr)
    );

    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&file)
            .args(["--backend", backend])
            .output()
            .expect("run Slime command");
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

#[test]
fn box_recursive_tree_with_drop_on_all_backends() {
    let src = r#"
enum Tree {
    Leaf(String),
    Node(i32, Box<Tree>, Box<Tree>),
}

fn tree_score(t: Tree) -> i32 {
    match t {
        Tree.Leaf(s) => s.len().to_i32(),
        Tree.Node(v, left, right) => v + tree_score(left) + tree_score(right),
    }
}

pub fn main() {
    let t = Tree.Node(
        10,
        Box.new(Tree.Node(5, Box.new(Tree.Leaf(String.from("ab"))), Box.new(Tree.Leaf(String.from("cde"))))),
        Box.new(Tree.Leaf(String.from("fghi"))),
    )
    println(tree_score(t))
}
"#;
    run_all_backends("box_tree", src, "24\n");
}

#[test]
fn box_get_and_duplicate_from_still_rejected() {
    let box_src = r#"
pub fn main() {
    let b: Box<i32> = Box.new(41)
    println(b.get() + 1)
}
"#;
    run_all_backends("box_get", box_src, "42\n");

    let dir = std::env::temp_dir().join(format!("slime_t18_dup_from_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create fixture directory");
    let file = dir.join("main.slime");
    std::fs::write(
        &file,
        r#"
trait From<T> { fn from(take val: T) -> Self }
@copy struct ErrA { n: i32 }
struct HighErr { n: i32 }
impl From<ErrA> for HighErr { fn from(take val: ErrA) -> HighErr { HighErr { n: val.n } } }
impl From<ErrA> for HighErr { fn from(take val: ErrA) -> HighErr { HighErr { n: val.n + 1 } } }
pub fn main() {}
"#,
    )
    .expect("write test fixture");
    let chk = Command::new(slime_bin()).args(["check"]).arg(&file).output().expect("run Slime command");
    let stderr = String::from_utf8_lossy(&chk.stderr);
    assert!(!chk.status.success() && stderr.contains("E0316"), "expected E0316, got:\n{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn assignment_as_match_arm_on_all_backends() {
    let src = r#"
struct Boxed { n: i32 }

pub fn main() {
    let mut out = 0
    let mut b = Boxed { n: 1 }
    let mut arr = [1, 2, 3]
    for x in 0..4 {
        match x {
            0 => out = 10,
            1 => out += 5,
            2 => b.n = 7,
            _ => arr[1usize] = 9,
        }
    }
    println(out)
    println(b.n)
    println(arr[1usize])
}
"#;
    run_all_backends("match_assign", src, "15\n7\n9\n");
}

#[test]
fn match_enum_inside_borrowed_option_on_all_backends() {
    let src = r#"
@copy
enum Tag {
    Empty,
    Num(i32),
}

enum State {
    Idle,
    Label(String),
}

struct Entry {
    tag: Option<Tag>,
    state: Option<State>,
}

fn inspect(e: Entry) -> i32 {
    let a = match e.tag {
        Some(Tag.Empty) => 1,
        Some(Tag.Num(n)) => n,
        None => 0,
    }
    let b = match e.state {
        Some(State.Idle) => 2,
        Some(State.Label(s)) => s.len().to_i32(),
        None => 0,
    }
    a + b
}

pub fn main() {
    let e1 = Entry { tag: Some(Tag.Num(10)), state: Some(State.Label(String.from("hello"))) }
    let e2 = Entry { tag: Some(Tag.Empty), state: Some(State.Idle) }
    let e3 = Entry { tag: None, state: None }
    println(inspect(e1))
    println(inspect(e2))
    println(inspect(e3))
    let mut xs: Vec<Option<State>> = Vec.new()
    xs.push(Some(State.Label(String.from("hello"))))
    match xs.get(0usize) {
        Some(Some(State.Label(s))) => println(s.len()),
        Some(Some(State.Idle)) => println(0),
        Some(None) => println(-1),
        None => println(-2),
    }
    let mut m: Map<String, State> = Map.new()
    m.insert(String.from("k"), State.Label(String.from("abc")))
    match m.get("k") {
        Some(State.Label(s)) => println(s),
        _ => println("none"),
    }
}
"#;
    run_all_backends("match_opt_enum", src, "15\n3\n0\n5\nabc\n");
}

#[test]
fn try_operator_with_user_written_from_impl_on_all_backends() {
    let src = r#"
trait From<T> {
    fn from(take val: T) -> Self
}

struct ErrA {
    msg: String,
}

@copy
enum ErrB {
    Code(i32),
}

struct HighErr {
    detail: String,
}

fn fail_a() -> Result<i32, ErrA> {
    Err(ErrA { msg: String.from("boom") })
}

fn fail_b() -> Result<i32, ErrB> {
    Err(ErrB.Code(7))
}

fn call_high(flag: bool) -> Result<i32, HighErr> {
    if flag { Ok(fail_a()?) } else { Ok(fail_b()?) }
}

impl From<ErrA> for HighErr {
    fn from(take val: ErrA) -> HighErr {
        HighErr { detail: val.msg }
    }
}

impl From<ErrB> for HighErr {
    fn from(take val: ErrB) -> HighErr {
        match val {
            ErrB.Code(c) => HighErr { detail: "code" },
        }
    }
}

pub fn main() {
    match call_high(true) {
        Ok(v) => println(v),
        Err(e) => println(e.detail),
    }
    match call_high(false) {
        Ok(v) => println(v),
        Err(e) => println(e.detail),
    }
}
"#;
    run_all_backends("try_from_generic", src, "boom\ncode\n");
}

#[test]
fn generic_struct_turbofish_static_ctor_on_all_backends() {
    let src = r#"
struct Stack<T> {
    items: Vec<T>,
}

impl<T> Stack<T> {
    fn new() -> Stack<T> {
        Stack { items: Vec.new() }
    }

    fn push(mut self, take value: T) {
        self.items.push(value)
    }

    fn pop(mut self) -> Option<T> {
        self.items.pop()
    }
}

pub fn main() {
    let mut s = Stack.<i32>.new()
    s.push(10)
    s.push(20)
    match s.pop() {
        Some(v) => println(v),
        None => println(-1),
    }
}
"#;
    run_all_backends("stack_turbofish", src, "20\n");
}

#[test]
fn list_literal_into_vec_on_all_backends() {
    let src = r#"
fn sum_vec(xs: Vec<i32>) -> i32 {
    let mut total = 0
    for x in xs {
        total += x
    }
    total
}

pub fn main() {
    let mut v: Vec<i32> = [1, 2, 3, 4]
    v.push(5)
    let empty: Vec<i32> = []
    let names: Vec<String> = [String.from("a"), String.from("bb")]
    println(sum_vec(v))
    println(sum_vec([10, 20]))
    println(empty.len())
    println(names[1usize].len())
}
"#;
    run_all_backends("vec_literal", src, "15\n30\n0\n2\n");
}

#[test]
fn take_and_test_as_contextual_names_on_all_backends() {
    let src = r#"
struct Sample {
    take: i32,
    test: i32,
}

fn consume(take s: String) -> usize {
    s.len()
}

fn compute(take: i32, test: i32) -> i32 {
    let take = take + 1
    let test = test + 2
    let sample = Sample { take: take, test: test }
    sample.take + sample.test
}

pub fn main() {
    let s = String.from("abc")
    let n = consume(take s)
    let r = compute(10, 20)
    println(n)
    println(r)
}

test "top level test still works" {
    assert compute(1, 2) == 6
}
"#;
    run_all_backends("contextual_take_test", src, "3\n33\n");
}
