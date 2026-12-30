//! CLI proof for `slime expand`: standalone formatted output that compiles and
//! passes `slime fmt --check`, `slime check`, and `slime run` on its own, plus
//! `--origins`, `--sizes`, and `--json` reporting.

use std::fs;
use std::process::Command;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

#[test]
fn slime_expand_emits_standalone_formatted_runnable_code_with_origins_and_sizes() {
    let dir = std::env::temp_dir().join(format!("slime_l08_expand_cli_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let input = dir.join("input.slime");
    let output = dir.join("expanded.slime");
    fs::write(
        &input,
        r#"
@derive_fn
fn derive_eq(info: TypeInfo) -> Items {
    let mut out = items_new()
    let mut body = Vec.new()
    let acc = hyg("acc")
    body.push("let mut {acc} = true")
    let mut i = 0usize
    while i < info.fields.len() {
        let fname = info.fields[i].name.as_str()
        body.push("if self.{fname} != other.{fname} {{ {acc} = false }}")
        i += 1usize
    }
    body.push("{acc}")
    let mut ps = Vec.new()
    ps.push(param("self", ""))
    ps.push(param("other", info.name.as_str()))
    out.items.push(item_method(info.name.as_str(), "eq", true, ps, "bool", body, ""))
    out
}

@derive(derive_eq)
@copy
struct Point {
    x: i32,
    y: i32,
}

pub fn main() -> i32 {
    let a = Point { x: 3i32, y: 4i32 }
    let b = Point { x: 3i32, y: 4i32 }
    let c = Point { x: 3i32, y: 5i32 }
    if a.eq(b) && !a.eq(c) { 11i32 } else { 0i32 }
}
"#,
    )
    .expect("write input");

    let exp = Command::new(slime_bin())
        .args([
            "expand",
            input.to_str().expect("utf8 path"),
            "--out",
            output.to_str().expect("utf8 path"),
            "--origins",
            "--sizes",
        ])
        .output()
        .expect("run slime expand");
    assert!(
        exp.status.success(),
        "slime expand failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&exp.stdout),
        String::from_utf8_lossy(&exp.stderr)
    );
    let stderr = String::from_utf8_lossy(&exp.stderr);
    assert!(stderr.contains("origin: derive(derive_eq) on Point -> eq"), "{stderr}");
    assert!(stderr.contains("sizes: items=1"), "{stderr}");

    let expanded_src = fs::read_to_string(&output).expect("read expanded");
    assert!(!expanded_src.contains("@derive_fn"));
    assert!(!expanded_src.contains("@derive(derive_eq)"));

    let fmt = Command::new(slime_bin())
        .args(["fmt", "--check", output.to_str().expect("utf8 path")])
        .output()
        .expect("fmt check");
    assert!(fmt.status.success(), "expanded file must pass fmt --check: {:?}", fmt);

    let chk = Command::new(slime_bin())
        .args(["check", output.to_str().expect("utf8 path")])
        .output()
        .expect("check");
    assert!(chk.status.success(), "expanded file must pass check: {:?}", chk);

    let run = Command::new(slime_bin())
        .args(["run", output.to_str().expect("utf8 path")])
        .output()
        .expect("run");
    assert!(run.status.success(), "expanded file must run: {:?}", run);
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "11");

    let json = Command::new(slime_bin())
        .args(["expand", input.to_str().expect("utf8 path"), "--target", "web", "--json"])
        .output()
        .expect("expand json");
    assert!(json.status.success(), "expand --json failed: {:?}", json);
    let jtxt = String::from_utf8_lossy(&json.stdout);
    assert!(jtxt.contains("\"expanded\":true"), "{jtxt}");
    assert!(jtxt.contains("\"origins\":["), "{jtxt}");
    assert!(jtxt.contains("\"stats\":{"), "{jtxt}");

    // `slime check` directly on the unexpanded file must also succeed via `SlimeDb::check_once`.
    let unexp_chk = Command::new(slime_bin())
        .args(["check", input.to_str().expect("utf8 path")])
        .output()
        .expect("check unexpanded");
    assert!(
        unexp_chk.status.success(),
        "slime check on @derive_fn source must pass: stdout={} stderr={}",
        String::from_utf8_lossy(&unexp_chk.stdout),
        String::from_utf8_lossy(&unexp_chk.stderr)
    );

    // `slime check` on a bad generated field must blame the original field line.
    let bad = dir.join("bad.slime");
    fs::write(
        &bad,
        r#"@derive_fn
fn bad_gen(info: TypeInfo) -> Items {
    let mut out = items_new()
    let fname = info.fields[0usize].name.as_str()
    let mut body = Vec.new()
    body.push("self.{fname} + 1i32")
    let mut ps = Vec.new()
    ps.push(param("self", ""))
    out.items.push(item_method(info.name.as_str(), "inc", true, ps, "i32", body, fname))
    out
}
@derive(bad_gen)
struct BadRec {
    label: String,
}
"#,
    )
    .expect("write bad");
    let bad_chk = Command::new(slime_bin())
        .args(["check", bad.to_str().expect("utf8 path"), "--json"])
        .output()
        .expect("check bad");
    assert_eq!(bad_chk.status.code(), Some(1), "bad generated field must fail check");
    let bad_out = String::from_utf8_lossy(&bad_chk.stdout);
    assert!(
        bad_out.contains("derive(bad_gen)") && bad_out.contains("BadRec"),
        "diagnostic must blame @derive(bad_gen) on BadRec: {bad_out}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn slime_expand_all_five_derives_standalone() {
    let dir = std::env::temp_dir().join(format!("slime_l08_expand5_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let input = dir.join("five.slime");
    let output = dir.join("five_expanded.slime");
    fs::write(
        &input,
        r#"
derive fn derive_eq(info: TypeInfo) -> Items {
    let mut out = items_new()
    let mut body = Vec.new()
    let acc = hyg("acc")
    body.push("let mut {acc} = true")
    let mut i = 0usize
    while i < info.fields.len() {
        let fname = info.fields[i].name.as_str()
        body.push("if self.{fname} != other.{fname} {{ {acc} = false }}")
        i += 1usize
    }
    body.push("{acc}")
    let mut ps = Vec.new()
    ps.push(param("self", ""))
    ps.push(param("other", info.name.as_str()))
    out.items.push(item_method(info.name.as_str(), "eq", true, ps, "bool", body, ""))
    out
}

derive fn derive_json(info: TypeInfo) -> Items {
    let mut out = items_new()
    let mut body = Vec.new()
    let buf = hyg("buf")
    body.push(String.from("let mut {buf} = String.from(\"{{{{\")"))
    let mut i = 0usize
    while i < info.fields.len() {
        let fname = info.fields[i].name.as_str()
        let fty = info.fields[i].ty.as_str()
        if i > 0usize {
            body.push("{buf}.push_str(\",\")")
        }
        body.push("{buf}.push_str(\"\\\"{fname}\\\":\")")
        if fty == "String" {
            body.push("{buf}.push_str(\"\\\"\")")
            body.push("{buf}.push_str(self.{fname}.as_str())")
            body.push("{buf}.push_str(\"\\\"\")")
        } else {
            let mut s = buf.clone()
            s.push_str(".push_str(\"{{self.")
            s.push_str(fname)
            s.push_str("}}\")")
            body.push(s)
        }
        i += 1usize
    }
    body.push("{buf}.push_str(\"}}}}\")")
    body.push("{buf}")
    let mut ps = Vec.new()
    ps.push(param("self", ""))
    out.items.push(item_method(info.name.as_str(), "to_json", true, ps, "String", body, ""))
    out
}

derive fn derive_sql(info: TypeInfo) -> Items {
    let mut out = items_new()
    let mut ddl = String.from("CREATE TABLE ")
    ddl.push_str(info.name.as_str())
    ddl.push_str(" (")
    let mut i = 0usize
    while i < info.fields.len() {
        if i > 0usize {
            ddl.push_str(", ")
        }
        ddl.push_str(info.fields[i].name.as_str())
        if info.fields[i].ty.as_str() == "String" {
            ddl.push_str(" TEXT")
        } else {
            ddl.push_str(" INTEGER")
        }
        i += 1usize
    }
    ddl.push_str(")")
    out.items.push(item_const("{info.name}_SQL_DDL", true, "str", "\"{ddl}\"", ""))
    out
}

derive fn derive_cli(info: TypeInfo) -> Items {
    let mut out = items_new()
    let mut body = Vec.new()
    let idx = hyg("i")
    body.push("let mut {idx} = 0usize")
    body.push("while {idx} < args.len() {{")
    body.push("if let Some((k, v)) = args[{idx}].split_once(\"=\") {{")
    let mut i = 0usize
    while i < info.fields.len() {
        let fname = info.fields[i].name.as_str()
        let fty = info.fields[i].ty.as_str()
        body.push("if k == \"{fname}\" {{")
        if fty == "i32" {
            body.push("let Ok(parsed) = v.parse.<i32>() else {{ return false }}")
            body.push("self.{fname} = parsed")
        } else if fty == "String" {
            body.push("self.{fname} = v.to_string()")
        }
        body.push("}}")
        i += 1usize
    }
    body.push("}}")
    body.push("{idx} += 1usize")
    body.push("}}")
    body.push("true")
    let mut ps = Vec.new()
    ps.push(mut_param("self", ""))
    ps.push(param("args", "[str]"))
    out.items.push(item_method(info.name.as_str(), "apply_cli", true, ps, "bool", body, ""))
    out
}

derive fn derive_sm(info: TypeInfo) -> Items {
    let mut out = items_new()
    let mut body = Vec.new()
    body.push(String.from("match self {{"))
    let mut i = 0usize
    while i < info.variants.len() {
        let vname = info.variants[i].name.as_str()
        let next_idx = if i + 1usize < info.variants.len() { i + 1usize } else { i }
        let nvname = info.variants[next_idx].name.as_str()
        body.push("    .{vname} => {info.name}.{nvname},")
        i += 1usize
    }
    body.push("}}")
    let mut ps = Vec.new()
    ps.push(param("self", ""))
    out.items.push(item_method(info.name.as_str(), "next_state", true, ps, info.name.as_str(), body, ""))
    out
}

@derive(derive_eq, derive_json, derive_sql, derive_cli)
struct Opts {
    name: String,
    count: i32,
}

@derive(derive_sm)
@copy
enum Phase {
    Start,
    Done,
}

pub fn main() -> i32 {
    let mut a = Opts { name: String.from("a"), count: 1i32 }
    let b = Opts { name: String.from("a"), count: 1i32 }
    if !a.eq(b) { return 1i32 }
    if !a.apply_cli(["name=ok", "count=7"]) { return 2i32 }
    if a.to_json().as_str() != "{\"name\":\"ok\",\"count\":7}" { return 3i32 }
    if Opts_SQL_DDL != "CREATE TABLE Opts (name TEXT, count INTEGER)" { return 4i32 }
    let p = Phase.Start.next_state()
    match p {
        .Done => 77i32,
        .Start => 5i32,
    }
}
"#,
    )
    .expect("write five.slime");

    let exp = Command::new(slime_bin())
        .args([
            "expand",
            input.to_str().expect("utf8 path"),
            "--out",
            output.to_str().expect("utf8 path"),
            "--origins",
            "--sizes",
        ])
        .output()
        .expect("expand five");
    assert!(exp.status.success(), "expand failed: {}", String::from_utf8_lossy(&exp.stderr));
    let fmt = Command::new(slime_bin())
        .args(["fmt", "--check", output.to_str().expect("utf8 path")])
        .output()
        .expect("fmt five");
    assert!(fmt.status.success(), "fmt --check failed: {:?}", fmt);
    let chk = Command::new(slime_bin())
        .args(["check", output.to_str().expect("utf8 path")])
        .output()
        .expect("check five");
    assert!(chk.status.success(), "check failed: {}", String::from_utf8_lossy(&chk.stderr));
    let run = Command::new(slime_bin())
        .args(["run", output.to_str().expect("utf8 path")])
        .output()
        .expect("run five");
    assert!(run.status.success(), "run failed: {}", String::from_utf8_lossy(&run.stderr));
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "77");
    let _ = fs::remove_dir_all(&dir);
}
