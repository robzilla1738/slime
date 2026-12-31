//! `slime lsp` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"lsp"##,
    about: r##"Run Slime LSP 3.17 server over stdio"##,
    help: &[
        HelpBlock { order: 128, text: r##"  lsp                                            Run Slime LSP 3.17 server over stdio"## },
    ],
    options: &[
    ],
    json: JsonSpec::Protocol { schema: "LSP 3.17 Content-Length JSON-RPC" },
    agent: None,
    run,
};

/// `slime lsp`
pub fn cmd_lsp() -> Result<i32, String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    let mut server = LspServer::new();
    server.set_lint_hook(|path| {
        let rep = crate::lint::lint_path(path, None)?;
        slime_lsp::json::parse_json(&rep.to_json()).map_err(|e| e.to_string())
    });
    server
        .serve(&mut reader, &mut writer)
        .map_err(|e| format!("slime lsp error: {e}"))
}

pub(crate) fn run(_args: &[String]) -> Result<i32, CliError> {
    cmd_lsp().map_err(CliError::runtime)
}
