//! CLI refactor, API migration preview/apply, test-explorer, and profiler runner.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use slime_db::{
    apply_refactor_plan_checked, MigrationStep, RefactorPlan, SlimeDb,
};
use slime_lsp::json::{parse_json, JsonValue as J, ObjBuilder};
use slime_pkg::{Manifest, TargetKind};

use crate::commands::{read_source, resolve_package_dir};

pub(crate) fn load_db_for_path(path: &str) -> Result<(SlimeDb, slime_diagnostics::FileId), String> {
    if let Some(pkg_dir) = resolve_package_dir(path) {
        let mut db = SlimeDb::new();
        db.load_workspace(&pkg_dir, TargetKind::Native)
            .map_err(|diags| {
                diags
                    .iter()
                    .map(|d| d.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
            })?;
        let target_path = if Path::new(path).is_file()
            && Path::new(path).extension().is_some_and(|e| e == "slime")
        {
            Path::new(path)
                .canonicalize()
                .unwrap_or_else(|_| PathBuf::from(path))
        } else {
            let ws = db
                .workspace()
                .ok_or_else(|| format!("failed to load workspace `{path}`"))?;
            let (_, pkg) = ws
                .packages
                .iter()
                .find(|(_, p)| {
                    p.root
                        == pkg_dir
                            .canonicalize()
                            .unwrap_or_else(|_| pkg_dir.clone())
                })
                .or_else(|| ws.packages.iter().next())
                .ok_or_else(|| format!("no packages loaded under `{path}`"))?;
            pkg.entry_file.clone()
        };
        let fid = db
            .file_id(&target_path.to_string_lossy())
            .ok_or_else(|| format!("entry `{}` not loaded", target_path.display()))?;
        return Ok((db, fid));
    }
    let src = read_source(path)?;
    let mut db = SlimeDb::new();
    let ed = Manifest::source_edition(Path::new(path))?;
    let rep = db.set_file_with_edition(path, &src, TargetKind::Native, ed);
    Ok((db, rep.file))
}

pub(crate) fn plan_to_json(plan: &RefactorPlan, applied: bool) -> String {
    let edits = plan
        .edits
        .iter()
        .map(|e| {
            ObjBuilder::new()
                .str("path", e.path.clone())
                .n("start_byte", f64::from(e.span.start))
                .n("end_byte", f64::from(e.span.end))
                .str("expected_old_text", e.expected_old_text.clone())
                .str("new_text", e.new_text.clone())
                .build()
        })
        .collect();
    let file_changes = plan
        .file_changes
        .iter()
        .map(|c| {
            ObjBuilder::new()
                .str("path", c.path.clone())
                .s(
                    "kind",
                    match c.kind {
                        slime_db::FileChangeKind::Create => "create",
                        slime_db::FileChangeKind::Delete => "delete",
                    },
                )
                .build()
        })
        .collect();
    let hashes = J::Object(
        plan.file_sha256
            .iter()
            .map(|(k, v)| (k.clone(), J::String(v.clone())))
            .collect(),
    );
    let ids = J::Object(
        plan.preserved_build_identities
            .iter()
            .map(|(k, v)| (k.clone(), J::String(v.clone())))
            .collect(),
    );
    ObjBuilder::new()
        .n("schema_version", 1.0)
        .str("kind", plan.kind.clone())
        .str("summary", plan.summary.clone())
        .b("applied", applied)
        .val("file_sha256", hashes)
        .strs("impacted_files", plan.impacted_files.clone())
        .strs("impacted_packages", plan.impacted_packages.clone())
        .strs("untouched_packages", plan.untouched_packages.clone())
        .val("preserved_build_identities", ids)
        .val("edits", J::Array(edits))
        .val("file_changes", J::Array(file_changes))
        .str("preview_diff", plan.preview_diff.clone())
        .build()
        .to_json_string()
}

pub(crate) fn apply_if_requested(
    plan: &RefactorPlan,
    apply: bool,
    expect_sha256: Option<&str>,
) -> Result<(), String> {
    let expected = if let Some(hex) = expect_sha256 {
        if plan.file_sha256.len() > 1 {
            return Err(format!(
                "`--expect-sha256` requires a single target file (plan touches {} files)",
                plan.file_sha256.len()
            ));
        }
        let mut map = BTreeMap::new();
        if let Some((path, _)) = plan.file_sha256.iter().next() {
            map.insert(path.clone(), hex.to_owned());
        }
        Some(map)
    } else {
        None
    };
    if let Some(ref exp) = expected {
        for (path, want) in exp {
            let norm = want.to_ascii_lowercase();
            if plan.file_sha256.get(path) != Some(&norm) {
                return Err(format!(
                    "stale text for `{path}`: expected sha256 {norm}, found {:?}; refusing to apply",
                    plan.file_sha256.get(path)
                ));
            }
        }
    }
    if apply {
        apply_refactor_plan_checked(plan, expected.as_ref())?;
    }
    Ok(())
}

pub(crate) fn parse_migration_spec(
    db: &SlimeDb,
    default_file: slime_diagnostics::FileId,
    spec_path: &str,
) -> Result<Vec<MigrationStep>, String> {
    let raw = read_source(spec_path)?;
    let parsed = parse_json(&raw).map_err(|e| format!("invalid migration JSON: {e}"))?;
    let arr = parsed
        .get("steps")
        .and_then(J::as_array)
        .ok_or("migration JSON must contain a `steps` array")?;
    let mut steps = Vec::new();
    for step in arr {
        let kind = step
            .get("kind")
            .and_then(J::as_str)
            .ok_or("migration step missing `kind`")?;
        let file = step
            .get("file")
            .and_then(J::as_str)
            .and_then(|p| {
                let canon = Path::new(p)
                    .canonicalize()
                    .unwrap_or_else(|_| PathBuf::from(p));
                db.file_id(p).or_else(|| db.file_id(&canon.to_string_lossy()))
            })
            .unwrap_or(default_file);
        match kind {
            "rename-symbol" => steps.push(MigrationStep::RenameSymbol {
                file,
                offset: step.get("offset").and_then(J::as_u64).ok_or("missing offset")? as u32,
                new_name: step
                    .get("new_name")
                    .and_then(J::as_str)
                    .ok_or("missing new_name")?
                    .to_owned(),
            }),
            "rename-enum-variant" => steps.push(MigrationStep::RenameEnumVariant {
                file,
                enum_name: step.get("enum_name").and_then(J::as_str).ok_or("missing enum_name")?.to_owned(),
                old_variant: step.get("old_variant").and_then(J::as_str).ok_or("missing old_variant")?.to_owned(),
                new_variant: step.get("new_variant").and_then(J::as_str).ok_or("missing new_variant")?.to_owned(),
            }),
            "add-enum-variant" => steps.push(MigrationStep::AddEnumVariant {
                file,
                enum_name: step.get("enum_name").and_then(J::as_str).ok_or("missing enum_name")?.to_owned(),
                variant_decl: step.get("variant_decl").and_then(J::as_str).ok_or("missing variant_decl")?.to_owned(),
                default_arm: step.get("default_arm").and_then(J::as_str).ok_or("missing default_arm")?.to_owned(),
            }),
            "rename-field" => steps.push(MigrationStep::RenameField {
                file,
                struct_name: step.get("struct_name").and_then(J::as_str).ok_or("missing struct_name")?.to_owned(),
                old_field: step.get("old_field").and_then(J::as_str).ok_or("missing old_field")?.to_owned(),
                new_field: step.get("new_field").and_then(J::as_str).ok_or("missing new_field")?.to_owned(),
            }),
            "move-method" => steps.push(MigrationStep::MoveMethod {
                file,
                offset: step.get("offset").and_then(J::as_u64).ok_or("missing offset")? as u32,
                target_pkg: step.get("target_pkg").and_then(J::as_str).ok_or("missing target_pkg")?.to_owned(),
                target_type: step.get("target_type").and_then(J::as_str).map(str::to_owned),
            }),
            "replace-call" => {
                let arg_order = step
                    .get("arg_order")
                    .and_then(J::as_array)
                    .map(|xs| {
                        xs.iter()
                            .filter_map(|v| v.as_u64().map(|n| n as usize))
                            .collect()
                    })
                    .unwrap_or_default();
                steps.push(MigrationStep::ReplaceCall {
                    old_fn: step.get("old_fn").and_then(J::as_str).ok_or("missing old_fn")?.to_owned(),
                    new_fn: step.get("new_fn").and_then(J::as_str).ok_or("missing new_fn")?.to_owned(),
                    arg_order,
                });
            }
            other => return Err(format!("unknown migration step kind `{other}`")),
        }
    }
    Ok(steps)
}
