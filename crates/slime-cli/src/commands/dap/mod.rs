//! `slime dap` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"dap"##,
    about: r##"Run Content-Length stdio DAP server"##,
    help: &[
        HelpBlock { order: 112, text: r##"  dap [<file.slimerun>]                          Run Content-Length stdio DAP server"## },
    ],
    options: &[
    ],
    json: JsonSpec::Protocol { schema: "DAP Content-Length JSON frames" },
    agent: None,
    run,
};

fn parse_dap(args: &[String]) -> Result<Option<String>, String> {
    let mut path = None;
    for a in args {
        if a.starts_with('-') {
            return Err(format!("unknown option `{a}` for `slime dap`"));
        }
        if path.is_some() {
            return Err(format!("unexpected extra argument `{a}`"));
        }
        path = Some(a.to_owned());
    }
    Ok(path)
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let path = parse_dap(args).map_err(CliError::usage)?;
    crate::v05_cli::cmd_dap(path.as_deref()).map_err(CliError::runtime)
}
