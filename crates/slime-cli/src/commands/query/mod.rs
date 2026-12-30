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
    use slime_lsp::json::{obj, JsonValue as J};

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
    let mut full_sm = SourceMap::new();
    for sf in db.source_map().files() {
        if !sf.name().is_empty() {
            let _ = full_sm.add_file_with_id(sf.id(), sf.name().to_owned(), sf.source().to_owned());
        }
    }
    for sf in slime_db::std_source_map().files() {
        let _ = full_sm.add_file_with_id(sf.id(), sf.name().to_owned(), sf.source().to_owned());
    }

    let j_opt_str = |v: Option<String>| v.map_or(J::Null, J::String);
    let j_strs = |xs: Vec<String>| J::Array(xs.into_iter().map(J::String).collect());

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
            Ok(obj([
                ("schema_version", J::Number(2.0)),
                ("file", J::String(path.to_owned())),
                ("snapshot_digest", j_opt_str(digest)),
                ("error_count", J::Number(diags.iter().filter(|d| d.is_error()).count() as f64)),
                ("warning_count", J::Number(diags.iter().filter(|d| d.severity == slime_diagnostics::Severity::Warning).count() as f64)),
            ])
            .to_json_string())
        }
        "workspace-symbols" => {
            let items = db
                .workspace_symbols(text_arg.unwrap_or(""))
                .into_iter()
                .map(|s| {
                    let span_json = slime_diagnostics::render_span_json(s.span, &full_sm);
                    let span_val = slime_lsp::json::parse_json(&span_json).unwrap_or(J::Null);
                    obj([
                        ("name", J::String(s.name)),
                        ("container_name", j_opt_str(s.container_name)),
                        ("kind", J::String(format!("{:?}", s.kind))),
                        ("path", J::String(s.path)),
                        ("span", span_val),
                        ("detail", j_opt_str(s.detail)),
                    ])
                })
                .collect();
            Ok(obj([
                ("schema_version", J::Number(2.0)),
                ("snapshot_digest", j_opt_str(digest)),
                ("symbols", J::Array(items)),
            ])
            .to_json_string())
        }
        "rename" => {
            let off = offset.ok_or_else(|| "rename requires `--offset N`".to_owned())?;
            let new_name = text_arg.ok_or_else(|| "rename requires `--name NEW`".to_owned())?;
            let plan = db.plan_rename(file, off, new_name)?;
            if let Some(expected) = expect_sha256 {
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
                    let span_val = slime_lsp::json::parse_json(&slime_diagnostics::render_span_json(e.span, &full_sm))
                        .unwrap_or(J::Null);
                    obj([
                        ("path", J::String(e.path)),
                        ("span", span_val),
                        ("expected_old_text", J::String(e.expected_old_text)),
                        ("new_text", J::String(e.new_text)),
                    ])
                })
                .collect();
            Ok(obj([
                ("schema_version", J::Number(2.0)),
                ("applied", J::Bool(apply)),
                ("old_name", J::String(plan.old_name)),
                ("new_name", J::String(plan.new_name)),
                ("file_sha256", hashes),
                ("edits", J::Array(edits)),
            ])
            .to_json_string())
        }
        "type-at-point" => {
            let off = offset.unwrap_or(0);
            match db.type_at_point(file, off) {
                Some(t) => {
                    let span_val = slime_lsp::json::parse_json(&slime_diagnostics::render_span_json(t.span, &full_sm))
                        .unwrap_or(J::Null);
                    Ok(obj([
                        ("schema_version", J::Number(2.0)),
                        ("snapshot_digest", j_opt_str(digest)),
                        ("label", J::String(t.label)),
                        ("type", J::String(t.type_str)),
                        ("span", span_val),
                        ("origin_kind", J::String(t.origin_kind.to_owned())),
                        ("attrs", j_strs(t.attrs)),
                        ("declared_uses", j_strs(t.declared_uses)),
                        ("inferred_uses", j_strs(t.inferred_uses)),
                        ("is_copy", J::Bool(t.is_copy)),
                        ("is_linear", J::Bool(t.is_linear)),
                        ("is_mut", J::Bool(t.is_mut)),
                    ])
                    .to_json_string())
                }
                None => Ok("null".to_owned()),
            }
        }
        "expansion-origins" => {
            let off = offset.unwrap_or(0);
            match db.expansion_origins(file, off) {
                Some(o) => Ok(obj([
                    ("schema_version", J::Number(2.0)),
                    ("snapshot_digest", j_opt_str(digest)),
                    ("kind", J::String(o.kind.to_owned())),
                    ("name", J::String(o.name)),
                    ("origin_path", j_opt_str(o.origin_path)),
                    ("generic_params", j_strs(o.generic_params)),
                    ("type_args", j_strs(o.type_args)),
                    ("chain", j_strs(o.chain)),
                ])
                .to_json_string()),
                None => Ok("null".to_owned()),
            }
        }
        "legal-next-calls" => {
            let off = offset.unwrap_or(0);
            let info = db.legal_next_calls(file, off);
            let calls = info
                .calls
                .into_iter()
                .map(|c| {
                    obj([
                        ("label", J::String(c.label)),
                        ("kind", J::String(format!("{:?}", c.kind))),
                        ("detail", j_opt_str(c.detail)),
                        ("requires_caps", j_strs(c.requires_caps)),
                        ("missing_caps", j_strs(c.missing_caps)),
                        ("callable_now", J::Bool(c.callable_now)),
                        ("mutates", J::Bool(c.mutates)),
                        ("consumes", J::Bool(c.consumes)),
                        ("alloc_warning", j_opt_str(c.alloc_warning)),
                        ("blocked_reason", j_opt_str(c.blocked_reason)),
                    ])
                })
                .collect();
            Ok(obj([
                ("schema_version", J::Number(2.0)),
                ("snapshot_digest", j_opt_str(digest)),
                ("enclosing_fn", j_opt_str(info.enclosing_fn)),
                ("available_caps", j_strs(info.available_caps)),
                ("is_no_alloc", J::Bool(info.is_no_alloc)),
                ("is_gpu", J::Bool(info.is_gpu)),
                ("calls", J::Array(calls)),
            ])
            .to_json_string())
        }
        "owner-chain" => {
            let off = offset.unwrap_or(0);
            match db.owner_chain(file, off) {
                Some(c) => Ok(obj([
                    ("schema_version", J::Number(2.0)),
                    ("snapshot_digest", j_opt_str(digest)),
                    ("enclosing_fn", j_opt_str(c.enclosing_fn)),
                    ("symbol", J::String(c.symbol)),
                    ("mode", J::String(c.mode)),
                    ("is_mut", J::Bool(c.is_mut)),
                    ("is_copy", J::Bool(c.is_copy)),
                    ("is_linear", J::Bool(c.is_linear)),
                    ("is_world", J::Bool(c.is_world)),
                    ("from_sources", j_strs(c.from_sources)),
                    ("return_from", j_strs(c.return_from)),
                    ("chain", j_strs(c.chain)),
                ])
                .to_json_string()),
                None => Ok("null".to_owned()),
            }
        }
        "capability-paths" => {
            let paths = db
                .capability_paths(file, offset)
                .into_iter()
                .map(|cp| {
                    obj([
                        ("function", J::String(cp.function)),
                        ("capability", J::String(cp.capability)),
                        ("declared", J::Bool(cp.declared)),
                        ("missing", J::Bool(cp.missing)),
                        ("grant_hint", J::String(cp.grant_hint.to_owned())),
                        ("path", j_strs(cp.path)),
                    ])
                })
                .collect();
            Ok(obj([
                ("schema_version", J::Number(2.0)),
                ("snapshot_digest", j_opt_str(digest)),
                ("paths", J::Array(paths)),
            ])
            .to_json_string())
        }
        "signature-help" => {
            let off = offset.unwrap_or(0);
            match db.signature_help(file, off) {
                Some(sig) => Ok(obj([
                    ("schema_version", J::Number(2.0)),
                    ("label", J::String(sig.label)),
                    ("active_parameter", J::Number(sig.active_parameter as f64)),
                    ("requires_caps", j_strs(sig.requires_caps)),
                    (
                        "parameters",
                        J::Array(
                            sig.parameters
                                .into_iter()
                                .map(|p| {
                                    obj([
                                        ("label", J::String(p.label)),
                                        ("mode", J::String(p.mode.to_owned())),
                                    ])
                                })
                                .collect(),
                        ),
                    ),
                ])
                .to_json_string()),
                None => Ok("null".to_owned()),
            }
        }
        "inlay-hints" => {
            let hints = db
                .inlay_hints(file, slime_diagnostics::Span::new(file, 0, src.len() as u32))
                .into_iter()
                .map(|h| {
                    obj([
                        ("offset", J::Number(f64::from(h.offset))),
                        ("label", J::String(h.label)),
                        ("kind", J::String(format!("{:?}", h.kind))),
                    ])
                })
                .collect();
            Ok(obj([
                ("schema_version", J::Number(2.0)),
                ("snapshot_digest", j_opt_str(digest)),
                ("hints", J::Array(hints)),
            ])
            .to_json_string())
        }
        "affected-tests" => {
            let info = db.minimal_rebuild_and_tests(file, None);
            Ok(obj([
                ("schema_version", J::Number(2.0)),
                ("snapshot_digest", j_opt_str(info.snapshot_digest)),
                ("direct_callers", j_strs(info.direct_callers)),
                ("affected_tests", j_strs(info.affected_tests)),
                ("all_tests", j_strs(info.all_tests)),
                ("dependent_packages", j_strs(info.dependent_packages)),
            ])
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
