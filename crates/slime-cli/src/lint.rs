//! Linter executing real Slime lint rules (`packages/slime_lints/src/lib.slime` or `--rules`).
//!
//! Facts are extracted from `SlimeDb` (AST, HIR, checker, and verified MIR) and passed
//! to pure Slime functions compiled to MIR and evaluated inside `slime-vm`.

use std::collections::BTreeMap;
use std::path::Path;

use slime_db::{has_placeholder_trap_call, parse_max_control_nesting, SlimeDb};
use slime_lower::{compile_to_mir_for_target_with_edition, BuildProfile};
use slime_pkg::{Manifest, TargetKind};
use slime_syntax::Edition;
use slime_vm::{NullCapabilities, Value, Vm};

use crate::commands::{json_escape, read_source};

/// Embedded default Slime lint rule pack written in Slime.
pub(crate) const DEFAULT_RULES_SLIME: &str =
    include_str!("../../../packages/slime_lints/src/lib.slime");

/// One lint finding produced by executing a Slime lint rule in `slime-vm`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LintFinding {
    pub code: &'static str,
    pub severity: &'static str,
    pub file: String,
    pub line: usize,
    pub function: String,
    pub message: String,
}

/// Complete report for `slime lint`.
#[derive(Clone, Debug)]
pub(crate) struct LintReport {
    pub files: usize,
    pub rules_source: String,
    pub rules_executed: usize,
    pub findings: Vec<LintFinding>,
}

impl LintReport {
    pub(crate) fn error_count(&self) -> usize {
        self.findings.iter().filter(|f| f.severity == "error").count()
    }

    pub(crate) fn to_json(&self) -> String {
        let items = self
            .findings
            .iter()
            .map(|f| {
                format!(
                    r#"{{"code":"{}","severity":"{}","file":"{}","line":{},"function":"{}","message":"{}"}}"#,
                    json_escape(f.code),
                    json_escape(f.severity),
                    json_escape(&f.file),
                    f.line,
                    json_escape(&f.function),
                    json_escape(&f.message)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{"schema_version":1,"files":{},"rules_source":"{}","rules_executed":{},"error_count":{},"finding_count":{},"findings":[{items}]}}"#,
            self.files,
            json_escape(&self.rules_source),
            self.rules_executed,
            self.error_count(),
            self.findings.len()
        )
    }

    pub(crate) fn to_human(&self) -> String {
        if self.findings.is_empty() {
            return format!(
                "ok: {} file(s) linted ({} rule checks executed in slime-vm, 0 findings)\n",
                self.files, self.rules_executed
            );
        }
        let mut out = String::new();
        for f in &self.findings {
            out.push_str(&format!(
                "{}:{}: {} [{}] {}: {}\n",
                f.file, f.line, f.severity, f.code, f.function, f.message
            ));
        }
        out.push_str(&format!(
            "summary: {} finding(s) across {} file(s) ({} rule checks via {})\n",
            self.findings.len(),
            self.files,
            self.rules_executed,
            self.rules_source
        ));
        out
    }
}

fn severity_label(code: i32) -> Option<&'static str> {
    match code {
        1 => Some("hint"),
        2 => Some("warning"),
        3 => Some("error"),
        _ => None,
    }
}

fn is_snake_case(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn eval_rule(
    vm: &mut Vm<'_>,
    mir: &slime_mir::Module,
    fn_name: &str,
    args: Vec<Value>,
) -> Result<i32, String> {
    let fid = mir
        .func_by_name(fn_name)
        .ok_or_else(|| format!("lint rule `{fn_name}` missing"))?
        .id;
    let mut caps = NullCapabilities;
    let val = vm
        .call(fid, args, &mut caps, None)
        .map_err(|e| format!("lint rule `{fn_name}` trapped: {e}"))?;
    match val {
        Value::I32(code) => Ok(code),
        other => Err(format!("lint rule `{fn_name}` returned {other:?}, expected i32")),
    }
}

/// Runs Slime-implemented lint rules against a file, directory, or package.
pub(crate) fn lint_path(raw: &str, rules_path: Option<&str>) -> Result<LintReport, String> {
    let (rules_label, rules_src, rules_ed) = match rules_path {
        Some(p) => (
            p.to_owned(),
            read_source(p)?,
            Manifest::source_edition(Path::new(p)).unwrap_or(Edition::V05),
        ),
        None => (
            "packages/slime_lints/src/lib.slime".to_owned(),
            DEFAULT_RULES_SLIME.to_owned(),
            Edition::V05,
        ),
    };
    let mir = compile_to_mir_for_target_with_edition(
        "slime_lints",
        &rules_src,
        BuildProfile::Dev,
        TargetKind::Native.pointer_width(),
        rules_ed,
    )
    .map_err(|diags| {
        format!(
            "failed to compile lint rules `{rules_label}`: {}",
            diags
                .iter()
                .map(|d| d.message.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        )
    })?;
    let mut vm = Vm::new(&mir);
    let has_rule = |name: &str| mir.func_by_name(name).is_some();

    let files = crate::fix::collect_target_files(raw)?;
    let mut findings = Vec::new();
    let mut rules_executed = 0usize;

    for file in &files {
        let label = file.display().to_string();
        let source = read_source(&label)?;
        let edition = Manifest::source_edition(file).unwrap_or(Edition::V04);
        let mut db = SlimeDb::new();
        let rep = db.set_file_with_edition(&label, &source, TargetKind::Native, edition);
        let Some(hir) = db.hir(rep.file) else {
            continue;
        };
        let lenses: BTreeMap<String, _> = db
            .code_lenses(rep.file)
            .into_iter()
            .map(|l| (l.fn_name.clone(), l))
            .collect();
        let doc_lines: BTreeMap<String, bool> = collect_fn_doc_presence(&source);

        for f in hir.fns.values() {
            if hir.is_std_def(f.def_id) {
                continue;
            }
            let start = (f.span.start as usize).min(source.len());
            let end = (f.span.end as usize).min(source.len());
            let fn_slice = source.get(start..end).unwrap_or("");
            let line = 1 + source[..start].bytes().filter(|&b| b == b'\n').count();
            let line_count = fn_slice.lines().count().max(1) as i32;
            let param_count = f.params.len() as i32;
            let max_depth = parse_max_control_nesting(fn_slice, edition) as i32;
            let cap_count = f.needs.len() as i32;
            let is_pub = i32::from(f.vis.is_pub());
            let has_doc = i32::from(doc_lines.get(&f.name).copied().unwrap_or(false));
            let is_main = i32::from(f.name == "main");
            let is_method = i32::from(f.owner.is_some());
            let is_extern = i32::from(f.body.is_none());
            let is_no_alloc = i32::from(f.attrs.is_no_alloc);
            let lens = lenses.get(&f.name);
            let alloc_count = lens.map_or(0, |l| l.allocs as i32);
            let trap_count = lens.map_or(0, |l| l.traps as i32);
            let has_placeholder = i32::from(has_placeholder_trap_call(fn_slice, edition));
            let snake = i32::from(is_snake_case(&f.name));
            let ref_count = db
                .file_index(rep.file)
                .map_or(1, |idx| idx.references_of_def(f.def_id).len().saturating_sub(1))
                as i32;

            let checks: &[(&str, &str, Vec<Value>, &str)] = &[
                (
                    "sl001_pub_fn_missing_doc",
                    "SL001",
                    vec![Value::I32(is_pub), Value::I32(has_doc), Value::I32(is_main)],
                    "public function is missing a doc comment (`///`)",
                ),
                (
                    "sl002_long_function",
                    "SL002",
                    vec![Value::I32(line_count)],
                    "function exceeds recommended line budget",
                ),
                (
                    "sl003_too_many_params",
                    "SL003",
                    vec![Value::I32(param_count)],
                    "function declares too many parameters",
                ),
                (
                    "sl004_deep_nesting",
                    "SL004",
                    vec![Value::I32(max_depth)],
                    "function has deep control-flow nesting",
                ),
                (
                    "sl005_broad_capabilities",
                    "SL005",
                    vec![Value::I32(cap_count)],
                    "function requests a broad capability surface",
                ),
                (
                    "sl006_alloc_in_no_alloc",
                    "SL006",
                    vec![Value::I32(is_no_alloc), Value::I32(alloc_count)],
                    "`@no_alloc` function contains MIR allocation sites",
                ),
                (
                    "sl007_pub_placeholder_trap",
                    "SL007",
                    vec![Value::I32(is_pub), Value::I32(has_placeholder)],
                    "public function contains placeholder `todo`/`panic` marker",
                ),
                (
                    "sl008_non_snake_case_fn",
                    "SL008",
                    vec![Value::I32(snake), Value::I32(is_extern)],
                    "function name should use `snake_case`",
                ),
                (
                    "sl009_unused_private_fn",
                    "SL009",
                    vec![
                        Value::I32(is_pub),
                        Value::I32(is_main),
                        Value::I32(is_method),
                        Value::I32(ref_count),
                    ],
                    "private function appears unused",
                ),
                (
                    "sl010_high_trap_density",
                    "SL010",
                    vec![Value::I32(trap_count), Value::I32(line_count)],
                    "function has high checked-trap density",
                ),
            ];
            for (rule_fn, code, args, msg) in checks {
                if !has_rule(rule_fn) {
                    continue;
                }
                rules_executed += 1;
                let sev_code = eval_rule(&mut vm, &mir, rule_fn, args.clone())?;
                if let Some(severity) = severity_label(sev_code) {
                    findings.push(LintFinding {
                        code,
                        severity,
                        file: label.clone(),
                        line,
                        function: f.name.clone(),
                        message: (*msg).to_owned(),
                    });
                }
            }
        }
    }
    findings.sort_unstable_by(|a, b| {
        a.file
            .cmp(&b.file)
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.code.cmp(b.code))
    });
    Ok(LintReport {
        files: files.len(),
        rules_source: rules_label,
        rules_executed,
        findings,
    })
}

fn collect_fn_doc_presence(source: &str) -> BTreeMap<String, bool> {
    let mut map = BTreeMap::new();
    let mut saw_doc = false;
    for line in source.lines() {
        let t = line.trim();
        if t.starts_with("///") {
            saw_doc = true;
            continue;
        }
        if t.starts_with('@') || t.is_empty() {
            continue;
        }
        let rest = t.strip_prefix("pub ").unwrap_or(t);
        if let Some(after_fn) = rest.strip_prefix("fn ") {
            let name: String = after_fn
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                map.insert(name, saw_doc);
            }
        }
        saw_doc = false;
    }
    map
}
