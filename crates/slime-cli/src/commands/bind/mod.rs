//! `slime bind` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"bind"##,
    about: r##"Generate safe Slime FFI bindings from C11 header"##,
    help: &[
        HelpBlock { order: 121, text: r##"  bind <header.h> --out DIR [--name N] [--lib L] [--umbrella] [--json]
                                                 Generate safe Slime FFI bindings from C11 header"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--out"##], value: Some(r##"DIR"##), help: r##"Output package directory"## },
        OptionSpec { flags: &[r##"-o"##], value: Some(r##"DIR"##), help: r##"Alias for --out"## },
        OptionSpec { flags: &[r##"--name"##], value: Some(r##"N"##), help: r##"Package name"## },
        OptionSpec { flags: &[r##"--lib"##], value: Some(r##"L"##), help: r##"Link library name"## },
        OptionSpec { flags: &[r##"--link"##], value: Some(r##"L"##), help: r##"Alias for --lib"## },
        OptionSpec { flags: &[r##"--umbrella"##], value: None, help: r##"Include direct same-directory umbrella sibling headers"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,package,out_dir,functions,structs,enums,linear_handles,audit" },
    agent: None,
    run,
};

struct BindArgs { header: String, out_dir: String, name: Option<String>, lib: Option<String>, umbrella: bool, json: bool }

fn parse_bind(args: &[String]) -> Result<BindArgs, String> {
    let mut header = None;
    let mut out_dir = None;
    let mut name = None;
    let mut lib = None;
    let mut umbrella = false;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" | "-o" => out_dir = Some(next_arg(args, &mut i, "--out")?),
            "--name" => name = Some(next_arg(args, &mut i, "--name")?),
            "--lib" | "--link" => lib = Some(next_arg(args, &mut i, "--link")?),
            "--umbrella" => umbrella = true,
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime bind`")),
            p => {
                if header.is_some() {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                header = Some(p.to_owned());
            }
        }
        i += 1;
    }
    Ok(BindArgs {
        header: header.ok_or_else(|| "missing <header.h> for `slime bind`".to_owned())?,
        out_dir: out_dir.ok_or_else(|| "missing `--out <pkg_dir>` for `slime bind`".to_owned())?,
        name, lib, umbrella, json,
    })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_bind(args).map_err(CliError::usage)?;
    if a.umbrella {
        return run_umbrella(&a).map_err(CliError::runtime);
    }
    crate::v05_cli::cmd_bind(&a.header, &a.out_dir, a.name.as_deref(), a.lib.as_deref(), a.json).map_err(CliError::runtime)
}

fn run_umbrella(a: &BindArgs) -> Result<i32, String> {
    use slime_interop::audit::{format_audit_human, format_audit_json};
    use slime_interop::bind::{bind_header_to_package, BindOptions};
    let pkg_name = a.name.clone().unwrap_or_else(|| module_stem(&a.header));
    let mut opts = BindOptions::new(&a.header, &pkg_name, &a.out_dir);
    opts.link_lib = a.lib.clone();
    opts.include_umbrella_siblings = true;
    if let Some(grand) = std::path::Path::new(&a.header).parent().and_then(|p| p.parent()) {
        if !grand.as_os_str().is_empty() && grand != std::path::Path::new("/") {
            opts.include_dirs.push(grand.to_path_buf());
        }
    }
    let res = bind_header_to_package(&opts).map_err(|e| e.to_string())?;
    let audit = &res.audit;
    if a.json {
        println!(
            r#"{{"schema_version":1,"package":"{}","out_dir":"{}","functions":{},"structs":{},"enums":{},"linear_handles":{},"audit":{}}}"#,
            json_escape(&res.header.package_name),
            json_escape(&a.out_dir),
            res.header.functions.len(),
            res.header.structs.len(),
            res.header.enums.len(),
            res.header.linear_handles.len(),
            format_audit_json(audit)
        );
    } else {
        println!(
            "bound `{}` -> `{}` ({} fn(s), {} struct(s), {} enum(s), {} @linear handle pair(s))",
            a.header,
            a.out_dir,
            res.header.functions.len(),
            res.header.structs.len(),
            res.header.enums.len(),
            res.header.linear_handles.len()
        );
        print!("{}", format_audit_human(audit));
    }
    Ok(0)
}
