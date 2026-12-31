//! Offline compiler error catalog and language/stdlib topic guide (`slime explain`).

use slime_diagnostics::{
    find_error_explanation, find_topic_explanation, render_error_explanation_json,
    render_explain_list_json, render_topic_explanation_json, ErrorExplanation as ErrorEntry,
    TopicEntry, ERROR_CATALOG, TOPICS,
};

/// Parsed CLI options for `slime explain`.
///
/// Structured as an enum so Wave 3 (Ticket 07) can add a `Codegen` variant for
/// `slime explain codegen <file|pkg> --fn <NAME>` with minimal diff.
#[derive(Clone, Debug)]
pub(crate) enum ExplainArgs {
    List { json: bool },
    Entry { query: String, json: bool },
    Codegen(crate::codegen_explain::CodegenArgs),
    Perf(crate::perf_explain::PerfArgs),
}

impl ExplainArgs {
    pub(crate) fn parse(args: &[String]) -> Result<Self, String> {
        if args.first().map(String::as_str) == Some("codegen") {
            return crate::codegen_explain::CodegenArgs::parse(&args[1..]).map(Self::Codegen);
        }
        if args.first().map(String::as_str) == Some("perf") {
            return crate::perf_explain::PerfArgs::parse(&args[1..]).map(Self::Perf);
        }
        let mut list = false;
        let mut json = false;
        let mut query = None;
        for arg in args {
            match arg.as_str() {
                "--list" => list = true,
                "--json" => json = true,
                flag if flag.starts_with('-') => {
                    return Err(format!("unknown option `{flag}` for `slime explain`"));
                }
                pos => {
                    if query.is_some() {
                        return Err(format!("unexpected extra argument `{pos}` for `slime explain`"));
                    }
                    query = Some(pos.to_owned());
                }
            }
        }
        if list {
            if query.is_some() {
                return Err("`slime explain --list` does not take a query argument".to_owned());
            }
            return Ok(Self::List { json });
        }
        let query = query.ok_or_else(|| {
            "usage: slime explain <E0xxx|E_*|topic> [--json]  (or `--list`, or `codegen <file|pkg> --fn <NAME> [--target native|web|gpu] [--json]`, or `perf <file|pkg|recording.slimerun|trace.json> [OPTIONS] [--json]`)"
                .to_owned()
        })?;
        Ok(Self::Entry { query, json })
    }

    pub(crate) fn run(self) -> Result<i32, String> {
        match self {
            Self::Codegen(args) => args.run(),
            Self::Perf(args) => args.run(),
            Self::List { json } => {
                if json {
                    println!("{}", list_json());
                } else {
                    print!("{}", list_human());
                }
                Ok(0)
            }
            Self::Entry { query, json } => {
                if let Some(err) = find_error(&query) {
                    if json {
                        println!("{}", error_json(err));
                    } else {
                        print!("{}", error_human(err));
                    }
                    return Ok(0);
                }
                if let Some(topic) = find_topic(&query) {
                    if json {
                        println!("{}", topic_json(topic));
                    } else {
                        print!("{}", topic_human(topic));
                    }
                    return Ok(0);
                }
                Err(format!(
                    "unknown error code or topic `{query}` (run `slime explain --list`)"
                ))
            }
        }
    }
}

/// Looks up an error code or documentation topic and renders it as RFC 8259 JSON.
pub(crate) fn explain_query_json(query: &str) -> Result<String, String> {
    if query.trim() == "--list" {
        return Ok(list_json());
    }
    if let Some(err) = find_error(query) {
        return Ok(error_json(err));
    }
    if let Some(topic) = find_topic(query) {
        return Ok(topic_json(topic));
    }
    Err(format!(
        "unknown error code or topic `{query}` (run `slime explain --list`)"
    ))
}

fn find_error(query: &str) -> Option<&'static ErrorEntry> {
    find_error_explanation(query)
}

fn find_topic(query: &str) -> Option<&'static TopicEntry> {
    find_topic_explanation(query)
}

fn list_human() -> String {
    let mut out = String::from("Error codes:\n");
    for e in ERROR_CATALOG {
        out.push_str(&format!("  {:<22} [{}] {}\n", e.code, e.phase, e.summary));
    }
    out.push_str("\nTopics:\n");
    for t in TOPICS {
        out.push_str(&format!("  {:<22} {}\n", t.name, t.summary));
    }
    out
}

fn list_json() -> String {
    render_explain_list_json()
}

fn error_human(e: &ErrorEntry) -> String {
    format!(
        "{} [{}]\n{}\n\nFix: {}\n\nFailing example:\n{}\n\nFixed example:\n{}\n",
        e.code, e.phase, e.summary, e.fix, e.failing, e.fixed
    )
}

fn error_json(e: &ErrorEntry) -> String {
    render_error_explanation_json(e)
}

fn topic_human(t: &TopicEntry) -> String {
    format!("{}\n{}\n\n{}\n", t.name, t.summary, t.body)
}

fn topic_json(t: &TopicEntry) -> String {
    render_topic_explanation_json(t)
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    fn collect_codes_in_dir(dir: &Path, out: &mut BTreeSet<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if matches!(
                    path.file_name().and_then(|n| n.to_str()),
                    Some("tests" | "target")
                ) {
                    continue;
                }
                collect_codes_in_dir(&path, out);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            if matches!(
                path.file_name().and_then(|n| n.to_str()),
                Some("explain.rs" | "render.rs" | "fix.rs")
            ) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let bytes = text.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    let start = i + 1;
                    i += 1;
                    while i < bytes.len() && bytes[i] != b'"' {
                        if bytes[i] == b'\\' {
                            i += 2;
                        } else {
                            i += 1;
                        }
                    }
                    if i <= bytes.len() {
                        let lit = &text[start..i];
                        let is_num_code = lit.len() == 5
                            && lit.starts_with('E')
                            && lit[1..].bytes().all(|b| b.is_ascii_digit());
                        let is_named_code = lit.len() >= 4
                            && lit.starts_with("E_")
                            && lit[2..].bytes().all(|b| b.is_ascii_uppercase() || b == b'_' || b.is_ascii_digit())
                            && lit[2..].bytes().any(|b| b.is_ascii_uppercase());
                        if is_num_code || is_named_code {
                            out.insert(lit.to_owned());
                        }
                    }
                }
                i += 1;
            }
        }
    }

    fn check_example_errors(entry: &ErrorEntry, src: &str) -> usize {
        use slime_diagnostics::ExampleKind;
        match entry.kind {
            ExampleKind::Source => {
                let (_, diags) = crate::fix::check_source_full("explain.slime", src);
                diags
                    .iter()
                    .filter(|d| d.severity == slime_diagnostics::Severity::Error)
                    .count()
            }
            ExampleKind::Gpu => {
                let (_, mut diags) = crate::fix::check_source_full("explain.slime", src);
                if diags
                    .iter()
                    .all(|d| d.severity != slime_diagnostics::Severity::Error)
                {
                    if let Err(err) = slime_lower::compile_to_gpu("explain", src) {
                        diags.extend(err);
                    }
                }
                diags
                    .iter()
                    .filter(|d| d.severity == slime_diagnostics::Severity::Error)
                    .count()
            }
            ExampleKind::Interop => {
                let (_, mut diags) = crate::fix::check_source_full("explain.slime", src);
                if diags
                    .iter()
                    .all(|d| d.severity != slime_diagnostics::Severity::Error)
                {
                    if let Err(err) = slime_lower::compile_to_interop("explain", src) {
                        diags.extend(err);
                    }
                }
                diags
                    .iter()
                    .filter(|d| d.severity == slime_diagnostics::Severity::Error)
                    .count()
            }
            ExampleKind::Release => {
                let mut err_count = 0usize;
                match slime_lower::compile_to_mir_for_target(
                    "explain",
                    src,
                    slime_lower::BuildProfile::Release,
                    slime_check::PointerWidth::W64,
                ) {
                    Ok(mut mir) => {
                        if let Err(ds) = slime_lower::verify_mir(&mut mir) {
                            err_count += ds
                                .iter()
                                .filter(|d| d.severity == slime_diagnostics::Severity::Error)
                                .count();
                        }
                    }
                    Err(ds) => {
                        err_count += ds
                            .iter()
                            .filter(|d| d.severity == slime_diagnostics::Severity::Error)
                            .count();
                    }
                }
                err_count
            }
            ExampleKind::Package | ExampleKind::Internal => 0,
        }
    }

    #[test]
    fn verifier_rejects_lost_private_capability_inference() {
        let source = "fn io() uses { Clock } {}\nfn f() { io() }";
        let mut module = slime_lower::compile_to_mir("private", source).expect("inferred Clock");
        let caller = module.functions.iter_mut().find(|f| f.name == "f").expect("caller");
        assert!(caller.needs.caps.remove("Clock"));
        let errors = slime_lower::verify_mir(&mut module).expect_err("missing capability");
        assert!(errors.iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E_MISSING_CAPABILITY")));
    }

    #[test]
    fn catalog_covers_all_compiler_error_codes_and_examples_compile() {
        let workspace_crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("crates dir");
        let mut emitted = BTreeSet::new();
        collect_codes_in_dir(workspace_crates, &mut emitted);
        let catalog: BTreeSet<String> = ERROR_CATALOG.iter().map(|e| e.code.to_owned()).collect();
        let missing: Vec<_> = emitted.difference(&catalog).cloned().collect();
        assert!(
            missing.is_empty(),
            "error codes emitted in crates/ but missing from ERROR_CATALOG: {missing:?}"
        );

        let mut bad_examples = Vec::new();
        for entry in ERROR_CATALOG {
            assert!(
                !entry.failing.trim().is_empty() && !entry.fixed.trim().is_empty(),
                "empty example for {}",
                entry.code
            );
            assert_ne!(
                entry.failing.trim(),
                entry.fixed.trim(),
                "identical failing/fixed examples for {}",
                entry.code
            );
            if matches!(entry.kind, slime_diagnostics::ExampleKind::Package | slime_diagnostics::ExampleKind::Internal) {
                continue;
            }
            let fail_errs = check_example_errors(entry, entry.failing);
            let fix_errs = check_example_errors(entry, entry.fixed);
            if fail_errs == 0 {
                bad_examples.push(format!("{}: failing example compiled cleanly", entry.code));
            }
            if fix_errs > 0 {
                let (_, ds) = crate::fix::check_source_full("explain.slime", entry.fixed);
                let msgs: Vec<_> = ds.iter().map(|d| format!("{:?}: {}", d.code, d.message)).collect();
                bad_examples.push(format!(
                    "{}: fixed example failed with {fix_errs} error(s): {msgs:?}",
                    entry.code
                ));
            }
        }
        assert!(
            bad_examples.is_empty(),
            "invalid explain examples:\n{}",
            bad_examples.join("\n")
        );
    }
}
