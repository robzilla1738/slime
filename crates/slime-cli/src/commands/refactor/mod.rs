//! `slime refactor` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"refactor"##,
    about: r##"Preview or apply semantic refactors and project-wide API migrations"##,
    help: &[HelpBlock {
        order: 94,
        text: r##"  refactor <kind> <file|pkg> [--offset N] [--end N] [--name NEW] [--to DEST] [--type T] [--spec JSON] [--expect-sha256 HEX] [--apply] [--json]"##,
    }],
    options: &[
        OptionSpec { flags: &[r##"--offset"##], value: Some(r##"N"##), help: r##"Start byte offset"## },
        OptionSpec { flags: &[r##"--end"##], value: Some(r##"N"##), help: r##"End byte offset for extract-fn"## },
        OptionSpec { flags: &[r##"--name"##], value: Some(r##"NEW"##), help: r##"New identifier name"## },
        OptionSpec { flags: &[r##"--to"##], value: Some(r##"DEST"##), help: r##"Destination file or package"## },
        OptionSpec { flags: &[r##"--type"##], value: Some(r##"T"##), help: r##"Target type name for move-method"## },
        OptionSpec { flags: &[r##"--spec"##], value: Some(r##"JSON"##), help: r##"Migration spec JSON file"## },
        OptionSpec { flags: &[r##"--expect-sha256"##], value: Some(r##"HEX"##), help: r##"Refuse stale writes if SHA-256 differs"## },
        OptionSpec { flags: &[r##"--remove-def"##], value: None, help: r##"Delete callee definition after inlining"## },
        OptionSpec { flags: &[r##"--apply"##], value: None, help: r##"Write verified refactor edits to disk"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON preview/report"## },
    ],
    json: JsonSpec::Flag {
        flag: "--json",
        schema: "schema_version,kind,summary,applied,file_sha256,impacted_files,impacted_packages,untouched_packages,preserved_build_identities,edits,file_changes,preview_diff",
    },
    agent: None,
    run,
};

struct RefactorArgs {
    kind: String,
    path: String,
    offset: Option<u32>,
    end: Option<u32>,
    name: Option<String>,
    to: Option<String>,
    target_type: Option<String>,
    spec: Option<String>,
    expect_sha256: Option<String>,
    remove_def: bool,
    apply: bool,
    json: bool,
}

fn parse_refactor(args: &[String]) -> Result<RefactorArgs, String> {
    let mut pos = Vec::new();
    let mut offset = None;
    let mut end = None;
    let mut name = None;
    let mut to = None;
    let mut target_type = None;
    let mut spec = None;
    let mut expect_sha256 = None;
    let mut remove_def = false;
    let mut apply = false;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--offset" => {
                i += 1;
                offset = Some(args.get(i).ok_or("missing --offset")?.parse::<u32>().map_err(|_| "invalid --offset")?);
            }
            "--end" => {
                i += 1;
                end = Some(args.get(i).ok_or("missing --end")?.parse::<u32>().map_err(|_| "invalid --end")?);
            }
            "--name" => { i += 1; name = Some(args.get(i).ok_or("missing --name")?.clone()); }
            "--to" => { i += 1; to = Some(args.get(i).ok_or("missing --to")?.clone()); }
            "--type" => { i += 1; target_type = Some(args.get(i).ok_or("missing --type")?.clone()); }
            "--spec" => { i += 1; spec = Some(args.get(i).ok_or("missing --spec")?.clone()); }
            "--expect-sha256" => { i += 1; expect_sha256 = Some(args.get(i).ok_or("missing --expect-sha256")?.clone()); }
            "--remove-def" => remove_def = true,
            "--apply" => apply = true,
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime refactor`")),
            p => pos.push(p.to_owned()),
        }
        i += 1;
    }
    if pos.len() != 2 {
        return Err("usage: slime refactor <extract-fn|inline|organize-imports|move-module|move-method|add-match-arms|migrate|rename> <file|pkg> [options]".to_owned());
    }
    Ok(RefactorArgs {
        kind: pos[0].clone(),
        path: pos[1].clone(),
        offset,
        end,
        name,
        to,
        target_type,
        spec,
        expect_sha256,
        remove_def,
        apply,
        json,
    })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_refactor(args).map_err(CliError::usage)?;
    let (db, fid) = crate::refactor::load_db_for_path(&a.path).map_err(CliError::runtime)?;
    let plan = match a.kind.as_str() {
        "extract-fn" => db.plan_extract_function(
            fid,
            a.offset.ok_or_else(|| CliError::usage("extract-fn requires --offset"))?,
            a.end.ok_or_else(|| CliError::usage("extract-fn requires --end"))?,
            a.name.as_deref().ok_or_else(|| CliError::usage("extract-fn requires --name"))?,
        ),
        "inline" => db.plan_inline(
            fid,
            a.offset.ok_or_else(|| CliError::usage("inline requires --offset"))?,
            a.remove_def,
        ),
        "organize-imports" => db.plan_organize_imports(fid),
        "move-module" => db.plan_move_module(
            fid,
            a.to.as_deref().ok_or_else(|| CliError::usage("move-module requires --to"))?,
        ),
        "move-method" => db.plan_move_method(
            fid,
            a.offset.ok_or_else(|| CliError::usage("move-method requires --offset"))?,
            a.to.as_deref().ok_or_else(|| CliError::usage("move-method requires --to"))?,
            a.target_type.as_deref(),
        ),
        "add-match-arms" => db.plan_missing_match_arms(
            fid,
            a.offset.ok_or_else(|| CliError::usage("add-match-arms requires --offset"))?,
        ),
        "rename" => {
            let off = a.offset.ok_or_else(|| CliError::usage("rename requires --offset"))?;
            let new_name = a.name.as_deref().ok_or_else(|| CliError::usage("rename requires --name"))?;
            db.plan_rename(fid, off, new_name).map(|rp| slime_db::RefactorPlan {
                kind: "rename".to_owned(),
                summary: format!("Rename `{}` to `{}`", rp.old_name, rp.new_name),
                edits: rp
                    .edits
                    .into_iter()
                    .map(|e| slime_db::RefactorEdit {
                        file: e.file,
                        path: e.path,
                        span: e.span,
                        expected_old_text: e.expected_old_text,
                        new_text: e.new_text,
                    })
                    .collect(),
                file_changes: Vec::new(),
                file_sha256: rp.file_sha256,
                impacted_files: Vec::new(),
                impacted_packages: Vec::new(),
                untouched_packages: Vec::new(),
                preserved_build_identities: Default::default(),
                preview_diff: String::new(),
            })
        }
        "migrate" => {
            let spec_path = a.spec.as_deref().ok_or_else(|| CliError::usage("migrate requires --spec"))?;
            let steps = crate::refactor::parse_migration_spec(&db, fid, spec_path)
                .map_err(CliError::runtime)?;
            db.plan_api_migration(&steps)
        }
        other => return Err(CliError::usage(format!("unknown refactor kind `{other}`"))),
    }
    .map_err(CliError::runtime)?;

    crate::refactor::apply_if_requested(&plan, a.apply, a.expect_sha256.as_deref())
        .map_err(CliError::runtime)?;
    if a.json {
        println!("{}", crate::refactor::plan_to_json(&plan, a.apply));
    } else {
        println!("{}", plan.summary);
        if !plan.preview_diff.is_empty() {
            print!("{}", plan.preview_diff);
        }
        if !plan.untouched_packages.is_empty() {
            println!("untouched packages: {}", plan.untouched_packages.join(", "));
        }
        if a.apply {
            println!("applied {} edit(s).", plan.edits.len());
        } else {
            println!("preview only (pass --apply to write).");
        }
    }
    Ok(0)
}
