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
            .args(["run", file.to_str().expect("UTF-8 fixture path"), "--backend", backend, "--no-record"])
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
fn format_string_json_literals_layout_specs_and_strict_checks() {
    // Option B JSON object literals print verbatim across all 3 backends (never truncated to key).
    assert_all3_stdout(
        r#"
fn helper(s: str) -> str { s }
fn main() {
    let x = 26u32
    let n = 42
    let neg = -42
    let f = 3.14159
    let f2 = 3.5
    let s = "hi"
    let z = "Zoë"
    let b = true
    let c = 'A'
    println("{\"a\":1}")
    println("{\"a\":x}")
    println("{\"a\":b}")
    println("{\"a\":>8}")
    println("{\"a\":{\"b\":2}}")
    println("{\"id\":42,\"name\":\"Ada\",\"active\":true,\"score\":98.5}")
    println("{ \"spaced\" : 1 }")
    println("{\"k\":1}|{x:>8}|{helper(\"ok\")}")
    println("{'{'} {\"b\":1}")
    println("{'{'}{\"b\":1}")
    println("{\"a\\\"b\":1}")
    println("{\"a\":\"\\\"x\"}{\"b\":2}")
    println("{\"a\":\"\\\"{x}\\\"\"}")
    println("{\"a\":\"\\\\\\\"\"}")
    println("{{{x:x},{x:X},{x:b},{f:.2}}}")
    println("[{n:>8}][{n:<8}][{n:^8}][{n:05}][{neg:05}][{n:+05}][{n:+8}]")
    println("[{x:08x}][{x:08X}][{x:08b}][{f:>8.2}][{f2:>8}][{f:+8.1}][{f:08.2}][{-f:08.2}]")
    println("[{s:>6}][{s:<6}][{s:^6}][{s:*>6}][{z:<6}][{b:>7}][{c:>4}]")
    println("{{literal}}")
}
"#,
        concat!(
            "{\"a\":1}\n",
            "{\"a\":x}\n",
            "{\"a\":b}\n",
            "{\"a\":>8}\n",
            "{\"a\":{\"b\":2}}\n",
            "{\"id\":42,\"name\":\"Ada\",\"active\":true,\"score\":98.5}\n",
            "{ \"spaced\" : 1 }\n",
            "{\"k\":1}|      26|ok\n",
            "{ {\"b\":1}\n",
            "{{\"b\":1}\n",
            "{\"a\\\"b\":1}\n",
            "{\"a\":\"\\\"x\"}{\"b\":2}\n",
            "{\"a\":\"\\\"{x}\\\"\"}\n",
            "{\"a\":\"\\\\\\\"\"}\n",
            "{1a,1A,11010,3.14}\n",
            "[      42][42      ][   42   ][00042][-0042][+0042][     +42]\n",
            "[0000001a][0000001A][00011010][    3.14][     3.5][    +3.1][00003.14][-0003.14]\n",
            "[    hi][hi    ][  hi  ][****hi][Zoë   ][   true][   A]\n",
            "{literal}",
        ),
        "fmt_json_and_layout",
    );

    // @no_alloc `fmt_into` also supports layout specifiers with zero heap allocations.
    assert_all3_stdout(
        r#"
@no_alloc
fn render(x: i32, y: u32) -> i32 {
    let mut buf = [0u8; 64]
    match fmt_into(mut buf, "{x:05}:{y:08x}:{x:>6}") {
        Ok(s) => {
            if s == "-0042:0000001a:   -42" { 1 } else { 0 }
        }
        Err(_) => -1,
    }
}
fn main() {
    println(render(-42, 26u32))
}
"#,
        "1",
        "fmt_into_layout",
    );

    let dir = temp_dir("fmt_specs_err");
    let check_err = |name: &str, src: &str, code: &str| {
        let p = dir.join(name);
        fs::write(&p, src).expect("write test fixture");
        let o = Command::new(slime_bin()).args(["check", p.to_str().expect("UTF-8 fixture path")]).output().expect("run Slime command");
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success(), "{name} should fail check:\n{err}");
        assert!(err.contains(code), "{name} expected {code}:\n{err}");
        err.into_owned()
    };

    // Nested unescaped `{expr}` inside JSON object MUST error (never print literal `{x}`).
    let e_nested = check_err(
        "nested_json_expr.slime",
        "fn main() {\n    let x = 1\n    println(\"{\\\"a\\\":{x}}\")\n}\n",
        "E0102",
    );
    assert!(e_nested.contains("{{") && e_nested.contains("}}"), "{e_nested}");

    // Unprintable format placeholder `({[]})` hints escaping.
    let e_arr = check_err(
        "arr.slime",
        "fn main() {\n    let cases = [\"({[]})\", \"ok\"]\n    println(cases[1usize])\n}\n",
        "E0302",
    );
    assert!(e_arr.contains("{{") && e_arr.contains("}}"), "{e_arr}");

    // Malformed specifiers rejected with E0102.
    for (name, spec) in [
        ("empty_spec.slime", ""),
        ("bad_spec.slime", "z"),
        ("zero_only.slime", "0"),
        ("left_zero.slime", "<05"),
        ("bad_prec.slime", "."),
        ("huge_width.slime", "2000"),
    ] {
        check_err(name, &format!("fn main() {{\n    let x = 1\n    println(\"{{x:{spec}}}\")\n}}\n"), "E0102");
    }

    // Type-mismatched specifiers rejected with E0302.
    for (name, src) in [
        ("str_hex.slime", "fn main() {\n    let s = \"hi\"\n    println(\"{s:x}\")\n}\n"),
        ("str_bin.slime", "fn main() {\n    let s = \"hi\"\n    println(\"{s:b}\")\n}\n"),
        ("str_zero.slime", "fn main() {\n    let s = \"hi\"\n    println(\"{s:05}\")\n}\n"),
        ("str_plus.slime", "fn main() {\n    let s = \"hi\"\n    println(\"{s:+5}\")\n}\n"),
        ("str_prec.slime", "fn main() {\n    let s = \"hi\"\n    println(\"{s:.2}\")\n}\n"),
        ("string_hex.slime", "fn main() {\n    let s = String.from(\"hi\")\n    println(\"{s:X}\")\n}\n"),
        ("bool_zero.slime", "fn main() {\n    let b = true\n    println(\"{b:05}\")\n}\n"),
        ("int_prec.slime", "fn main() {\n    let x = 42\n    println(\"{x:.2}\")\n}\n"),
        ("uint_plus.slime", "fn main() {\n    let x = 42u32\n    println(\"{x:+5}\")\n}\n"),
        ("float_hex.slime", "fn main() {\n    let f = 1.5\n    println(\"{f:x}\")\n}\n"),
    ] {
        check_err(name, src, "E0302");
    }

    let _ = fs::remove_dir_all(&dir);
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
        fs::write(&p, src).expect("write test fixture");
        let out = Command::new(slime_bin()).args(["check", p.to_str().expect("UTF-8 fixture path")]).output().expect("run Slime command");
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
    .expect("write test fixture");
    let chk1 = Command::new(slime_bin()).args(["check", f1.to_str().expect("UTF-8 fixture path")]).output().expect("run Slime command");
    let chk1_err = String::from_utf8_lossy(&chk1.stderr);
    assert!(!chk1.status.success(), "{chk1_err}");
    assert!(chk1_err.contains("E0405"), "{chk1_err}");
    assert!(chk1_err.contains("let mut n_mut = n"), "expected E0405 help hint:\n{chk1_err}");

    let fix1 = Command::new(slime_bin()).args(["fix", f1.to_str().expect("UTF-8 fixture path")]).output().expect("run Slime command");
    let fix1_out = String::from_utf8_lossy(&fix1.stdout);
    let fix1_src = fs::read_to_string(&f1).expect("read fixture source");
    assert_eq!(fix1.status.code(), Some(1), "{fix1_out}");
    assert!(fix1_out.starts_with("partial:"), "expected partial:, got:\n{fix1_out}");
    assert!(!fix1_src.contains("for mut n"), "must not silently mutate collection:\n{fix1_src}");

    // 1b. `let n = 3` passed to `mut` param still auto-fixes cleanly in one pass.
    let f1b = dir.join("let_mut.slime");
    fs::write(
        &f1b,
        "fn dec_sum(mut n: i32) -> i32 {\n    let mut s = 0\n    while n > 0 {\n        s += n\n        n -= 1\n    }\n    s\n}\nfn main() {\n    let n = 4\n    println(dec_sum(n))\n}\n",
    )
    .expect("write test fixture");
    let fix1b = Command::new(slime_bin()).args(["fix", f1b.to_str().expect("UTF-8 fixture path")]).output().expect("run Slime command");
    let fix1b_out = String::from_utf8_lossy(&fix1b.stdout);
    assert!(fix1b.status.success(), "fix failed:\n{fix1b_out}\n{}", String::from_utf8_lossy(&fix1b.stderr));
    assert!(fix1b_out.starts_with("fixed:"), "{fix1b_out}");
    for backend in ["vm", "jit", "native"] {
        let r = Command::new(slime_bin())
            .args(["run", f1b.to_str().expect("UTF-8 fixture path"), "--backend", backend, "--no-record"])
            .output()
            .expect("run Slime command");
        assert!(r.status.success(), "[{backend}] {}", String::from_utf8_lossy(&r.stderr));
        assert_eq!(String::from_utf8_lossy(&r.stdout).trim(), "10");
    }

    // 2. Partial fix (error remains) prints `partial:`, never `fixed:`.
    let f2 = dir.join("partial.slime");
    fs::write(
        &f2,
        "fn bump(mut x: i32) -> i32 { x + 1 }\nfn run(v: view i32) -> i32 { bump(v) }\nfn main() { println(run(1)) }\n",
    )
    .expect("write test fixture");
    let fix2 = Command::new(slime_bin()).args(["fix", f2.to_str().expect("UTF-8 fixture path")]).output().expect("run Slime command");
    let fix2_out = String::from_utf8_lossy(&fix2.stdout);
    assert_eq!(fix2.status.code(), Some(1), "{fix2_out}");
    assert!(fix2_out.starts_with("partial:"), "expected partial:, got:\n{fix2_out}");

    // 3. `Env.get`, `Vec.next`, `Vec.as_mut_ptr`, and `E_LINEAR_UNCONSUMED` diagnostics.
    let check_stderr = |name: &str, src: &str| {
        let p = dir.join(name);
        fs::write(&p, src).expect("write test fixture");
        let o = Command::new(slime_bin()).args(["check", p.to_str().expect("UTF-8 fixture path")]).output().expect("run Slime command");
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
    assert!(e_ptr.contains("Ptr<u8>") && e_ptr.contains("MutPtr<u8>"), "{e_ptr}");

    let f_lin = dir.join("lin.slime");
    fs::write(
        &f_lin,
        "fn main() uses { Fs } {\n    if let Ok(b) = Fs.read_bytes(\"x\") { println(b.len()) }\n}\n",
    )
    .expect("write test fixture");
    let fix_lin = Command::new(slime_bin()).args(["fix", f_lin.to_str().expect("UTF-8 fixture path")]).output().expect("run Slime command");
    let out_lin = String::from_utf8_lossy(&fix_lin.stdout);
    assert!(!out_lin.contains("consume handle"), "{out_lin}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn spawn_format_string_capture_and_views() {
    let dir = temp_dir("spawn_fmt_cap");

    let check_e0323 = |name: &str, src: &str| {
        let p = dir.join(name);
        fs::write(&p, src).expect("write test fixture");
        let o = Command::new(slime_bin()).args(["check", p.to_str().expect("UTF-8 fixture path")]).output().expect("run Slime command");
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(1), "{name} should exit 1 (not panic):\n{err}");
        assert!(err.contains("E0323"), "{name} expected E0323:\n{err}");
        assert!(err.contains("as_str()"), "{name} expected as_str() hint:\n{err}");
    };

    check_e0323(
        "string_in_spawn_fmt.slime",
        "fn html_page(title: str, heading: str) -> String { \"<{title}>{heading}</{title}>\" }\npub fn main() {\n    let body = html_page(\"Slime\", \"Hello\")\n    tasks { spawn { let s = \"{body.len()}:{body}\"; println(s) } }\n}\n",
    );
    check_e0323(
        "vec_in_spawn_fmt.slime",
        "pub fn main() {\n    let mut xs: Vec<i32> = Vec.new()\n    xs.push(7)\n    tasks { spawn { println(\"{xs}\") } }\n}\n",
    );

    // Verify formatted output inside `spawn` via `Chan<u32>` (stdout from JIT spawn workers is tracked in #232).
    assert_all3_stdout(
        r#"
fn html_page(title: str, heading: str) -> String { "<{title}>{heading}</{title}>" }
pub fn main() {
    let body = html_page("Slime", "Hello")
    let body_view = body.as_str()
    let mut xs: Vec<i32> = Vec.new()
    xs.push(7)
    xs.push(9)
    let xs_view = xs[..]
    let ch: Chan<u32> = Chan.bounded(1usize)
    tasks {
        spawn {
            let local_s = html_page("A", "B")
            let mut local_v: Vec<i32> = Vec.new()
            local_v.push(3)
            let s = "{body_view.len()}:{body_view}|{xs_view}|{local_s.len()}:{local_s}|{local_v}"
            let ok = if s.as_str() == "20:<Slime>Hello</Slime>|[7, 9]|8:<A>B</A>|[3]" { 1u32 } else { 0u32 }
            let _ = ch.send(ok)
        }
    }
    match ch.recv() {
        Some(v) => println(v),
        None => println("none"),
    }
}
"#,
        "1",
        "spawn_fmt_views",
    );

    let _ = fs::remove_dir_all(&dir);
}
