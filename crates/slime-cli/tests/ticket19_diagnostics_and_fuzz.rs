//! Accurate, jargon-free diagnostics, readable shader manifest names,
//! safe autofix round-trip verification, and bounded mutation fuzzing.
use std::{fs, path::PathBuf, process::Command};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn pkg(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime-t19-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).expect("create src");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"t19\"\nedition = \"0.5\"\ntrusted = true\n",
    )
    .expect("write manifest");
    dir
}

#[test]
fn call_inside_interpolated_string_after_comment_or_blank_lines_works_on_all_backends() {
    for (label, prefix) in [
        ("comment", "// leading comment\n"),
        ("doc", "/// doc comment\n"),
        ("blank", "\n\n"),
    ] {
        let dir = pkg(&format!("interp_{label}"));
        let src = format!(
            "{prefix}fn why() -> i32 {{ 7 }}\nfn main() -> i32 {{\n    println(\"{{why()}}\")\n    0\n}}\n"
        );
        fs::write(dir.join("src/main.slime"), &src).expect("write main.slime");
        for backend in ["vm", "jit", "native"] {
            let out = Command::new(slime_bin())
                .current_dir(&dir)
                .args(["run", ".", "--backend", backend, "--no-record"])
                .output()
                .expect("run slime");
            assert!(
                out.status.success(),
                "{label}/{backend}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "7\n0", "{label}/{backend}");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn diagnostics_for_utf8_mut_addr_plus_length_and_alias_are_accurate() {
    // 1. Unknown static associated fn on String fails with E0310 instead of cascading lowering errors
    //    (String.from_utf8 itself was implemented in Ticket 15).
    let d1 = pkg("unknown_assoc");
    fs::write(
        d1.join("src/main.slime"),
        "fn main() -> i32 {\n    let b: Vec<u8> = Vec.new()\n    match String.no_such_assoc(b) {\n        Ok(s) => { println(s); 0 }\n        Err(_) => 1\n    }\n}\n",
    )
    .expect("write test fixture");
    let o1 = Command::new(slime_bin()).current_dir(&d1).args(["check", "."]).output().expect("run Slime command");
    let e1 = String::from_utf8_lossy(&o1.stderr);
    assert!(!o1.status.success());
    assert!(e1.contains("E0310") && e1.contains("no_such_assoc"), "{e1}");
    assert!(!e1.contains("cannot infer collection type"), "{e1}");
    let _ = fs::remove_dir_all(&d1);

    // 2. slime_mut_address(mut v) on Vec<u8> compiles and runs cleanly across native.
    let d2 = pkg("mut_addr");
    fs::write(
        d2.join("src/main.slime"),
        "extern \"c\" fn slime_mut_address(mut data: [u8]) -> usize\nfn main() -> i32 {\n    let mut v: Vec<u8> = Vec.new()\n    v.push(1u8)\n    let p = slime_mut_address(mut v)\n    if p != 0usize { 0 } else { 1 }\n}\n",
    )
    .expect("write test fixture");
    let o2 = Command::new(slime_bin())
        .current_dir(&d2)
        .args(["run", ".", "--backend", "native", "--no-record"])
        .output()
        .expect("run Slime command");
    assert!(o2.status.success(), "{}", String::from_utf8_lossy(&o2.stderr));
    let _ = fs::remove_dir_all(&d2);

    // 3. Orphan leading `+` after `;` on a new line still suggests moving operator to previous line.
    let d3 = pkg("plus");
    fs::write(d3.join("src/main.slime"), "fn main() -> i32 {\n    let x = 1;\n    + 2\n}\n").expect("write test fixture");
    let o3 = Command::new(slime_bin()).current_dir(&d3).args(["check", "."]).output().expect("run Slime command");
    let e3 = String::from_utf8_lossy(&o3.stderr);
    assert!(!o3.status.success());
    assert!(e3.contains("previous line"), "{e3}");
    let _ = fs::remove_dir_all(&d3);

    // 4. length(v) hints at `.len()`.
    let d4 = pkg("length");
    fs::write(
        d4.join("src/main.slime"),
        "fn main() -> i32 {\n    let v: Vec<i32> = Vec.new()\n    length(v).to_i32()\n}\n",
    )
    .expect("write test fixture");
    let o4 = Command::new(slime_bin()).current_dir(&d4).args(["check", "."]).output().expect("run Slime command");
    let e4 = String::from_utf8_lossy(&o4.stderr);
    assert!(!o4.status.success());
    assert!(e4.contains(".len()"), "{e4}");
    let _ = fs::remove_dir_all(&d4);

    // 5. put(mut p, next(p)) and p.add(p.top) suggest a `let` instead of `.clone()`.
    let d5 = pkg("alias");
    fs::write(
        d5.join("src/main.slime"),
        "struct Pile { top: i32, list: Vec<i32> }\nimpl Pile { fn add(mut self, n: i32) { self.list.push(n) } }\nfn put(mut p: Pile, n: i32) { p.list.push(n) }\nfn next(p: Pile) -> i32 { p.top + 1 }\nfn main() -> i32 {\n    let mut p = Pile { top: 1, list: Vec.new() }\n    put(mut p, p.top + 1)\n    put(mut p, next(p))\n    p.add(p.top)\n    0\n}\n",
    )
    .expect("write test fixture");
    let o5 = Command::new(slime_bin()).current_dir(&d5).args(["check", "."]).output().expect("run Slime command");
    let e5 = String::from_utf8_lossy(&o5.stderr);
    assert!(!o5.status.success());
    assert!(e5.contains("let") && !e5.contains(".clone()"), "{e5}");
    let _ = fs::remove_dir_all(&d5);

    // 6. Reserved words used as struct fields give one error each and `slime fix` leaves file intact.
    let d6 = pkg("reserved_fields");
    let src6 = "struct Line { fn: i32, let: i32 }\nfn main() -> i32 { 0 }\n";
    fs::write(d6.join("src/main.slime"), src6).expect("write test fixture");
    let o6 = Command::new(slime_bin()).current_dir(&d6).args(["check", "."]).output().expect("run Slime command");
    let e6 = String::from_utf8_lossy(&o6.stderr);
    assert!(!o6.status.success());
    assert_eq!(e6.matches("error[").count(), 2, "{e6}");
    let _ = Command::new(slime_bin()).current_dir(&d6).args(["fix", "."]).output().expect("run Slime command");
    assert_eq!(fs::read_to_string(d6.join("src/main.slime")).expect("read fixture source"), src6);
    let _ = fs::remove_dir_all(&d6);

    // 7. `?` conversion hint uses Slime's actual `impl From for Dst` syntax.
    let d7 = pkg("from_hint");
    fs::write(
        d7.join("src/main.slime"),
        "struct E1 {}\nstruct E2 {}\nfn inner() -> Result<i32, E1> { Err(E1 {}) }\nfn outer() -> Result<i32, E2> { let x = inner()?\n Ok(x) }\nfn main() -> i32 { 0 }\n",
    )
    .expect("write test fixture");
    let o7 = Command::new(slime_bin()).current_dir(&d7).args(["check", "."]).output().expect("run Slime command");
    let e7 = String::from_utf8_lossy(&o7.stderr);
    assert!(!o7.status.success());
    assert!(e7.contains("implement `From` for `E2` with `fn from(e: E1) -> E2`"), "{e7}");
    let _ = fs::remove_dir_all(&d7);
}

#[test]
fn glob_shadowing_mod_fn_namespace_and_ambiguous_import_diagnostics() {
    // 1. Local fn wins over glob import.
    let d1 = pkg("glob_local");
    fs::write(d1.join("src/one.slime"), "pub fn hem(x: i32) -> i32 { x + 2 }\n").expect("write test fixture");
    fs::write(
        d1.join("src/main.slime"),
        "mod one\nuse crate.one.*\nfn hem(x: i32) -> i32 { x + 1 }\nfn main() -> i32 { hem(1) - 2 }\n",
    )
    .expect("write test fixture");
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .current_dir(&d1)
            .args(["run", ".", "--backend", backend, "--no-record"])
            .output()
            .expect("run Slime command");
        assert!(out.status.success(), "{backend}: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "0", "{backend}");
    }
    let _ = fs::remove_dir_all(&d1);

    // 2. Module and imported function share a name in separate namespaces.
    let d2 = pkg("mod_fn");
    fs::write(d2.join("src/bench.slime"), "pub fn bench(x: i32) -> i32 { x + 2 }\n").expect("write test fixture");
    fs::write(
        d2.join("src/main.slime"),
        "mod bench\nuse crate.bench.{bench}\nfn main() -> i32 { bench(1) - 3 }\n",
    )
    .expect("write test fixture");
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .current_dir(&d2)
            .args(["run", ".", "--backend", backend, "--no-record"])
            .output()
            .expect("run Slime command");
        assert!(out.status.success(), "{backend}: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "0", "{backend}");
    }
    let _ = fs::remove_dir_all(&d2);

    // 3. Genuine explicit import collision shows second definition and no bogus "did you mean".
    let d3 = pkg("ambig");
    fs::write(d3.join("src/a.slime"), "pub fn clash() -> i32 { 1 }\n").expect("write test fixture");
    fs::write(d3.join("src/b.slime"), "pub fn clash() -> i32 { 2 }\n").expect("write test fixture");
    fs::write(
        d3.join("src/main.slime"),
        "mod a\nmod b\nuse crate.a.{clash}\nuse crate.b.{clash}\nfn main() -> i32 { clash() }\n",
    )
    .expect("write test fixture");
    let o3 = Command::new(slime_bin()).current_dir(&d3).args(["check", "."]).output().expect("run Slime command");
    let e3 = String::from_utf8_lossy(&o3.stderr);
    assert!(!o3.status.success());
    assert!(e3.contains("already defined") || e3.contains("previous definition"), "{e3}");
    assert!(!e3.contains("did you mean"), "{e3}");
    let _ = fs::remove_dir_all(&d3);
}

#[test]
fn shader_manifest_keeps_readable_source_name_in_submodule() {
    let dir = pkg("shader_name");
    fs::write(
        dir.join("src/ui.slime"),
        "@gpu(fragment)\npub fn ui_f(@location(0) uv: vec2) -> @location(0) vec4 {\n    vec4(uv.x, uv.y, 0.0, 1.0)\n}\n",
    )
    .expect("write test fixture");
    fs::write(
        dir.join("src/main.slime"),
        "mod ui\nuse crate.ui.{ui_f}\nfn main() -> i32 { 0 }\n",
    )
    .expect("write test fixture");
    let out = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["build", ".", "--target", "web", "--emit-shaders", "--out", "sh"])
        .output()
        .expect("run Slime command");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let mut found = false;
    for entry in fs::read_dir(dir.join("sh")).expect("list generated files") {
        let p = entry.expect("read directory entry").path();
        if p.extension().and_then(|e| e.to_str()) == Some("json") {
            let text = fs::read_to_string(&p).expect("read fixture source");
            if text.contains("\"entry_points\"") {
                assert!(text.contains("\"source_name\":\"ui_f\""), "mangled source_name:\n{text}");
                found = true;
            }
        }
    }
    assert!(found, "no shader manifest json emitted");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn safe_autofixes_produce_compiling_code() {
    let cases = [
        ("colon", "enum Mode { A, B }\nfn main() -> i32 { let _ = Mode::A\n 0 }\n"),
        ("mut_arg", "fn bump(mut x: i32) { x += 1 }\nfn main() -> i32 { let mut n = 0\n bump(n)\n n }\n"),
        ("let_mut", "fn main() -> i32 { let x = 0\n x = 1\n x }\n"),
        ("case_bool", "fn main() -> i32 { if True { 0 } else { 1 } }\n"),
        ("alias_push", "fn main() -> i32 { let mut v: Vec<i32> = Vec.new()\n v.append(1)\n v.len().to_i32() - 1 }\n"),
    ];
    for (name, src) in cases {
        let dir = pkg(&format!("autofix_{name}"));
        fs::write(dir.join("src/main.slime"), src).expect("write test fixture");
        let fix = Command::new(slime_bin()).current_dir(&dir).args(["fix", "."]).output().expect("run Slime command");
        assert!(fix.status.success(), "{name}: {}\n{}", String::from_utf8_lossy(&fix.stdout), String::from_utf8_lossy(&fix.stderr));
        let check = Command::new(slime_bin()).current_dir(&dir).args(["check", "."]).output().expect("run Slime command");
        assert!(check.status.success(), "{name} check after fix failed:\n{}", String::from_utf8_lossy(&check.stderr));
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn fuzz_mutated_programs_never_crash() {
    let count: usize = std::env::var("SLIME_FUZZ_COUNT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(5_000);
    let seeds = [
        "// c\nfn why() -> i32 { 7 }\nfn main() -> i32 { println(\"{why()}\")\n 0 }\n",
        "struct P { a: i32, b: Vec<String> }\nfn f(mut p: P, x: i32) { p.b.push(String.from(\"ok\")) }\n",
        "enum E { A(i32), B }\nfn g(e: E) -> i32 { match e { E.A(n) => n, E.B => 0 } }\n",
        "trait T { fn run(self) -> i32 }\nimpl T for i32 { fn run(self) -> i32 { self } }\n",
        "fn main() -> i32 { let mut v: Vec<i32> = Vec.new()\n for i in 0..3 { v.push(i) }\n v.len().to_i32() }\n",
        "fn h<X>(x: X) -> X { x }\nfn main() -> i32 { h(42) }\n",
        "@copy struct V { x: f32, y: f32 }\nfn m(a: V, b: V) -> f32 { a.x * b.x + a.y * b.y }\n",
        "struct Line { take: i32, test: i32 }\nfn main() -> i32 { println(\"a\\n{1 + 2}\")\n 0 }\n",
        "extern \"c\" fn slime_mut_address(mut d: [u8]) -> usize\nfn f(mut v: Vec<u8>) -> usize { slime_mut_address(mut v) }\n",
    ];
    let tokens = ["{", "}", "(", ")", "[", "]", "+", "-", "*", "/", ":", "::", ".", ",", "?", "mut", "take", "fn", "match", "for", "let", "if", "else", "return", "String", "Vec", "Option", "Result", "\"{a()}\"", "0", "1", "a", "B", "\n"];
    let mut rng = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    for i in 0..count {
        let mut s = seeds[i % seeds.len()].to_owned();
        let edits = 1 + (next() % 4) as usize;
        for _ in 0..edits {
            let bytes = s.as_bytes();
            if bytes.is_empty() {
                break;
            }
            let pos = (next() as usize) % bytes.len();
            if !s.is_char_boundary(pos) {
                continue;
            }
            match next() % 4 {
                0 => {
                    let end = (pos + 1 + (next() as usize) % 6).min(s.len());
                    if s.is_char_boundary(end) {
                        s.drain(pos..end);
                    }
                }
                1 => {
                    let tok = tokens[(next() as usize) % tokens.len()];
                    s.insert_str(pos, tok);
                }
                2 => {
                    let end = (pos + 1 + (next() as usize) % 4).min(s.len());
                    if s.is_char_boundary(end) {
                        let tok = tokens[(next() as usize) % tokens.len()];
                        s.replace_range(pos..end, tok);
                    }
                }
                _ => {
                    s.push_str(tokens[(next() as usize) % tokens.len()]);
                }
            }
        }
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = slime_lower::compile_to_mir("fuzz", &s);
        }));
        assert!(res.is_ok(), "compiler panicked on fuzz input #{i}:\n{s}");
    }
}
