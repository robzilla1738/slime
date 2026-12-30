//! Moving an owner must fail at the transfer, even when its only remaining user
//! is a view into an element. Check invalid sources without executing them.
use slime_lsp::json::{parse_json, JsonValue};
use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

const REPRO: &str = r#"struct R { name: String }
pub fn main() {
    let mut v: Vec<R> = Vec.new()
    v.push(R { name: "alpha alpha alpha alpha alpha" })
    let s = v[0].name.as_str()
    let mut w = v
    w.clear()
    let mut z: Vec<String> = Vec.new()
    for i in 0..20 { z.push("omega omega omega omega {i}") }
    println(s)
    println(z.len())
}
"#;

fn check(source: &str, expected: &[(&str, u64)]) -> Result<PathBuf, Box<dyn Error>> {
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let seq = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    // Two tests in this binary run concurrently; Windows SystemTime resolution
    // can return the same nonce, so the process-local counter keeps paths unique.
    let path = std::env::temp_dir().join(format!(
        "owner-moves-{}-{nonce}-{seq}.slime",
        std::process::id()
    ));
    fs::write(&path, source)?;
    let output = Command::new(env!("CARGO_BIN_EXE_slime"))
        .arg("check")
        .arg(&path)
        .arg("--json")
        .output()?;
    let diagnostics = parse_json(std::str::from_utf8(&output.stdout)?)?;
    let mut errors = Vec::new();
    for item in diagnostics.as_array().expect("diagnostics array") {
        if item.get("severity").and_then(JsonValue::as_str) != Some("error") {
            continue;
        }
        let code = item
            .get("code")
            .and_then(JsonValue::as_str)
            .expect("error code");
        let line = item
            .get("primary_span")
            .and_then(|span| span.get("start_line"))
            .and_then(JsonValue::as_u64)
            .expect("primary line");
        errors.push((code, line));
    }
    let missing: Vec<_> = expected
        .iter()
        .filter(|error| !errors.contains(error))
        .collect();
    // Invalidation can also be diagnosed at the use. A captured owner's move
    // may additionally trigger ordinary exclusivity at the same location.
    let unexpected: Vec<_> = errors
        .iter()
        .filter(|&&(code, line)| {
            !expected.contains(&(code, line))
                && !(code == "E0409" && !expected.is_empty())
                && !(code == "E0404" && expected.contains(&("E0421", line)))
        })
        .collect();
    assert!(
        missing.is_empty()
            && unexpected.is_empty()
            && output.status.code() == Some(i32::from(!expected.is_empty())),
        "missing {missing:?}, unexpected {unexpected:?}\n{source}\n{output:?}"
    );
    Ok(path)
}

#[test]
fn moving_the_indexed_record_owner_before_clear() -> Result<(), Box<dyn Error>> {
    check(REPRO, &[("E0404", 6)])?;
    let after_use = REPRO
        .replace("    println(s)\n", "")
        .replace("    let mut w", "    println(s)\n    let mut w");
    let positive = after_use.replace(
        "    w.clear()",
        "    println(w[0].name.as_str())\n    w.clear()\n    println(w.len())",
    );
    let file = check(&positive, &[])?;
    for backend in ["vm", "jit", "native"] {
        let output = Command::new(env!("CARGO_BIN_EXE_slime"))
            .arg("run")
            .arg(&file)
            .args(["--backend", backend, "--no-record"])
            .output()?;
        assert!(output.status.success(), "{backend}: {output:?}");
        let original = "alpha alpha alpha alpha alpha";
        assert_eq!(
            String::from_utf8(output.stdout)?
                .lines()
                .collect::<Vec<_>>(),
            [original, original, "0", "20"],
            "{backend}"
        );
    }
    Ok(())
}

enum View {
    Text,
    OptionalRow,
}

// Each function has its own owner. Batch all transfer forms for one source
// into two CLI invocations so every diagnostic still has a distinct line.
fn transfers(ty: &str, setup: &str, view: View, end: &str) -> Result<(), Box<dyn Error>> {
    let header = format!(
        "struct R {{ name: String }}\nenum Entry {{ Named(String) }}\n\
         struct Holder {{ value: {ty} }}\nfn consume(take value: {ty}) {{}}\n"
    );
    let mut bad = header.clone();
    let mut good = header;
    let mut expected = Vec::new();
    // A scoped child can capture str. Keep Option<view R> in the parent
    // and lend the child only a view of the selected field.
    let (read, project) = match view {
        View::Text => ("text.len()", ""),
        View::OptionalRow => (
            "match row { Some(r) => r.name.len(), None => 0usize }",
            "let text = match row { Some(r) => r.name.as_str(), None => \"\" }\n",
        ),
    };
    let observe = format!("let count = {read}");
    let spawn = "spawn { let count = text.len() }";
    let mut pair = |name: &str, before: &str, transfer: &str, after: &str, accepted: &str, code| {
        let returning = name == "return_owner";
        let signature = if returning {
            format!(" -> ({ty}, usize)")
        } else {
            String::new()
        };
        let fallback = if returning {
            "return (owner, 0usize)"
        } else {
            "return"
        };
        let start = format!(
            "fn {name}(){signature} {{\n{}\n",
            setup.replace("$fallback", fallback)
        );
        let finish = format!("\n{end}\n}}\n");
        bad.push_str(&start);
        bad.push_str(before);
        expected.push((code, bad.lines().count() as u64 + 1));
        bad.push_str(transfer);
        bad.push('\n');
        bad.push_str(after);
        bad.push_str(&finish);
        good.push_str(&start);
        good.push_str(accepted);
        good.push_str(&finish);
    };

    let constructor = ty.split('<').next().expect("owner type");
    let destination = format!("let mut moved: {ty} = {constructor}.new()\n");
    for (name, before, transfer) in [
        ("bind", "", "let moved = owner"),
        ("assign", destination.as_str(), "moved = owner"),
        ("argument", "", "consume(take owner)"),
        ("store", "", "let record = Holder { value: owner }"),
    ] {
        pair(
            name,
            before,
            transfer,
            &observe,
            &format!("{before}{observe}\n{transfer}"),
            "E0404",
        );
    }
    // The return expression evaluates the owner before reading the view.
    pair(
        "return_owner",
        "",
        &format!("return (owner, {read})"),
        "",
        &format!("{observe}\nreturn (owner, count)"),
        "E0404",
    );
    let after_join = format!("{project}tasks {{ {spawn} }}\nlet moved = owner");
    pair(
        "before_spawn",
        "",
        "let moved = owner",
        &format!("{project}tasks {{ {spawn} }}"),
        &after_join,
        "E0404",
    );
    pair(
        "during_spawn",
        &format!("{project}tasks {{ {spawn}\n"),
        "let moved = owner",
        "}",
        &after_join,
        "E0421",
    );
    pair(
        "consume_capture",
        "",
        "tasks { spawn { consume(take owner) } }",
        &observe,
        &format!("{project}tasks {{ {spawn} }}\nconsume(take owner)"),
        "E0421",
    );

    check(&good, &[])?;
    check(&bad, &expected)?;
    Ok(())
}

#[test]
fn string_owner_moves() -> Result<(), Box<dyn Error>> {
    for projection in [
        "owner.as_str()",
        "owner[0usize..2usize]",
        "owner.as_str()[0usize..2usize]",
    ] {
        let setup = format!("let owner = String.from(\"hello\")\nlet text = {projection}");
        transfers("String", &setup, View::Text, "")?;
    }
    Ok(())
}

#[test]
fn vector_and_map_owner_moves() -> Result<(), Box<dyn Error>> {
    for (collection, key, insert) in [
        ("Vec", "0usize", "push("),
        ("Map<i32, ", "1i32", "insert(1i32, "),
        ("Map<String, ", "\"key\"", "insert(String.from(\"key\"), "),
    ] {
        let owner = |element: &str, value: &str| {
            let (ty, constructor) = if collection == "Vec" {
                (format!("Vec<{element}>"), "Vec")
            } else {
                (format!("{collection}{element}>"), "Map")
            };
            let source =
                format!("let mut owner: {ty} = {constructor}.new()\nowner.{insert}{value})");
            (ty, source)
        };
        let (ty, setup) = owner("R", "R { name: String.from(\"hello\") }");
        let get = format!("owner.get({key})");
        transfers(
            &ty,
            &format!("{setup}\nlet row = {get}"),
            View::OptionalRow,
            "",
        )?;
        for binding in [
            format!("let text = owner[{key}].name.as_str()"),
            format!("let Some(row) = {get} else {{ $fallback }}\nlet text = row.name.as_str()"),
            format!("let text = match {get} {{ Some(r) => r.name.as_str(), None => \"\" }}"),
        ] {
            transfers(&ty, &format!("{setup}\n{binding}"), View::Text, "")?;
        }
        let (ty, setup) = owner("Entry", "Entry.Named(String.from(\"hello\"))");
        let matched =
            format!("{setup}\nmatch owner[{key}] {{ Entry.Named(s) => {{\nlet text = s.as_str()");
        transfers(&ty, &matched, View::Text, "} }")?;
    }
    Ok(())
}
