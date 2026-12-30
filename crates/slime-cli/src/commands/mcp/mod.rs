//! `slime mcp` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"mcp"##,
    about: r##"Run zero-dep stdio MCP server (JSON-RPC 2.0)"##,
    help: &[
        HelpBlock { order: 30, text: r##"  mcp                                            Run zero-dep stdio MCP server (JSON-RPC 2.0)"## },
    ],
    options: &[
    ],
    json: JsonSpec::Protocol { schema: "JSON-RPC 2.0 initialize, ping, tools/list, tools/call" },
    agent: None,
    run,
};

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    if let Some(extra) = args.first() {
        return Err(CliError::usage(format!("unexpected option `{extra}` for `slime mcp`")));
    }
    crate::mcp::cmd_mcp().map_err(CliError::runtime)
}
