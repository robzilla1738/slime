//! `slime query` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"query"##,
    about: r##"Incremental DB query for IDE/agent tooling"##,
    help: &[
        HelpBlock { order: 91, text: r##"  query <file|pkg> explain-allocation [--fn NAME] [--offset N] [--json]"## },
        HelpBlock { order: 93, text: r##"  query <file> <kind> [--offset N] [--json]      Incremental DB query for IDE/agent tooling"## },
        HelpBlock { order: 111, text: r##"  query <file.slimerun> <events|tasks|value|last-write> [--at STEP|crash] [--target SPEC] [--json]"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--fn"##], value: Some(r##"NAME"##), help: r##"Function for explain-allocation"## },
        OptionSpec { flags: &[r##"--explain-allocation"##], value: None, help: r##"Explain reachable allocations"## },
        OptionSpec { flags: &[r##"--offset"##], value: Some(r##"N"##), help: r##"Byte offset for cursor queries"## },
        OptionSpec { flags: &[r##"--name"##], value: Some(r##"NEW"##), help: r##"New identifier for rename query"## },
        OptionSpec { flags: &[r##"--query"##], value: Some(r##"TEXT"##), help: r##"Filter text for workspace-symbols query"## },
        OptionSpec { flags: &[r##"--expect-sha256"##], value: Some(r##"HEX"##), help: r##"Abort edit if file hash changed"## },
        OptionSpec { flags: &[r##"--apply"##], value: None, help: r##"Write verified rename edits to disk"## },
        OptionSpec { flags: &[r##"--at"##], value: Some(r##"STEP|crash"##), help: r##"Timeline position for .slimerun queries"## },
        OptionSpec { flags: &[r##"--target"##], value: Some(r##"SPEC"##), help: r##"Target scope for .slimerun queries"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON output"## },
    ],
    json: JsonSpec::Always { schema: "updates,cache_hits,checks_run | diagnostics/hover/definition/symbols JSON | query slimerun JSON | allocation JSON" },
    agent: Some(AgentToolSpec {
    name: r##"slime_query"##,
    description: r##"Query a recorded .slimerun session or a Slime file/package (diagnostics-grouped, workspace-symbols, rename, type-at-point, expansion-origins, legal-next-calls, owner-chain, capability-paths, signature-help, inlay-hints, affected-tests, snapshot)."##,
    args: &[
        AgentArg { name: r##"path"##, kind: AgentArgType::String, minimum: None, required: true },
        AgentArg { name: r##"kind"##, kind: AgentArgType::String, minimum: None, required: true },
        AgentArg { name: r##"offset"##, kind: AgentArgType::Integer, minimum: Some(0), required: false },
        AgentArg { name: r##"name"##, kind: AgentArgType::String, minimum: None, required: false },
        AgentArg { name: r##"expect_sha256"##, kind: AgentArgType::String, minimum: None, required: false },
        AgentArg { name: r##"apply"##, kind: AgentArgType::Boolean, minimum: None, required: false },
        AgentArg { name: r##"at"##, kind: AgentArgType::String, minimum: None, required: false },
        AgentArg { name: r##"target"##, kind: AgentArgType::String, minimum: None, required: false },
    ],
    additional_properties: false,
    order: 70,
    handler: crate::mcp::tool_query_slimerun,
}),
    run,
};

/// Executes any v1 or unified T06 query over one `SlimeDb` snapshot (shared by CLI and MCP).
pub(crate) fn run_code_query_json(
    path: &str,
    query: &str,
    offset: Option<u32>,
    text_arg: Option<&str>,
    expect_sha256: Option<&str>,
    apply: bool,
) -> Result<String, String> {
    use slime_lsp::json::{JsonValue as J, ObjBuilder};

    let (mut db, file) = if let Some(pkg_dir) = resolve_package_dir(path) {
        let mut db = SlimeDb::new();
        db.load_workspace(&pkg_dir, TargetKind::Native)
            .map_err(|diags| {
                diags
                    .iter()
                    .map(|d| d.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
            })?;
        let target_path = if Path::new(path).is_file() && Path::new(path).extension().is_some_and(|e| e == "slime") {
            Path::new(path).canonicalize().unwrap_or_else(|_| PathBuf::from(path))
        } else {
            let ws = db.workspace().ok_or_else(|| format!("failed to load workspace `{path}`"))?;
            let (_, pkg) = ws
                .packages
                .iter()
                .find(|(_, p)| p.root == pkg_dir.canonicalize().unwrap_or_else(|_| pkg_dir.clone()))
                .or_else(|| ws.packages.iter().next())
                .ok_or_else(|| format!("no packages loaded under `{path}`"))?;
            pkg.entry_file.clone()
        };
        let fid = db
            .file_id(&target_path.to_string_lossy())
            .ok_or_else(|| format!("package entry `{}` not loaded", target_path.display()))?;
        (db, fid)
    } else {
        let source = read_source(path)?;
        let mut db = SlimeDb::new();
        let report = db.set_file_with_edition(
            path,
            &source,
            TargetKind::Native,
            Manifest::source_edition(Path::new(path))?,
        );
        (db, report.file)
    };
    let _ = &mut db;
    let src = db.source(file).unwrap_or("");
    let digest = db.snapshot_digest(file);
    let full_sm = db.full_source_map();
    let span_val = |sp: slime_diagnostics::Span| -> J {
        let Some(sf) = full_sm.get(sp.file) else {
            return J::Null;
        };
        let s = sf.line_col(sp.start);
        let e = sf.line_col(sp.end);
        ObjBuilder::new()
            .n("file_id", f64::from(sp.file.0))
            .s("file", sf.name())
            .n("start_byte", f64::from(sp.start))
            .n("end_byte", f64::from(sp.end))
            .n("start_line", s.line as f64)
            .n("start_col", s.column as f64)
            .n("end_line", e.line as f64)
            .n("end_col", e.column as f64)
            .build()
    };

    match query {
        "diagnostics-grouped" => {
            let mut diags = db.diagnostics(file);
            if diags.iter().any(Diagnostic::is_error) {
                if let Some(le) = db.linked_entry(file) {
                    diags = le.diagnostics;
                }
            } else {
                diags.extend(db.cross_pkg_diagnostics_for_file(file));
            }
            let next = if diags.iter().any(Diagnostic::is_error) {
                format!("slime fix {path} --plan --json")
            } else {
                "ok".to_owned()
            };
            Ok(slime_diagnostics::render_diagnostics_grouped_json(
                &diags,
                &full_sm,
                digest.as_deref(),
                Some(&next),
            ))
        }
        "snapshot" => {
            let diags = db.diagnostics(file);
            Ok(ObjBuilder::new()
                .n("schema_version", 2.0)
                .s("file", path)
                .opt("snapshot_digest", digest)
                .n("error_count", diags.iter().filter(|d| d.is_error()).count() as f64)
                .n("warning_count", diags.iter().filter(|d| d.severity == slime_diagnostics::Severity::Warning).count() as f64)
                .build()
                .to_json_string())
        }
        "workspace-symbols" => {
            let items = db
                .workspace_symbols(text_arg.unwrap_or(""))
                .into_iter()
                .map(|s| {
                    ObjBuilder::new()
                        .str("name", s.name)
                        .opt("container_name", s.container_name)
                        .str("kind", format!("{:?}", s.kind))
                        .str("path", s.path)
                        .val("span", span_val(s.span))
                        .opt("detail", s.detail)
                        .build()
                })
                .collect();
            Ok(ObjBuilder::new()
                .n("schema_version", 2.0)
                .opt("snapshot_digest", digest)
                .val("symbols", J::Array(items))
                .build()
                .to_json_string())
        }
        "rename" => {
            let off = offset.ok_or_else(|| "rename requires `--offset N`".to_owned())?;
            let new_name = text_arg.ok_or_else(|| "rename requires `--name NEW`".to_owned())?;
            let plan = db.plan_rename(file, off, new_name)?;
            if let Some(expected) = expect_sha256 {
                if plan.file_sha256.len() > 1 {
                    return Err(format!(
                        "`--expect-sha256` requires a single target file (rename touches {} files)",
                        plan.file_sha256.len()
                    ));
                }
                let norm = expected.to_ascii_lowercase();
                for (fpath, actual) in &plan.file_sha256 {
                    if actual != &norm {
                        return Err(format!(
                            "stale text for `{fpath}`: expected sha256 {norm}, found {actual}; refusing to write"
                        ));
                    }
                }
            }
            if apply {
                let mut by_path: BTreeMap<String, Vec<slime_diagnostics::Suggestion>> = BTreeMap::new();
                for e in &plan.edits {
                    by_path.entry(e.path.clone()).or_default().push(
                        slime_diagnostics::Suggestion::safe("rename", e.span, e.new_text.clone()),
                    );
                }
                // Verify all files on disk still match planned SHA-256 before writing any file.
                let mut staged = Vec::new();
                for (fpath, edits) in by_path {
                    let current = read_source(&fpath)?;
                    let actual = slime_pkg::sha256_hex(current.as_bytes());
                    if plan.file_sha256.get(&fpath) != Some(&actual) {
                        return Err(format!(
                            "stale text for `{fpath}`: file changed before apply; refusing to write"
                        ));
                    }
                    let (rewritten, accepted) =
                        slime_diagnostics::apply_non_overlapping_edits(&current, &edits);
                    if accepted.len() != edits.len() {
                        return Err(format!(
                            "overlapping or invalid rename edits in `{fpath}`; refusing to write"
                        ));
                    }
                    staged.push((fpath, rewritten));
                }
                for (fpath, rewritten) in staged {
                    fs::write(&fpath, rewritten)
                        .map_err(|e| format!("failed to write `{fpath}`: {e}"))?;
                }
            }
            let hashes = J::Object(
                plan.file_sha256
                    .into_iter()
                    .map(|(k, v)| (k, J::String(v)))
                    .collect(),
            );
            let edits = plan
                .edits
                .into_iter()
                .map(|e| {
                    ObjBuilder::new()
                        .str("path", e.path)
                        .val("span", span_val(e.span))
                        .str("expected_old_text", e.expected_old_text)
                        .str("new_text", e.new_text)
                        .build()
                })
                .collect();
            Ok(ObjBuilder::new()
                .n("schema_version", 2.0)
                .b("applied", apply)
                .str("old_name", plan.old_name)
                .str("new_name", plan.new_name)
                .val("file_sha256", hashes)
                .val("edits", J::Array(edits))
                .build()
                .to_json_string())
        }
        "type-at-point"
        | "expansion-origins"
        | "legal-next-calls"
        | "owner-chain"
        | "capability-paths"
        | "affected-tests" => slime_lsp::server::unified_query_json(&db, file, query, offset)
            .map(|v| v.to_json_string()),
        "signature-help" => match db.signature_help(file, offset.unwrap_or(0)) {
            Some(sig) => {
                let params = sig
                    .parameters
                    .into_iter()
                    .map(|p| ObjBuilder::new().str("label", p.label).s("mode", p.mode).build())
                    .collect();
                Ok(ObjBuilder::new()
                    .n("schema_version", 2.0)
                    .str("label", sig.label)
                    .n("active_parameter", sig.active_parameter as f64)
                    .strs("requires_caps", sig.requires_caps)
                    .val("parameters", J::Array(params))
                    .build()
                    .to_json_string())
            }
            None => Ok("null".to_owned()),
        },
        "inlay-hints" => {
            let hints = db
                .inlay_hints(file, slime_diagnostics::Span::new(file, 0, src.len() as u32))
                .into_iter()
                .map(|h| {
                    ObjBuilder::new()
                        .n("offset", f64::from(h.offset))
                        .str("label", h.label)
                        .str("kind", format!("{:?}", h.kind))
                        .build()
                })
                .collect();
            Ok(ObjBuilder::new()
                .n("schema_version", 2.0)
                .opt("snapshot_digest", digest)
                .val("hints", J::Array(hints))
                .build()
                .to_json_string())
        }
        "explain-type" => match db.explain_inferred_type(file, offset.unwrap_or(0)) {
            Some(ex) => Ok(ObjBuilder::new()
                .n("schema_version", 2.0)
                .str("label", ex.label)
                .str("type", ex.type_str)
                .val("span", span_val(ex.span))
                .str("rule", ex.rule)
                .strs("reasons", ex.reasons)
                .strs("declared_uses", ex.declared_uses)
                .strs("inferred_uses", ex.inferred_uses)
                .str("borrow_mode", ex.borrow_mode)
                .b("is_copy", ex.is_copy)
                .b("is_linear", ex.is_linear)
                .b("is_no_alloc", ex.is_no_alloc)
                .n("traps", ex.traps as f64)
                .n("allocs", ex.allocs as f64)
                .build()
                .to_json_string()),
            None => Ok("null".to_owned()),
        },
        "test-explorer" => {
            let items = db
                .test_explorer(Some(file))
                .into_iter()
                .map(|t| {
                    ObjBuilder::new()
                        .str("name", t.name)
                        .str("path", t.path)
                        .n("line", t.line as f64)
                        .strs("needs", t.needs)
                        .b("is_property", t.is_property)
                        .b("has_replay", t.has_replay)
                        .build()
                })
                .collect();
            Ok(ObjBuilder::new()
                .n("schema_version", 2.0)
                .opt("snapshot_digest", digest)
                .val("tests", J::Array(items))
                .build()
                .to_json_string())
        }
        "profile" => {
            let items = db
                .profile_summary(file)
                .into_iter()
                .map(|p| {
                    ObjBuilder::new()
                        .str("function", p.fn_name)
                        .str("path", p.path)
                        .n("line", p.line as f64)
                        .n("traps", p.traps as f64)
                        .n("allocs", p.allocs as f64)
                        .b("no_alloc", p.is_no_alloc)
                        .opt("gpu_stage", p.gpu_stage.map(str::to_owned))
                        .s("growth", p.growth)
                        .strs("needs", p.needs)
                        .n("line_count", p.line_count as f64)
                        .n("max_nesting", p.max_nesting as f64)
                        .build()
                })
                .collect();
            Ok(ObjBuilder::new()
                .n("schema_version", 2.0)
                .opt("snapshot_digest", digest)
                .val("functions", J::Array(items))
                .build()
                .to_json_string())
        }
        _ => db
            .query_json(query, file, offset)
            .map_err(|e| format!("query failed: {e:?}")),
    }
}

enum QueryArgs {
    Slimerun { path: String, kind: String, at: Option<String>, target: Option<String>, json: bool },
    Allocation { file: String, func: Option<String>, offset: Option<u32>, json: bool },
    Query {
        file: String,
        query: String,
        offset: Option<u32>,
        text_arg: Option<String>,
        expect_sha256: Option<String>,
        apply: bool,
    },
}

fn parse_query(args: &[String]) -> Result<QueryArgs, String> {
    if args.first().is_some_and(|a| a.ends_with(".slimerun")) {
        let path = args[0].clone();
        let mut kind = None;
        let mut at = None;
        let mut target = None;
        let mut json = false;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--at" => at = Some(next_arg(args, &mut i, "--at")?),
                "--target" => target = Some(next_arg(args, &mut i, "--target")?),
                "--json" => json = true,
                f if f.starts_with('-') => {
                    return Err(format!("unknown option `{f}` for `slime query <.slimerun>`"));
                }
                p => {
                    if kind.is_some() {
                        return Err(format!("unexpected extra argument `{p}`"));
                    }
                    kind = Some(p.to_owned());
                }
            }
            i += 1;
        }
        return Ok(QueryArgs::Slimerun {
            path,
            kind: kind.ok_or_else(|| "missing query kind (events|tasks|value|last-write)".to_owned())?,
            at,
            target,
            json,
        });
    }
    let mut pos = Vec::new();
    let mut offset = None;
    let mut text_arg = None;
    let mut expect_sha256 = None;
    let mut apply = false;
    let mut json = false;
    let mut func = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--fn" => func = Some(next_arg(args, &mut i, "--fn")?),
            "--explain-allocation" => pos.push("explain-allocation".to_owned()),
            "--offset" => {
                let raw = next_arg(args, &mut i, "--offset")?;
                let v: u32 = raw
                    .parse()
                    .map_err(|_| format!("invalid `--offset` value `{raw}`"))?;
                offset = Some(v);
            }
            "--name" => text_arg = Some(next_arg(args, &mut i, "--name")?),
            "--query" => text_arg = Some(next_arg(args, &mut i, "--query")?),
            "--expect-sha256" => expect_sha256 = Some(next_arg(args, &mut i, "--expect-sha256")?),
            "--apply" => apply = true,
            "--json" => json = true,
            f if f.starts_with('-') => {
                return Err(format!("unknown option `{f}` for `slime query`"));
            }
            p => pos.push(p.to_owned()),
        }
        i += 1;
    }
    if pos.len() != 2 {
        return Err("usage: slime query <file|pkg> <diagnostics|diagnostics-grouped|hover|definition|symbols|workspace-symbols|completions|references|rename|type-at-point|expansion-origins|legal-next-calls|owner-chain|capability-paths|signature-help|inlay-hints|affected-tests|snapshot|stats> [--offset N] [--name NEW|--query TEXT] [--expect-sha256 HEX] [--apply] [--json]".to_owned());
    }
    if pos[1] == "explain-allocation" {
        return Ok(QueryArgs::Allocation { file: pos[0].clone(), func, offset, json });
    }
    if func.is_some() {
        return Err("--fn requires explain-allocation".into());
    }
    Ok(QueryArgs::Query {
        file: pos[0].clone(),
        query: pos[1].clone(),
        offset,
        text_arg,
        expect_sha256,
        apply,
    })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    use slime_db::costs::Program;
    match parse_query(args).map_err(CliError::usage)? {
        QueryArgs::Slimerun { path, kind, at, target, json } =>
            crate::v05_cli::cmd_query_slimerun(&path, &kind, at.as_deref(), target.as_deref(), json).map_err(CliError::runtime),
        QueryArgs::Allocation { file, func, offset, json } => Program::load(&file, None, "native")
            .and_then(|p| p.allocations(func.as_deref(), offset, json))
            .map(|report| { println!("{report}"); 0 })
            .map_err(CliError::runtime),
        QueryArgs::Query { file, query, offset, text_arg, expect_sha256, apply } => {
            let out = run_code_query_json(
                &file,
                &query,
                offset,
                text_arg.as_deref(),
                expect_sha256.as_deref(),
                apply,
            )
            .map_err(CliError::runtime)?;
            println!("{out}");
            Ok(0)
        }
    }
}
