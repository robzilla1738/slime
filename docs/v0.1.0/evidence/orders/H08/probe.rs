use std::io::{self, Write};
use std::path::Path;
use std::time::Instant;

use slime_diagnostics::{render_diagnostics_json, FileId, Severity, SourceMap};
use slime_hir::{check_unresolved_imports, lower_module_for_target, ModuleId};
use slime_lower::{lower_to_mir_with_profile, BuildProfile};
use slime_pkg::Manifest;
use slime_syntax::parse_with_edition;

struct Outcome {
    edition: slime_syntax::Edition,
    diagnostics: String,
    mir: Option<String>,
}

fn compile(root: &Path, rel: &str, keep_text: bool) -> (Outcome, u128) {
    let path = root.join(rel);
    let src = std::fs::read_to_string(&path).expect("read source");
    let edition = Manifest::source_edition(&path).unwrap_or(slime_syntax::Edition::V05);
    let parsed = parse_with_edition(FileId(0), &src, edition);
    let mut diags = parsed.diagnostics.as_slice().to_vec();
    let has_parse_errors = diags.iter().any(|d| d.severity == Severity::Error);
    let mut mir_out = None;
    let mut check_ns = 0u128;
    if !has_parse_errors {
        let hir = lower_module_for_target(ModuleId(0), &parsed.module, slime_check::PointerWidth::W64);
        diags.extend_from_slice(hir.diagnostics.as_slice());
        check_unresolved_imports(&hir, &mut diags);
        if !diags.iter().any(|d| d.severity == Severity::Error) {
            let start = Instant::now();
            let check = slime_check::check_module_for_target_with_edition(
                &hir,
                slime_check::PointerWidth::W64,
                edition,
            );
            check_ns = start.elapsed().as_nanos();
            diags.extend_from_slice(check.diagnostics.as_slice());
            if !diags.iter().any(|d| d.severity == Severity::Error) {
                let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("main");
                match lower_to_mir_with_profile(stem, &hir, &check, BuildProfile::Dev) {
                    Ok(mir) => {
                        if keep_text {
                            let mut text = format!("{mir:#?}");
                            let mut cleaned = String::with_capacity(text.len());
                            for line in text.split_inclusive('\n') {
                                if !line.trim_start().starts_with("lowering:") {
                                    cleaned.push_str(line);
                                }
                            }
                            text.clear();
                            mir_out = Some(cleaned);
                        } else {
                            mir_out = Some(format!("{}:{}", mir.functions.len(), mir.functions.iter().map(|f| f.blocks.len()).sum::<usize>()));
                        }
                    }
                    Err(errs) => diags.extend(errs),
                }
            }
        }
    }
    let mut sm = SourceMap::new();
    sm.add_file(rel, &src);
    let diagnostics = render_diagnostics_json(&diags, &sm);
    (
        Outcome {
            edition,
            diagnostics,
            mir: mir_out,
        },
        check_ns,
    )
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next().expect("mode");
    let root = args.next().expect("root");
    let rest: Vec<String> = args.collect();
    if mode == "emit" {
        let files = rest;
        let out = io::stdout();
        let mut w = io::BufWriter::new(out.lock());
        for rel in files {
            let (o, _) = compile(Path::new(&root), &rel, true);
            writeln!(w, "=== {rel}").unwrap();
            writeln!(w, "edition={}", o.edition.as_str()).unwrap();
            writeln!(w, "diagnostics={}", o.diagnostics).unwrap();
            match o.mir {
                Some(m) => writeln!(w, "mir=present\n{m}").unwrap(),
                None => writeln!(w, "mir=absent").unwrap(),
            }
        }
    } else if mode == "bench" {
        let mut rest = rest.into_iter();
        let reps: usize = rest.next().expect("reps").parse().expect("reps");
        let files = rest;
        let mut all = Vec::new();
        for rel in files {
            let path = Path::new(&root).join(&rel);
            let src = std::fs::read_to_string(&path).expect("read");
            let edition = Manifest::source_edition(&path).unwrap_or(slime_syntax::Edition::V05);
            all.push((rel, src, edition));
        }
        for rep in 0..reps {
            let start = Instant::now();
            let mut check_ns = 0u128;
            let mut diags = 0usize;
            let mut mirs = 0usize;
            let mut checksum = 0u64;
            for (rel, src, edition) in &all {
                let parsed = parse_with_edition(FileId(0), src, *edition);
                let mut ds = parsed.diagnostics.len();
                if !parsed.diagnostics.has_errors() {
                    let hir = lower_module_for_target(ModuleId(0), &parsed.module, slime_check::PointerWidth::W64);
                    ds += hir.diagnostics.len();
                    if !hir.diagnostics.has_errors() {
                        let t = Instant::now();
                        let check = slime_check::check_module_for_target_with_edition(
                            &hir,
                            slime_check::PointerWidth::W64,
                            *edition,
                        );
                        check_ns += t.elapsed().as_nanos();
                        ds += check.diagnostics.len();
                        if !check.diagnostics.has_errors() {
                            let stem = Path::new(rel).file_stem().and_then(|s| s.to_str()).unwrap_or("main");
                            match lower_to_mir_with_profile(stem, &hir, &check, BuildProfile::Dev) {
                                Ok(mir) => {
                                    mirs += 1;
                                    checksum = checksum.wrapping_add(mir.functions.len() as u64);
                                    checksum = checksum.wrapping_add(mir.functions.iter().map(|f| f.blocks.len() as u64).sum::<u64>());
                                }
                                Err(errs) => ds += errs.len(),
                            }
                        }
                    }
                }
                diags += ds;
                checksum = checksum.wrapping_add(ds as u64);
            }
            let total_ns = start.elapsed().as_nanos();
            println!("rep={rep} total_ns={total_ns} check_ns={check_ns} diags={diags} mirs={mirs} checksum={checksum}");
        }
    } else {
        panic!("unknown mode {mode}");
    }
}
