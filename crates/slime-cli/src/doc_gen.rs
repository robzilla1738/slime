//! Documentation generator (`slime doc`) with executable doc examples and per-function
//! effects, static growth, and MIR allocation summaries.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use slime_db::SlimeDb;
use slime_lower::{compile_to_mir_for_target_with_edition, BuildProfile};
use slime_pkg::{Manifest, TargetKind};
use slime_syntax::ast::ItemKind;
use slime_syntax::{parse_ast_with_edition, Edition};
use slime_vm::{NullCapabilities, Vm};

use crate::commands::{json_escape, read_source};

#[derive(Clone, Debug)]
pub(crate) struct DocExampleResult {
    pub file: String,
    pub item: String,
    pub mode: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub(crate) struct DocFunction {
    pub file: String,
    pub name: String,
    pub is_pub: bool,
    pub signature: String,
    pub docs: Vec<String>,
    pub effects: Vec<String>,
    pub growth: String,
    pub allocs: usize,
    pub traps: usize,
    pub is_no_alloc: bool,
    pub gpu_stage: Option<String>,
    pub broken_links: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct DocReport {
    pub files: usize,
    pub functions: Vec<DocFunction>,
    pub examples: Vec<DocExampleResult>,
    pub broken_links: usize,
    pub output_dir: Option<String>,
}

impl DocReport {
    pub(crate) fn failed_examples(&self) -> usize {
        self.examples.iter().filter(|e| !e.ok).count()
    }

    pub(crate) fn to_json(&self) -> String {
        let fns_json = self
            .functions
            .iter()
            .map(|f| {
                let eff = f
                    .effects
                    .iter()
                    .map(|e| format!("\"{}\"", json_escape(e)))
                    .collect::<Vec<_>>()
                    .join(",");
                let bl = f
                    .broken_links
                    .iter()
                    .map(|l| format!("\"{}\"", json_escape(l)))
                    .collect::<Vec<_>>()
                    .join(",");
                let gpu = match &f.gpu_stage {
                    Some(s) => format!("\"{}\"", json_escape(s)),
                    None => "null".to_owned(),
                };
                format!(
                    r#"{{"file":"{}","name":"{}","pub":{},"signature":"{}","effects":[{eff}],"growth":"{}","allocs":{},"traps":{},"no_alloc":{},"gpu_stage":{gpu},"broken_links":[{bl}]}}"#,
                    json_escape(&f.file),
                    json_escape(&f.name),
                    f.is_pub,
                    json_escape(&f.signature),
                    json_escape(&f.growth),
                    f.allocs,
                    f.traps,
                    f.is_no_alloc
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let ex_json = self
            .examples
            .iter()
            .map(|e| {
                format!(
                    r#"{{"file":"{}","item":"{}","mode":"{}","ok":{},"detail":"{}"}}"#,
                    json_escape(&e.file),
                    json_escape(&e.item),
                    json_escape(&e.mode),
                    e.ok,
                    json_escape(&e.detail)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let out = match &self.output_dir {
            Some(d) => format!("\"{}\"", json_escape(d)),
            None => "null".to_owned(),
        };
        format!(
            r#"{{"schema_version":1,"files":{},"function_count":{},"example_count":{},"failed_examples":{},"broken_links":{},"output_dir":{out},"functions":[{fns_json}],"examples":[{ex_json}]}}"#,
            self.files,
            self.functions.len(),
            self.examples.len(),
            self.failed_examples(),
            self.broken_links
        )
    }

    pub(crate) fn to_html(&self) -> String {
        let mut html = String::from(
            "<!doctype html><html><head><meta charset=\"utf-8\"><title>Slime Docs</title>\
<style>body{font-family:system-ui,sans-serif;max-width:960px;margin:2rem auto;padding:0 1rem;color:#111;background:#fff}\
.card{border:1px solid #d4d4d8;border-radius:8px;padding:1rem;margin:1rem 0}\
.badge{display:inline-block;padding:2px 8px;border-radius:999px;font-size:12px;margin-right:6px;background:#eef2ff;color:#1e3a8a}\
.warn{background:#fef3c7;color:#92400e}pre{background:#f4f4f5;padding:.75rem;border-radius:6px;overflow:auto}</style></head><body>\
<h1>Slime API Documentation</h1>",
        );
        for f in &self.functions {
            html.push_str("<section class=\"card\">");
            html.push_str(&format!(
                "<h2><code>{}</code></h2><pre>{}</pre>",
                html_escape(&f.name),
                html_escape(&f.signature)
            ));
            html.push_str("<p>");
            let effects_txt = if f.effects.is_empty() {
                "pure".to_owned()
            } else {
                format!("uses {{ {} }}", f.effects.join(", "))
            };
            html.push_str(&format!(
                "<span class=\"badge\">effects: {}</span>",
                html_escape(&effects_txt)
            ));
            html.push_str(&format!(
                "<span class=\"badge\">growth: {}</span>",
                html_escape(&f.growth)
            ));
            html.push_str(&format!(
                "<span class=\"badge\">allocs: {}</span>",
                f.allocs
            ));
            html.push_str(&format!(
                "<span class=\"badge\">traps: {}</span>",
                f.traps
            ));
            if f.is_no_alloc {
                html.push_str("<span class=\"badge\">@no_alloc</span>");
            }
            if let Some(stage) = &f.gpu_stage {
                html.push_str(&format!(
                    "<span class=\"badge\">@gpu({})</span>",
                    html_escape(stage)
                ));
            }
            for link in &f.broken_links {
                html.push_str(&format!(
                    "<span class=\"badge warn\">broken link: {}</span>",
                    html_escape(link)
                ));
            }
            html.push_str("</p>");
            if !f.docs.is_empty() {
                html.push_str(&format!("<p>{}</p>", html_escape(&f.docs.join("\n"))));
            }
            html.push_str("</section>");
        }
        if !self.examples.is_empty() {
            html.push_str("<h2>Doc Example Checks</h2><ul>");
            for ex in &self.examples {
                let mark = if ex.ok { "PASS" } else { "FAIL" };
                html.push_str(&format!(
                    "<li><b>{mark}</b> {} ({}) — {}</li>",
                    html_escape(&ex.item),
                    html_escape(&ex.mode),
                    html_escape(&ex.detail)
                ));
            }
            html.push_str("</ul>");
        }
        html.push_str("</body></html>\n");
        html
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Generates docs (and optionally runs embedded fenced `slime` examples) for a file or package.
pub(crate) fn generate_docs(
    raw: &str,
    out_dir: Option<&str>,
    check_examples: bool,
) -> Result<DocReport, String> {
    let files = crate::fix::collect_target_files(raw)?;
    let mut all_symbols = BTreeSet::new();
    let mut loaded: Vec<(String, String, Edition)> = Vec::new();
    for file in &files {
        let label = file.display().to_string();
        let src = read_source(&label)?;
        let ed = Manifest::source_edition(file).unwrap_or(Edition::V04);
        let parsed = parse_ast_with_edition(slime_diagnostics::FileId(0), &src, ed);
        for item in &parsed.module.items {
            match &item.kind {
                ItemKind::Fn(f) => {
                    all_symbols.insert(f.name.name.clone());
                }
                ItemKind::Struct(s) => {
                    all_symbols.insert(s.name.name.clone());
                    if let slime_syntax::ast::StructBody::Named(fields) = &s.body {
                        for f in fields {
                            all_symbols.insert(format!("{}.{}", s.name.name, f.name.name));
                        }
                    }
                }
                ItemKind::Enum(e) => {
                    all_symbols.insert(e.name.name.clone());
                    for v in &e.variants {
                        all_symbols.insert(format!("{}.{}", e.name.name, v.name.name));
                    }
                }
                ItemKind::Trait(t) => {
                    all_symbols.insert(t.name.name.clone());
                }
                ItemKind::TypeAlias(t) => {
                    all_symbols.insert(t.name.name.clone());
                }
                ItemKind::Const(c) => {
                    all_symbols.insert(c.name.name.clone());
                }
                _ => {}
            }
        }
        loaded.push((label, src, ed));
    }

    let mut functions = Vec::new();
    let mut examples = Vec::new();
    let mut total_broken = 0usize;

    for (label, src, ed) in &loaded {
        let mut db = SlimeDb::new();
        let rep = db.set_file_with_edition(label, src, TargetKind::Native, *ed);
        let parsed = parse_ast_with_edition(rep.file, src, *ed);
        let profile_map: BTreeMap<String, _> = db
            .profile_summary(rep.file)
            .into_iter()
            .map(|p| (p.fn_name.clone(), p))
            .collect();
        let sym_map: BTreeMap<String, String> = db
            .document_symbols(rep.file)
            .into_iter()
            .filter_map(|s| s.detail.map(|d| (s.name, d)))
            .collect();

        if check_examples {
            for ex in extract_code_fences(&parsed.module.inner_docs) {
                examples.push(run_doc_example(label, "<module>", &ex.mode, &ex.code, *ed));
            }
        }

        for item in &parsed.module.items {
            if let ItemKind::Fn(f) = &item.kind {
                let name = f.name.name.clone();
                let prof = profile_map.get(&name);
                let mut effects: BTreeSet<String> = prof
                    .map(|p| p.needs.iter().cloned().collect())
                    .unwrap_or_default();
                for cap in db.capability_paths(rep.file, Some(f.name.span.start)) {
                    effects.insert(cap.capability);
                }
                let broken_links = find_broken_doc_links(&item.docs, &all_symbols);
                total_broken += broken_links.len();
                let signature = sym_map
                    .get(&name)
                    .cloned()
                    .unwrap_or_else(|| {
                        let vis = if item.vis.is_pub() { "pub " } else { "" };
                        format!("{vis}fn {name}(...)")
                    });
                functions.push(DocFunction {
                    file: label.clone(),
                    name: name.clone(),
                    is_pub: item.vis.is_pub(),
                    signature,
                    docs: item.docs.clone(),
                    effects: effects.into_iter().collect(),
                    growth: prof.map_or("O(1)", |p| p.growth).to_owned(),
                    allocs: prof.map_or(0, |p| p.allocs),
                    traps: prof.map_or(0, |p| p.traps),
                    is_no_alloc: prof.is_some_and(|p| p.is_no_alloc),
                    gpu_stage: prof.and_then(|p| p.gpu_stage.map(str::to_owned)),
                    broken_links,
                });
                if check_examples {
                    for ex in extract_code_fences(&item.docs) {
                        examples.push(run_doc_example(label, &name, &ex.mode, &ex.code, *ed));
                    }
                }
            }
        }
    }

    let report = DocReport {
        files: loaded.len(),
        functions,
        examples,
        broken_links: total_broken,
        output_dir: out_dir.map(str::to_owned),
    };
    if let Some(dir) = out_dir {
        fs::create_dir_all(dir)
            .map_err(|e| format!("failed to create doc output dir `{dir}`: {e}"))?;
        let index_path = Path::new(dir).join("index.html");
        fs::write(&index_path, report.to_html())
            .map_err(|e| format!("failed to write `{}`: {e}", index_path.display()))?;
        let json_path = Path::new(dir).join("index.json");
        fs::write(&json_path, report.to_json())
            .map_err(|e| format!("failed to write `{}`: {e}", json_path.display()))?;
    }
    Ok(report)
}

struct Fence {
    mode: String,
    code: String,
}

fn extract_code_fences(docs: &[String]) -> Vec<Fence> {
    let mut out = Vec::new();
    let mut active_mode: Option<String> = None;
    let mut buf = String::new();
    for raw_line in docs {
        let line = raw_line
            .strip_prefix("///")
            .or_else(|| raw_line.strip_prefix("//!"))
            .unwrap_or(raw_line);
        let line = line.strip_prefix(' ').unwrap_or(line);
        let trimmed = line.trim();
        if active_mode.is_none() {
            if let Some(info) = trimmed.strip_prefix("```slime") {
                let mode = info.trim().split(',').next().unwrap_or("run").trim();
                let mode = if mode.is_empty() { "run" } else { mode };
                active_mode = Some(mode.to_owned());
                buf.clear();
            }
        } else if trimmed == "```" {
            let mode = active_mode.take().unwrap_or_else(|| "run".to_owned());
            out.push(Fence {
                mode,
                code: buf.clone(),
            });
        } else {
            buf.push_str(line);
            buf.push('\n');
        }
    }
    out
}

fn run_doc_example(
    file: &str,
    item: &str,
    mode: &str,
    code: &str,
    edition: Edition,
) -> DocExampleResult {
    let res = compile_to_mir_for_target_with_edition(
        "doc_example",
        code,
        BuildProfile::Dev,
        TargetKind::Native.pointer_width(),
        edition,
    );
    match (mode, res) {
        ("compile_fail", Err(_)) => DocExampleResult {
            file: file.to_owned(),
            item: item.to_owned(),
            mode: mode.to_owned(),
            ok: true,
            detail: "rejected as expected".to_owned(),
        },
        ("compile_fail", Ok(_)) => DocExampleResult {
            file: file.to_owned(),
            item: item.to_owned(),
            mode: mode.to_owned(),
            ok: false,
            detail: "expected compile failure, but compiled cleanly".to_owned(),
        },
        ("check", Ok(_)) => DocExampleResult {
            file: file.to_owned(),
            item: item.to_owned(),
            mode: mode.to_owned(),
            ok: true,
            detail: "checked cleanly".to_owned(),
        },
        (_, Err(diags)) => DocExampleResult {
            file: file.to_owned(),
            item: item.to_owned(),
            mode: mode.to_owned(),
            ok: false,
            detail: diags
                .iter()
                .map(|d| d.message.as_str())
                .collect::<Vec<_>>()
                .join("; "),
        },
        (_, Ok(mir)) => {
            let Some(main_id) = mir.func_by_name("main").map(|f| f.id) else {
                return DocExampleResult {
                    file: file.to_owned(),
                    item: item.to_owned(),
                    mode: mode.to_owned(),
                    ok: true,
                    detail: "compiled cleanly (no main)".to_owned(),
                };
            };
            let mut vm = Vm::new(&mir);
            let mut caps = NullCapabilities;
            match vm.call(main_id, Vec::new(), &mut caps, None) {
                Ok(v) => DocExampleResult {
                    file: file.to_owned(),
                    item: item.to_owned(),
                    mode: mode.to_owned(),
                    ok: true,
                    detail: format!("executed ok -> {v:?}"),
                },
                Err(e) => DocExampleResult {
                    file: file.to_owned(),
                    item: item.to_owned(),
                    mode: mode.to_owned(),
                    ok: false,
                    detail: format!("runtime trap: {e}"),
                },
            }
        }
    }
}

fn find_broken_doc_links(docs: &[String], known: &BTreeSet<String>) -> Vec<String> {
    let mut broken = Vec::new();
    for line in docs {
        let mut rest = line.as_str();
        while let Some(a) = rest.find("[`") {
            let after = &rest[a + 2..];
            if let Some(b) = after.find("`]") {
                let target = after[..b].trim();
                if !target.is_empty() && !known.contains(target) {
                    broken.push(target.to_owned());
                }
                rest = &after[b + 2..];
            } else {
                break;
            }
        }
    }
    broken.sort();
    broken.dedup();
    broken
}
