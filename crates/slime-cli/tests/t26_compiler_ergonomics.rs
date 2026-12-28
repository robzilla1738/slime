//! Integration tests for Ticket 26 compiler, parser, fix, and diagnostic ergonomics.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(tag: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("slime_t26_ce_{tag}_{}_{id}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn assert_all3_stdout(src: &str, expected: &str, tag: &str) {
    let dir = temp_dir(tag);
    let file = dir.join("main.slime");
    fs::write(&file, src).expect("write source");
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run", file.to_str().unwrap(), "--backend", backend, "--no-record"])
            .output()
            .expect("run slime");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "[{tag}/{backend}] failed:\nstdout={stdout}\nstderr={stderr}");
        assert_eq!(stdout.trim(), expected, "[{tag}/{backend}] unexpected output:\nstderr={stderr}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn multiline_leading_binary_operators_and_stmt_boundary() {
    let src = r#"
fn is_alpha_or_digit(b: u8) -> bool {
    (b >= 48u8 && b <= 57u8)
        || (b >= 65u8 && b <= 90u8)
        || (b >= 97u8 && b <= 122u8)
}

fn det_like(a: i32, b: i32, c: i32) -> i32 {
    a * 2
        - b * 3
        + c * 4
}

fn same_indent_neg_stmt() -> i32 {
    let _ = 10
    -5
}

fn main() {
    let ok = true
        && is_alpha_or_digit(97u8)
        && !is_alpha_or_digit(33u8)
    let mut i = 0usize
    let limit = 4usize
    while i < limit
        && i < 2usize {
        i += 1usize
    }
    let s = 1
        + 2
        + 3
    println("{ok},{i},{s},{det_like(10, 4, 2)},{same_indent_neg_stmt()}")
}
"#;
    assert_all3_stdout(src, "true,2,6,16,-5", "multiline_ops");
}

#[test]
fn format_string_rejects_json_spec_and_hints_escaping() {
    let dir = temp_dir("fmt_specs");

    let json = dir.join("json.slime");
    fs::write(&json, "fn main() {\n    let s = \"{\\\"id\\\":42,\\\"name\\\":\\\"Ada\\\"}\"\n    println(s)\n}\n").unwrap();
    let o1 = Command::new(slime_bin()).args(["check", json.to_str().unwrap()]).output().unwrap();
    let e1 = String::from_utf8_lossy(&o1.stderr);
    assert!(!o1.status.success(), "JSON unescaped braces must not silently evaluate");
    assert!(e1.contains("E0102") && e1.contains("{{") && e1.contains("}}"), "{e1}");

    let arr = dir.join("arr.slime");
    fs::write(&arr, "fn main() {\n    let cases = [\"({[]})\", \"ok\"]\n    println(cases[1usize])\n}\n").unwrap();
    let o2 = Command::new(slime_bin()).args(["check", arr.to_str().unwrap()]).output().unwrap();
    let e2 = String::from_utf8_lossy(&o2.stderr);
    assert!(!o2.status.success());
    assert!(e2.contains("E0302") && e2.contains("{{") && e2.contains("}}"), "{e2}");

    let _ = fs::remove_dir_all(&dir);

    assert_all3_stdout(
        "fn main() {\n    let x = 26u32\n    let y = 3.14159\n    println(\"{{{x:x},{x:X},{x:b},{y:.2}}}\")\n}\n",
        "{1a,1A,11010,3.14}",
        "valid_fmt_specs",
    );
}

#[test]
fn local_backed_vec_row_str_view_works_and_unsafe_uses_fail() {
    let ok_src = r#"
struct Contact {
    name: String,
    phone: String,
}

fn find_contact(list: Vec<Contact>, target: str) -> Option<usize> {
    let mut lo = 0usize
    let mut hi = list.len()
    while lo < hi {
        let mid = lo + (hi - lo) / 2usize
        let name = list[mid].name.as_str()
        if name == target {
            return Some(mid)
        } else if name < target {
            lo = mid + 1usize
        } else {
            hi = mid
        }
    }
    None
}

fn main() {
    let mut book: Vec<Contact> = Vec.new()
    book.push(Contact { name: String.from("alice"), phone: String.from("555-0101") })
    book.push(Contact { name: String.from("bob"), phone: String.from("555-0102") })
    book.push(Contact { name: String.from("carol"), phone: String.from("555-0103") })
    let hit = match find_contact(book, "bob") { Some(i) => book[i].phone.as_str(), None => "miss" }
    let miss = match find_contact(book, "eve") { Some(i) => book[i].phone.as_str(), None => "miss" }
    println("{hit},{miss}")
}
"#;
    assert_all3_stdout(ok_src, "555-0102,miss", "vec_row_view_ok");

    let dir = temp_dir("vec_row_view_neg");
    let cases = [
        (
            "mutate_after_borrow.slime",
            r#"
struct Item { name: String }
fn main() {
    let mut xs: Vec<Item> = Vec.new()
    xs.push(Item { name: String.from("a") })
    let n = xs[0usize].name.as_str()
    xs.push(Item { name: String.from("b") })
    println(n)
}
"#,
            "E0409",
        ),
        (
            "temp_vec_borrow.slime",
            r#"
struct Item { name: String }
fn make() -> Vec<Item> {
    let mut xs: Vec<Item> = Vec.new()
    xs.push(Item { name: String.from("a") })
    xs
}
fn main() {
    let n = make()[0usize].name.as_str()
    println(n)
}
"#,
            "E0409",
        ),
        (
            "escape_local_vec.slime",
            r#"
struct Item { name: String }
fn leak() -> str {
    let mut xs: Vec<Item> = Vec.new()
    xs.push(Item { name: String.from("a") })
    xs[0usize].name.as_str()
}
fn main() { println(leak()) }
"#,
            "E0409",
        ),
    ];
    for (fname, src, code) in cases {
        let p = dir.join(fname);
        fs::write(&p, src).unwrap();
        let out = Command::new(slime_bin()).args(["check", p.to_str().unwrap()]).output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{fname} should be rejected");
        assert!(stderr.contains(code), "{fname} expected {code}:\n{stderr}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn match_arms_coerce_view_string_and_str() {
    let src = r#"
fn main() {
    let mut cfg: Map<String, String> = Map.new()
    cfg.insert(String.from("host"), String.from("db.local"))
    let a = match cfg.get("host") { Some(v) => v, None => "localhost" }
    let b = match cfg.get("port") { Some(v) => v, None => "8080" }
    let c = match cfg.get("host") { None => "fallback", Some(v) => v }
    println("{a}:{b}:{c}")
}
"#;
    assert_all3_stdout(src, "db.local:8080:db.local", "view_str_match");
}

#[test]
fn slime_fix_handles_for_mut_partial_verb_and_safe_diagnostics() {
    let dir = temp_dir("fix_and_diags");

    // 1. `for n in nums` passed to `mut` param is NOT rewritten to `for mut n` (which would
    //    mutate the collection) and `slime fix` reports `partial:` honestly instead of `fixed:`.
    let f1 = dir.join("for_mut.slime");
    fs::write(
        &f1,
        "fn dec_sum(mut n: i32) -> i32 {\n    let mut s = 0\n    while n > 0 {\n        s += n\n        n -= 1\n    }\n    s\n}\nfn main() {\n    let nums = [3, 4]\n    for n in nums {\n        println(dec_sum(n))\n    }\n}\n",
    )
    .unwrap();
    let fix1 = Command::new(slime_bin()).args(["fix", f1.to_str().unwrap()]).output().unwrap();
    let fix1_out = String::from_utf8_lossy(&fix1.stdout);
    let fix1_src = fs::read_to_string(&f1).unwrap();
    assert_eq!(fix1.status.code(), Some(1), "{fix1_out}");
    assert!(fix1_out.starts_with("partial:"), "expected partial:, got:\n{fix1_out}");
    assert!(!fix1_src.contains("for mut n"), "must not silently mutate collection:\n{fix1_src}");

    // 1b. `let n = 3` passed to `mut` param still auto-fixes cleanly in one pass.
    let f1b = dir.join("let_mut.slime");
    fs::write(
        &f1b,
        "fn dec_sum(mut n: i32) -> i32 {\n    let mut s = 0\n    while n > 0 {\n        s += n\n        n -= 1\n    }\n    s\n}\nfn main() {\n    let n = 4\n    println(dec_sum(n))\n}\n",
    )
    .unwrap();
    let fix1b = Command::new(slime_bin()).args(["fix", f1b.to_str().unwrap()]).output().unwrap();
    let fix1b_out = String::from_utf8_lossy(&fix1b.stdout);
    assert!(fix1b.status.success(), "fix failed:\n{fix1b_out}\n{}", String::from_utf8_lossy(&fix1b.stderr));
    assert!(fix1b_out.starts_with("fixed:"), "{fix1b_out}");
    for backend in ["vm", "jit", "native"] {
        let r = Command::new(slime_bin())
            .args(["run", f1b.to_str().unwrap(), "--backend", backend, "--no-record"])
            .output()
            .unwrap();
        assert!(r.status.success(), "[{backend}] {}", String::from_utf8_lossy(&r.stderr));
        assert_eq!(String::from_utf8_lossy(&r.stdout).trim(), "10");
    }

    // 2. Partial fix (error remains) prints `partial:`, never `fixed:`.
    let f2 = dir.join("partial.slime");
    fs::write(
        &f2,
        "fn bump(mut x: i32) -> i32 { x + 1 }\nfn run(v: view i32) -> i32 { bump(v) }\nfn main() { println(run(1)) }\n",
    )
    .unwrap();
    let fix2 = Command::new(slime_bin()).args(["fix", f2.to_str().unwrap()]).output().unwrap();
    let fix2_out = String::from_utf8_lossy(&fix2.stdout);
    assert_eq!(fix2.status.code(), Some(1), "{fix2_out}");
    assert!(fix2_out.starts_with("partial:"), "expected partial:, got:\n{fix2_out}");

    // 3. `Env.get`, `Vec.next`, `Vec.as_mut_ptr`, and `E_LINEAR_UNCONSUMED` diagnostics.
    let check_stderr = |name: &str, src: &str| {
        let p = dir.join(name);
        fs::write(&p, src).unwrap();
        let o = Command::new(slime_bin()).args(["check", p.to_str().unwrap()]).output().unwrap();
        assert!(!o.status.success(), "{name} should fail check");
        String::from_utf8_lossy(&o.stderr).into_owned()
    };
    let e_env = check_stderr("env.slime", "fn main() {\n    let _ = Env.get(\"HOME\")\n}\n");
    assert!(e_env.contains("Process.env"), "{e_env}");

    let e_vec = check_stderr("vec.slime", "fn main() {\n    let v: Vec<i32> = Vec.new()\n    let _ = v.next()\n}\n");
    assert!(!e_vec.contains("did you mean `get`"), "{e_vec}");
    assert!(e_vec.contains("v.iter()"), "{e_vec}");

    let e_ptr = check_stderr("ptr.slime", "fn main() {\n    let mut v: Vec<u8> = Vec.new()\n    let _ = v.as_mut_ptr()\n}\n");
    assert!(e_ptr.contains("extern \"c\""), "{e_ptr}");

    let f_lin = dir.join("lin.slime");
    fs::write(
        &f_lin,
        "fn main() uses { Fs } {\n    if let Ok(b) = Fs.read_bytes(\"x\") { println(b.len()) }\n}\n",
    )
    .unwrap();
    let fix_lin = Command::new(slime_bin()).args(["fix", f_lin.to_str().unwrap()]).output().unwrap();
    let out_lin = String::from_utf8_lossy(&fix_lin.stdout);
    assert!(!out_lin.contains("consume handle"), "{out_lin}");

    let _ = fs::remove_dir_all(&dir);
}
