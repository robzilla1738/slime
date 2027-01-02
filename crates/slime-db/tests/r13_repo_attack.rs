#![allow(clippy::unwrap_used, missing_docs)]

//! R13 raised-bar attack: random edit scripts of moves, deletes, renames and
//! pastes over every `.slime` file in the repository, comparing the live
//! database with a clean build after each step.

use std::fs;
use std::path::{Path, PathBuf};

use slime_db::SlimeDb;

fn collect_files(root: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(root).expect("read repository directory") {
        let entry = entry.expect("read repository entry");
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if matches!(name.as_ref(), "target" | ".git" | ".swarm" | "node_modules") {
                continue;
            }
            collect_files(&path, out);
        } else if name.ends_with(".slime") {
            // This suite only asks the checker about source and navigation.
            // It never executes the indexed programs.
            out.push(path);
        }
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
}

fn is_decl_line(line: &str) -> bool {
    [
        "fn ", "pub fn ", "struct ", "pub struct ", "enum ", "pub enum ", "impl ", "trait ",
        "test ", "const ", "pub const ", "type ",
    ]
    .iter()
    .any(|kw| line.starts_with(kw))
}

fn decl_ranges(text: &str) -> Vec<(usize, usize)> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut starts = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if is_decl_line(line) {
            let mut s = i;
            while s > 0 {
                let prev = lines[s - 1].trim_start();
                if prev.starts_with('@') || prev.starts_with("//") {
                    s -= 1;
                } else {
                    break;
                }
            }
            starts.push(s);
        }
    }
    starts.sort_unstable();
    starts.dedup();
    let mut byte_offsets: Vec<(usize, usize)> = Vec::new();
    let mut off = 0usize;
    for line in &lines {
        byte_offsets.push((off, off + line.len()));
        off += line.len();
    }
    let mut ranges = Vec::new();
    for (k, &sline) in starts.iter().enumerate() {
        let eline = starts.get(k + 1).copied().unwrap_or(lines.len());
        let s = byte_offsets[sline].0;
        let e = if eline == 0 { 0 } else { byte_offsets[eline - 1].1 };
        if e > s {
            ranges.push((s, e));
        }
    }
    ranges
}

fn char_boundary_at_or_before(text: &str, mut at: usize) -> usize {
    at = at.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn apply_random_edit(text: &str, rng: &mut Rng, step: usize) -> String {
    let ranges = decl_ranges(text);
    match step % 8 {
        0 if ranges.len() > 1 => {
            let i = rng.below(ranges.len());
            let j = rng.below(ranges.len());
            if i == j {
                return format!("// edit {step}\n{text}");
            }
            let (a_start, a_end) = ranges[i];
            let (b_start, b_end) = ranges[j];
            let ((lo_s, lo_e), (hi_s, hi_e)) = if a_start < b_start {
                ((a_start, a_end), (b_start, b_end))
            } else {
                ((b_start, b_end), (a_start, a_end))
            };
            format!(
                "{}{}{}{}{}",
                &text[..lo_s],
                &text[hi_s..hi_e],
                &text[lo_e..hi_s],
                &text[lo_s..lo_e],
                &text[hi_e..]
            )
        }
        1 if !ranges.is_empty() => {
            let &(s, e) = &ranges[rng.below(ranges.len())];
            format!("{}{}", &text[..s], &text[e..])
        }
        2 if !ranges.is_empty() && ranges.len() < 40 => {
            let &(s, e) = &ranges[rng.below(ranges.len())];
            let chunk = &text[s..e];
            let at = ranges[rng.below(ranges.len())].0;
            format!("{}{}{}{}", &text[..at], chunk, &text[at..], "// pasted\n")
        }
        3 => {
            let names = [
                "alpha", "beta", "x", "rows", "count", "Row", "value", "new", "get", "retain_mut",
                "self",
            ];
            let from = names[rng.below(names.len())];
            let to = names[rng.below(names.len())];
            if from != to {
                if let Some(pos) = text.find(from) {
                    format!("{}{}{}", &text[..pos], to, &text[pos + from.len()..])
                } else {
                    format!("{text}// note {step}\n")
                }
            } else {
                format!("{text}// note {step}\n")
            }
        }
        4 => {
            let snippets = [
                "fn probe_a(x: u32) -> u32 { x + 1u32 }\n",
                "@copy pub struct ProbeRow { pub n: u32 }\n",
                "/* unterminated comment",
                "fn broken( {\n",
                "test \"probe\" { assert true }\n",
                "// café 🍵 pasted\n",
            ];
            let snippet = snippets[rng.below(snippets.len())];
            let at = if ranges.is_empty() {
                rng.below(text.len() + 1)
            } else {
                ranges[rng.below(ranges.len())].0
            };
            let at = char_boundary_at_or_before(text, at);
            format!("{}{}{}", &text[..at], snippet, &text[at..])
        }
        5 if !text.is_empty() => {
            let at = char_boundary_at_or_before(text, rng.below(text.len()));
            let end = char_boundary_at_or_before(text, (at + 1 + rng.below(8)).min(text.len()));
            let repl = ["missing", "1u32", ")", "/*", "\n", ""][rng.below(6)];
            format!("{}{}{}", &text[..at], repl, &text[end..])
        }
        6 => format!("// 🍃 step {step}\n{text}"),
        _ => {
            if let Some(nl) = text.find('\n') {
                format!("{}{}", &text[nl + 1..], &text[..=nl])
            } else {
                format!("{text}// line {step}\n")
            }
        }
    }
}

fn compare(warm: &SlimeDb, clean: &SlimeDb, id: slime_diagnostics::FileId, ctx: &str, step: usize) {
    assert_eq!(warm.diagnostics_json(id), clean.diagnostics_json(id), "diagnostics {ctx}");
    let a = warm.file_index(id).expect("warm index");
    let b = clean.file_index(id).expect("clean index");
    assert_eq!(a.symbols, b.symbols, "symbols {ctx}");
    assert_eq!(a.hovers, b.hovers, "hovers {ctx}");
    assert_eq!(a.occurrences, b.occurrences, "occurrences {ctx}");
    assert_eq!(a.scopes, b.scopes, "scopes {ctx}");
    assert_eq!(a.deps, b.deps, "deps {ctx}");
    assert_eq!(a.rev_deps, b.rev_deps, "rev_deps {ctx}");
    assert_eq!(a.proj_deps, b.proj_deps, "proj_deps {ctx}");
    assert_eq!(a.rev_proj_deps, b.rev_proj_deps, "rev_proj_deps {ctx}");
    assert_eq!(a.tests, b.tests, "tests {ctx}");
    assert_eq!(a.struct_fields, b.struct_fields, "struct_fields {ctx}");
    assert_eq!(a.type_methods, b.type_methods, "type_methods {ctx}");
    assert_eq!(
        warm.verified_mir(id).map(|m| &m.functions),
        clean.verified_mir(id).map(|m| &m.functions),
        "MIR {ctx}"
    );
    let len = warm.source(id).map_or(0, str::len);
    if len > 0 {
        let off = ((step * 17) % (len + 1)) as u32;
        assert_eq!(warm.hover(id, off), clean.hover(id, off), "hover {ctx} @{off}");
        assert_eq!(warm.goto_definition(id, off), clean.goto_definition(id, off), "def {ctx} @{off}");
        assert_eq!(warm.references(id, off), clean.references(id, off), "refs {ctx} @{off}");
        assert_eq!(warm.completions(id, off), clean.completions(id, off), "completions {ctx} @{off}");
    }
}

#[test]
fn repo_files_random_edits_match_clean_check() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let mut files = Vec::new();
    collect_files(&root, &mut files);
    files.sort();
    let total_edits: usize = std::env::var("R13_ATTACK_EDITS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(100_000);
    let seed: u64 = std::env::var("R13_ATTACK_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x1234_5678_9abc_def0);
    let file_limit: usize = std::env::var("R13_ATTACK_FILES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(files.len());
    files.truncate(file_limit);
    assert!(!files.is_empty());
    let base = total_edits / files.len();
    let remainder = total_edits % files.len();
    let mut rng = Rng(seed);
    let mut edits_done = 0usize;
    for (file_index, path) in files.iter().enumerate() {
        let rel = path
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{rel}: {e}"));
        let edits = base + usize::from(file_index < remainder);
        let mut warm = SlimeDb::new();
        let wr = warm.set_file(&rel, &text);
        let mut clean = SlimeDb::new();
        let cr = clean.set_file(&rel, &text);
        assert_eq!(wr.file, cr.file);
        compare(&warm, &clean, wr.file, &format!("{rel} initial"), edits_done);
        let mut current = text;
        for step in 0..edits {
            let next = apply_random_edit(&current, &mut rng, edits_done);
            let next = if next == current {
                format!("// edit {edits_done}\n{current}")
            } else {
                next
            };
            let wr = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| warm.set_file(&rel, &next)))
                .unwrap_or_else(|err| {
                    eprintln!("warm panic at {rel} step {step} prior={current:?} next={next:?}");
                    std::panic::resume_unwind(err)
                });
            let mut fresh = SlimeDb::new();
            let cr = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fresh.set_file(&rel, &next)))
                .unwrap_or_else(|err| {
                    eprintln!("fresh panic at {rel} step {step} next={next:?}");
                    std::panic::resume_unwind(err)
                });
            assert_eq!(wr.file, cr.file);
            compare(
                &warm,
                &fresh,
                wr.file,
                &format!("{rel} step {step}"),
                edits_done,
            );
            current = next;
            edits_done += 1;
        }
        if (file_index + 1) % 100 == 0 {
            eprintln!("attack progress files={}/{} edits={edits_done}", file_index + 1, files.len());
        }
    }
    assert_eq!(edits_done, total_edits);
    println!(
        "R13_ATTACK_OK files={} edits={} seed={seed:#x}",
        files.len(),
        edits_done
    );
}

#[test]
fn leading_comment_insert_shifts_symbols_when_trivia_fast_path_declines() {
    let rel = "bench/v009/everyday/idiomatic/11_stack/main.slime";
    let orig = include_str!("../../../bench/v009/everyday/idiomatic/11_stack/main.slime");
    let next = format!("// \u{1f343} step 10966\n{orig}");
    let mut warm = SlimeDb::new();
    let wr = warm.set_file(rel, orig);
    let _ = warm.set_file(rel, &next);
    let mut fresh = SlimeDb::new();
    let cr = fresh.set_file(rel, &next);
    assert_eq!(wr.file, cr.file);
    compare(&warm, &fresh, wr.file, "11_stack leading comment", 10966);
}

#[test]
fn leading_comment_insert_preserves_std_mir_spans() {
    let rel = "bench/v010/failure-corpus/cases/supplied/decimal.slime";
    let orig = include_str!("../../../bench/v010/failure-corpus/cases/supplied/decimal.slime");
    let next = format!("// \u{1f343} step 14158\n{orig}");
    let mut warm = SlimeDb::new();
    let wr = warm.set_file(rel, orig);
    let _ = warm.set_file(rel, &next);
    let mut fresh = SlimeDb::new();
    let cr = fresh.set_file(rel, &next);
    assert_eq!(wr.file, cr.file);
    compare(&warm, &fresh, wr.file, "decimal leading comment", 14158);
}

#[test]
fn const_array_shift_before_unchanged_fn_relocates_or_relowers() {
    // Regression for r13_repo_attack (`std/hash.slime` step 2): shifting a const
    // array initializer before a referencing function whose own span stayed
    // unchanged (or moved independently) must never reuse stale const spans.
    let rel = "std/hash.slime";
    let orig = include_str!("../../../std/hash.slime");
    let mut warm = SlimeDb::new();
    let wr = warm.set_file(rel, orig);
    let mut rng = Rng(0x1234_5678_9abc_def0);
    let mut current = orig.to_owned();
    for step in 0..100usize {
        let next = apply_random_edit(&current, &mut rng, step);
        let next = if next == current {
            format!("// edit {step}\n{current}")
        } else {
            next
        };
        let _ = warm.set_file(rel, &next);
        let mut fresh = SlimeDb::new();
        let _ = fresh.set_file(rel, &next);
        compare(&warm, &fresh, wr.file, &format!("hash_probe step {step}"), step);
        current = next;
    }

    // Deterministic case: shrink the header before `B3_IV` by 401 bytes while
    // adding 401 bytes between `B3_IV` and `b3_chunk` so `b3_chunk`'s own span
    // is unchanged while `B3_IV` shifts by -401 bytes.
    let anchor = orig.find("const B3_IV").expect("B3_IV");
    let fn_anchor = orig.find("fn b3_chunk").expect("b3_chunk");
    let tail = &orig[anchor..fn_anchor];
    let fn_tail = &orig[fn_anchor..];
    let pad = format!("// {}\n", "x".repeat(397)); // 401 bytes
    assert_eq!(pad.len(), 401);
    let step1 = format!("{pad}{}{tail}{fn_tail}", &orig[..anchor]);
    let step2 = format!("{}{tail}{pad}{fn_tail}", &orig[..anchor]);
    let mut det_warm = SlimeDb::new();
    let dw = det_warm.set_file(rel, &step1);
    let _ = det_warm.set_file(rel, &step2);
    let mut det_fresh = SlimeDb::new();
    let _ = det_fresh.set_file(rel, &step2);
    compare(&det_warm, &det_fresh, dw.file, "hash_det_const_shift", 2);
}
