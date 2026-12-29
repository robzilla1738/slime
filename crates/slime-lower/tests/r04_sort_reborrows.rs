//! R04 regression coverage for reborrows, comparator arguments and stable sorts.
use std::process::Command;

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target, verify_mir, BuildProfile};
use slime_vm::{Value, Vm};

const SUPPLIED_SORT: &str = r#"
struct Revision { author: String, bytes: i32 }
struct Document { revisions: Vec<Revision> }
struct Team { docs: Map<String, Document> }
struct Repository { teams: Map<String, Team> }

fn reorder(mut repo: Repository, name: str, slug: str) {
    match repo.teams.get_mut(name) {
        Some(mut team) => match team.docs.get_mut(slug) {
            Some(mut doc) => { doc.revisions.sort_by(|a, b| a.bytes < b.bytes) }
            None => {}
        },
        None => {}
    }
}
"#;

const SUPPLIED_SORT_TEAM: &str = r#"
struct Team { names: Vec<String> }

pub fn main() {
    let mut teams: Vec<Team> = Vec.new()
    teams.push(Team { names: ["bo".to_string(), "al".to_string()] })
    for mut t in teams {
        t.names.sort_by(|a, b| a.len() < b.len())
    }
    println(teams[0].names[0])
}
"#;

fn compile(src: &str) -> slime_mir::Module {
    let mut mir = compile_to_mir_for_target("r04", src, BuildProfile::Release, PointerWidth::W64)
        .unwrap_or_else(|d| panic!("lower: {d:#?}"));
    verify_mir(&mut mir).unwrap_or_else(|d| panic!("mir: {d:#?}"));
    mir
}

#[test]
fn supplied_sorts_pass_check_lowering_and_mir_verification() {
    let _ = compile(SUPPLIED_SORT);
    let _ = compile(SUPPLIED_SORT_TEAM);
}

const SORT_REBORROWS: &str = r#"
struct Rev { bytes: i32, tag: i32, note: String }
struct Doc { revisions: Vec<Rev>, comments: Vec<i32> }
struct Bucket { revisions: Vec<Rev>, score: i32 }
struct Team { names: Vec<String>, docs: Map<String, Doc> }
struct Repository { teams: Map<String, Team> }

fn make_revs(first_bytes: i32) -> Vec<Rev> {
    let mut v: Vec<Rev> = Vec.new()
    v.push(Rev { bytes: first_bytes, tag: 1, note: String.from("one") })
    v.push(Rev { bytes: 10, tag: 2, note: String.from("two") })
    v.push(Rev { bytes: 20, tag: 3, note: String.from("three") })
    v.push(Rev { bytes: 10, tag: 4, note: String.from("four") })
    v
}

fn encode(v: view Vec<Rev>) -> i32 {
    let mut out = 0
    let mut i = 0usize
    let n = v.len()
    while i < n {
        out = out * 10 + v[i].tag
        i += 1usize
    }
    out
}

pub fn direct_index() -> i32 {
    let mut rows: Vec<Bucket> = Vec.new()
    rows.push(Bucket { revisions: make_revs(30), score: 0 })
    rows.push(Bucket { revisions: make_revs(15), score: 1 })
    rows[0].revisions.sort_by(|a, b| a.bytes < b.bytes)
    encode(rows[0].revisions)
}

pub fn via_get_mut() -> i32 {
    let mut rows: Vec<Bucket> = Vec.new()
    rows.push(Bucket { revisions: make_revs(30), score: 0 })
    rows.push(Bucket { revisions: make_revs(15), score: 1 })
    match rows.get_mut(1usize) {
        Some(mut row) => { row.revisions.sort_by(|a, b| a.bytes < b.bytes) }
        None => {}
    }
    encode(rows[1].revisions)
}

pub fn via_first_mut() -> i32 {
    let mut rows: Vec<Bucket> = Vec.new()
    rows.push(Bucket { revisions: make_revs(15), score: 0 })
    rows.push(Bucket { revisions: make_revs(30), score: 1 })
    match rows.first_mut() {
        Some(mut row) => { row.revisions.sort_by(|a, b| a.bytes < b.bytes) }
        None => {}
    }
    encode(rows[0].revisions)
}

pub fn via_iteration() -> i32 {
    let mut rows: Vec<Bucket> = Vec.new()
    rows.push(Bucket { revisions: make_revs(30), score: 0 })
    rows.push(Bucket { revisions: make_revs(15), score: 1 })
    for mut row in rows {
        row.revisions.sort_by(|a, b| a.bytes < b.bytes)
    }
    encode(rows[1].revisions) * 10000 + encode(rows[0].revisions)
}

pub fn via_nested_map() -> i32 {
    let mut docs: Map<String, Doc> = Map.new()
    docs.insert(String.from("spec"), Doc { revisions: make_revs(30), comments: Vec.new() })
    let mut team = Team { names: Vec.new(), docs: docs }
    let mut repo = Repository { teams: Map.new() }
    repo.teams.insert(String.from("platform"), team)
    match repo.teams.get_mut("platform") {
        Some(mut t) => match t.docs.get_mut("spec") {
            Some(mut d) => { d.revisions.sort_by(|a, b| a.bytes < b.bytes) }
            None => {}
        },
        None => {}
    }
    match repo.teams.get("platform") {
        Some(t) => match t.docs.get("spec") {
            Some(d) => encode(d.revisions),
            None => -1
        },
        None => -1
    }
}

pub fn team_names() -> i32 {
    let mut teams: Vec<Team> = Vec.new()
    teams.push(Team {
        names: ["ccc".to_string(), "bb".to_string(), "aa".to_string(),
                "dd".to_string(), "e".to_string()],
        docs: Map.new(),
    })
    for mut t in teams {
        t.names.sort_by(|a, b| a.len() < b.len())
    }
    let mut code = 0
    code = code * 10 + if teams[0].names[0] == "bb" { 1 } else { 0 }
    code = code * 10 + if teams[0].names[1] == "aa" { 1 } else { 0 }
    code = code * 10 + if teams[0].names[2] == "dd" { 1 } else { 0 }
    code = code * 10 + if teams[0].names[3] == "e" { 1 } else { 0 }
    code = code * 10 + if teams[0].names[4] == "ccc" { 1 } else { 0 }
    code
}

@copy struct Pair { a: i32, b: i32 }

fn bump(mut a: i32, mut b: i32) -> (i32, i32) {
    a += 10
    b += 1
    (a, b)
}

pub fn disjoint_fields() -> i32 {
    let mut p = Pair { a: 1, b: 2 }
    let (x, y) = bump(mut p.a, mut p.b)
    p.a * 1000 + p.b * 100 + x * 10 + y
}
"#;

#[test]
fn valid_sort_and_disjoint_variants_match_reference_on_all_backends() {
    let mir = compile(SORT_REBORROWS);
    let expected = [
        ("direct_index", 2413),
        ("via_get_mut", 2413),
        ("via_first_mut", 2413),
        ("via_iteration", 24132413),
        ("via_nested_map", 2431),
        ("team_names", 11111),
        ("disjoint_fields", 11321),
    ];

    let mut vm = Vm::new(&mir);
    for (name, value) in expected {
        assert_eq!(vm.call_by_name(name, vec![]), Ok(Value::I32(value)), "vm {name}");
    }

    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
    for (name, value) in expected {
        assert_eq!(
            jit.call_by_name(name, vec![]).expect(name),
            Value::I32(value),
            "jit {name}"
        );
    }

    let expected_exprs = expected
        .iter()
        .map(|(name, value)| format!("{name}() != {value}"))
        .collect::<Vec<_>>()
        .join(" || ");
    let harness = format!(
        "#include <stdint.h>\n{decls}\nint main(void) {{ return {expected_exprs}; }}\n",
        decls = expected
            .iter()
            .map(|(name, _)| format!("extern int32_t {name}(void);"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..Default::default()
    };
    let ir = emit_module(&mir, &opts).expect("emit native");
    let path = std::env::temp_dir().join(format!("slime_r04_sort_{}", std::process::id()));
    let bin = compile_native(&ir.llvm_ir, &path, &opts, Some(&harness)).expect("native");
    let run = Command::new(&bin.path).output().expect("run native");
    let _ = std::fs::remove_file(&bin.path);
    assert!(run.status.success(), "native failed: {}", String::from_utf8_lossy(&run.stderr));
}

#[test]
fn overlapping_mutation_and_owner_move_remain_illegal() {
    let repo = r#"struct R { name: String }
pub fn main() {
    let mut v: Vec<R> = Vec.new()
    v.push(R { name: String.from("alpha alpha alpha alpha alpha") })
    let s = v[0].name.as_str()
    let mut w = v
    w.clear()
    println(s)
}"#;
    let errors = slime_lower::compile_source(repo).expect_err("owner move while view live");
    assert!(errors.iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E0404")), "{errors:#?}");

    let slices = r#"fn pair(mut a: [u32], mut b: [u32]) {}
fn bad(mut m: [u32]) {
    pair(mut m[0usize..=2usize], mut m[2usize..4usize])
}"#;
    let errors = slime_lower::compile_source(slices).expect_err("overlapping mutable slices");
    assert!(errors.iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E0404")), "{errors:#?}");

    let write_through_shared = r#"struct R { name: String }
fn bad() {
    let mut rows: Vec<R> = Vec.new()
    rows.push(R { name: String.from("hello") })
    let shared = rows.as_slice()
    rows.push(R { name: String.from("world") })
    let _ = shared.len()
}"#;
    let errors = slime_lower::compile_source(write_through_shared).expect_err("growth under shared view");
    assert!(
        errors.iter().any(|d| d.code.is_some_and(|c| matches!(c.as_str(), "E0404" | "E0409"))),
        "{errors:#?}"
    );
}
