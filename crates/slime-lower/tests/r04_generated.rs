//! Deterministic R04 variant matrix: 200 valid reborrow/break/sort programs and
//! their unsafe twins, checked and lowered through verified MIR.
use slime_check::PointerWidth;
use slime_lower::{compile_to_mir_for_target, verify_mir, BuildProfile};

fn compile(src: &str) -> Result<(), Vec<String>> {
    let mut mir = compile_to_mir_for_target("r04_generated", src, BuildProfile::Release, PointerWidth::W64)
        .map_err(|diags| diags.iter().filter_map(|d| d.code.as_ref().map(|c| c.as_str().to_owned())).collect::<Vec<_>>())?;
    verify_mir(&mut mir).map_err(|diags| diags.iter().map(|d| d.code.as_ref().map_or("?", |c| c.as_str()).to_owned()).collect())
}

fn loop_variant(i: usize) -> String {
    let name = format!("loop_case_{i}");
    let local = format!("r{i}");
    let alias = format!("alias{i}");
    let depth = i % 4;
    let nested = {
        let mut s = String::new();
        for _ in 0..depth {
            s.push_str("{\n");
        }
        s.push_str("break o\n");
        for _ in 0..depth {
            s.push_str("}\n");
        }
        s
    };
    let body = match i % 5 {
        0 => format!("let {local} = loop {{\n{nested}}}\n{local}"),
        1 => format!(
            "let {local} = loop {{\nif flag {{\nbreak o\n}} else {{\nbreak o\n}}\n}}\n{local}"
        ),
        2 => format!(
            "let {alias} = o\nlet {local} = loop {{\nbreak {alias}\n}}\n{local}"
        ),
        3 => format!(
            "let {local} = loop {{\nif flag {{\ncontinue\n}}\nbreak o\n}}\n{local}"
        ),
        _ => format!(
            "let {local} = loop {{\nlet _ = flag\n{nested}}}\n{local}"
        ),
    };
    format!("fn {name}(o: str, flag: bool) -> str {{\n{body}\n}}\n")
}

fn sort_variant(i: usize) -> String {
    let rev = format!("Rev{i}");
    let row = format!("Row{i}");
    let team = format!("Team{i}");
    let doc = format!("Doc{i}");
    let repo = format!("Repo{i}");
    let base = 10 + (i as i32 % 7) * 3;
    let mk = format!(
        "fn make_items_{i}() -> Vec<{rev}> {{\n    let mut v: Vec<{rev}> = Vec.new()\n    v.push({rev} {{ bytes: {b}, tag: 1, note: String.from(\"a{i}\") }})\n    v.push({rev} {{ bytes: 10, tag: 2, note: String.from(\"b{i}\") }})\n    v.push({rev} {{ bytes: 20, tag: 3, note: String.from(\"c{i}\") }})\n    v\n}}\n",
        b = base,
    );
    let defs = format!(
        "struct {rev} {{ bytes: i32, tag: i32, note: String }}\nstruct {row} {{ items: Vec<{rev}>, score: i32 }}\nstruct {doc} {{ revisions: Vec<{rev}> }}\nstruct {team} {{ names: Vec<String>, docs: Map<String, {doc}> }}\nstruct {repo} {{ teams: Map<String, {team}> }}\n{mk}"
    );
    let body = match i % 5 {
        0 => {
            let k = i % 2;
            format!(
                "pub fn run_{i}() -> i32 {{\n    let mut rows: Vec<{row}> = Vec.new()\n    rows.push({row} {{ items: make_items_{i}(), score: 0 }})\n    rows.push({row} {{ items: make_items_{i}(), score: 1 }})\n    rows[{k}].items.sort_by(|a, b| a.bytes < b.bytes)\n    rows[{k}].items[0].tag\n}}\n"
            )
        }
        1 => {
            let k = i % 2;
            format!(
                "pub fn run_{i}() -> i32 {{\n    let mut rows: Vec<{row}> = Vec.new()\n    rows.push({row} {{ items: make_items_{i}(), score: 0 }})\n    rows.push({row} {{ items: make_items_{i}(), score: 1 }})\n    match rows.get_mut({k}usize) {{\n    Some(mut row) => {{ row.items.sort_by(|a, b| a.bytes < b.bytes) }}\n    None => {{}}\n    }}\n    rows[{k}].items[0].tag\n}}\n"
            )
        }
        2 => format!(
            "pub fn run_{i}() -> i32 {{\n    let mut rows: Vec<{row}> = Vec.new()\n    rows.push({row} {{ items: make_items_{i}(), score: 0 }})\n    match rows.first_mut() {{\n    Some(mut row) => {{ row.items.sort_by(|a, b| a.bytes < b.bytes) }}\n    None => {{}}\n    }}\n    rows[0].items[0].tag\n}}\n"
        ),
        3 => format!(
            "pub fn run_{i}() -> i32 {{\n    let mut rows: Vec<{row}> = Vec.new()\n    rows.push({row} {{ items: make_items_{i}(), score: 0 }})\n    for mut row in rows {{\n    row.items.sort_by(|a, b| a.bytes < b.bytes)\n    }}\n    rows[0].items[0].tag\n}}\n"
        ),
        _ => format!(
            "pub fn run_{i}() -> i32 {{\n    let mut docs: Map<String, {doc}> = Map.new()\n    docs.insert(String.from(\"d{i}\"), {doc} {{ revisions: make_items_{i}() }})\n    let mut teams: Map<String, {team}> = Map.new()\n    teams.insert(String.from(\"t{i}\"), {team} {{ names: Vec.new(), docs: docs }})\n    let mut repo = {repo} {{ teams: teams }}\n    match repo.teams.get_mut(\"t{i}\") {{\n    Some(mut t) => match t.docs.get_mut(\"d{i}\") {{\n        Some(mut d) => {{ d.revisions.sort_by(|a, b| a.bytes < b.bytes) }}\n        None => {{}}\n    }},\n    None => {{}}\n    }}\n    match repo.teams.get(\"t{i}\") {{\n    Some(t) => match t.docs.get(\"d{i}\") {{\n        Some(d) => d.revisions[0].tag,\n        None => -1\n    }},\n    None => -1\n    }}\n}}\n"
        ),
    };
    format!("{defs}{body}")
}

fn loop_unsafe_variant(i: usize) -> String {
    let owned = format!("owned{i}");
    let alias = format!("alias{i}");
    let nested = if i % 2 == 0 {
        format!("break {owned}.as_str()")
    } else {
        format!("let {alias} = {owned}.as_str()\nbreak {alias}")
    };
    format!(
        "fn bad_loop_{i}() -> str {{\n    let {owned} = String.from(\"value{i}\")\n    let r = loop {{\n    {nested}\n    }}\n    r\n}}\n"
    )
}

fn sort_unsafe_variant(i: usize) -> String {
    let row = format!("BadRow{i}");
    let rev = format!("BadRev{i}");
    if i % 2 == 0 {
        format!(
            "struct {rev} {{ bytes: i32 }}\nstruct {row} {{ items: Vec<{rev}> }}\npub fn bad_sort_{i}() -> i32 {{\n    let mut rows: Vec<{row}> = Vec.new()\n    rows.push({row} {{ items: Vec.new() }})\n    let view = rows[0].items.as_slice()\n    let moved = rows\n    view.len().to_i32() + moved.len().to_i32()\n}}\n"
        )
    } else {
        format!(
            "fn pair_{i}(mut a: [u32], mut b: [u32]) {{}}\npub fn bad_sort_{i}(mut m: [u32]) {{\n    pair_{i}(mut m[0usize..=2usize], mut m[2usize..4usize])\n}}\n"
        )
    }
}

#[test]
fn two_hundred_generated_valid_variants_are_accepted() {
    let mut failures = Vec::new();
    for i in 0..100 {
        let source = loop_variant(i);
        if let Err(err) = compile(&source) {
            failures.push((format!("loop variant {i}: {err:?}"), source));
        }
    }
    for i in 0..100 {
        let source = sort_variant(i);
        if let Err(err) = compile(&source) {
            failures.push((format!("sort variant {i}: {err:?}"), source));
        }
    }
    assert!(
        failures.is_empty(),
        "{} generated variants failed; first: {:?}\n{}",
        failures.len(),
        failures.first().map(|(m, _)| m.as_str()),
        failures.first().map(|(_, s)| s.as_str()).unwrap_or("")
    );
}

#[test]
fn generated_unsafe_twins_remain_rejected() {
    let mut accepted = Vec::new();
    let mut wrong_reason = Vec::new();
    for i in 0..40 {
        let loop_source = loop_unsafe_variant(i);
        match compile(&loop_source) {
            Ok(()) => accepted.push(format!("loop unsafe {i}\n{loop_source}")),
            Err(codes) if !codes.iter().any(|c| c == "E0409") => {
                wrong_reason.push(format!("loop unsafe {i}: {codes:?}\n{loop_source}"));
            }
            Err(_) => {}
        }
        let sort_source = sort_unsafe_variant(i);
        match compile(&sort_source) {
            Ok(()) => accepted.push(format!("sort unsafe {i}\n{sort_source}")),
            Err(codes) if !codes.iter().any(|c| matches!(c.as_str(), "E0404" | "E0409")) => {
                wrong_reason.push(format!("sort unsafe {i}: {codes:?}\n{sort_source}"));
            }
            Err(_) => {}
        }
    }
    assert!(accepted.is_empty(), "unsafe variants were accepted: {}", accepted.join("\n---\n"));
    assert!(wrong_reason.is_empty(), "unsafe variants failed for the wrong reason: {}", wrong_reason.join("\n---\n"));
}
