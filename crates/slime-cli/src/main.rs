//! Entrypoint for the unified `slime` compiler and developer toolchain CLI.

mod behavior_diff;
mod cap_providers;
mod cartridge;
mod child_scope;
mod ci;
mod cli;
mod codegen_explain;
mod codeview;
mod commands;
mod jit_tests;
mod compute;
mod context;
mod db_rpc;
mod debugging;
mod entry_contract;
mod dev_host;
mod doc_gen;
mod source_watch;
mod test_plan;
mod test_watch;
mod explain;
mod ffi_links;
mod fix;
mod guide;
mod handles;
mod lint;
mod live_debug;
mod map;
mod mcp;
mod mutation_test;
mod native_output;
mod net_tls_rpc;
mod runtime_helper;
mod size_attribution;
mod package;
mod native_reuse;
mod native_values;
mod native_views;
mod program_inputs;
mod perf_explain;
mod portable_case;
mod prop_test;
mod refactor;
mod replay;
mod scripting;
mod snapshot_test;
mod specializations;
mod templates;
mod upgrade;
mod v05_cli;

fn main() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    match cli::dispatch(&raw_args) {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            eprintln!("error: {}", err.message());
            std::process::exit(err.exit_code());
        }
    }
}
