//! CLI entrypoint for the `slime-lsp` stdio Language Server Protocol daemon.

use std::io;

use slime_lsp::LspServer;

fn main() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    let mut server = LspServer::new();
    let exit_code = match server.serve(&mut reader, &mut writer) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("slime-lsp fatal error: {err}");
            1
        }
    };
    std::process::exit(exit_code);
}
