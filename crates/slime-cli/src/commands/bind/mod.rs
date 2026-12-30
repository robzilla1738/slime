//! `slime bind` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"bind"##,
    about: r##"Generate safe Slime FFI bindings from C11 header"##,
    help: &[
        HelpBlock { order: 121, text: r##"  bind <header.h> --out DIR [--name N] [--lib L] [--json]
                                                 Generate safe Slime FFI bindings from C11 header"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--out"##], value: Some(r##"DIR"##), help: r##"Output package directory"## },
        OptionSpec { flags: &[r##"-o"##], value: Some(r##"DIR"##), help: r##"Alias for --out"## },
        OptionSpec { flags: &[r##"--name"##], value: Some(r##"N"##), help: r##"Package name"## },
        OptionSpec { flags: &[r##"--lib"##], value: Some(r##"L"##), help: r##"Link library name"## },
        OptionSpec { flags: &[r##"--link"##], value: Some(r##"L"##), help: r##"Alias for --lib"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,package,out_dir,functions,structs,enums,linear_handles,audit" },
    agent: None,
    run,
};

struct BindArgs { header: String, out_dir: String, name: Option<String>, lib: Option<String>, json: bool }

fn parse_bind(args: &[String]) -> Result<BindArgs, String> {
    let mut header = None;
    let mut out_dir = None;
    let mut name = None;
    let mut lib = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" | "-o" => out_dir = Some(next_arg(args, &mut i, "--out")?),
            "--name" => name = Some(next_arg(args, &mut i, "--name")?),
            "--lib" | "--link" => lib = Some(next_arg(args, &mut i, "--link")?),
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
        name, lib, json,
    })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_bind(args).map_err(CliError::usage)?;
    crate::v05_cli::cmd_bind(&a.header, &a.out_dir, a.name.as_deref(), a.lib.as_deref(), a.json).map_err(CliError::runtime)
}
