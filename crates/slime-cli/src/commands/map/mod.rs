//! `slime map` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"map"##,
    about: r##"List packages, files, AST items, and signatures"##,
    help: &[
        HelpBlock { order: 14, text: r##"  map [--sig] [--path DIR] [glob] [--json]       List packages, files, AST items, and signatures"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--sig"##], value: None, help: r##"Show function signatures"## },
        OptionSpec { flags: &[r##"--path"##], value: Some(r##"DIR"##), help: r##"Limit to this directory or file"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,root,show_sig,packages,files" },
    agent: None,
    run,
};

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    crate::map::MapArgs::parse(args)
        .map_err(CliError::usage)?
        .run()
        .map_err(CliError::runtime)
}
