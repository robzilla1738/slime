//! `slime audit` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"audit"##,
    about: r##"Audit trusted FFI packages and replay fidelity"##,
    help: &[
        HelpBlock { order: 123, text: r##"  audit [<file|pkg>] [--trusted] [--json]        Audit `trusted` FFI packages, primitives, and replay fidelity"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--trusted"##], value: None, help: r##"Print the exact trusted primitives a program depends on"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,overall_fidelity,trusted_package_count,total_symbols,total_raw_ptr_count,value_logged_count,boundary_tainted_count,trusted_packages,links" },
    agent: Some(AgentToolSpec {
    name: r##"slime_audit"##,
    description: r##"Audit trusted FFI packages, extern "c" symbols, raw pointers, and replay fidelity."##,
    args: &[
        AgentArg { name: r##"path"##, kind: AgentArgType::String, minimum: None, required: false },
    ],
    additional_properties: false,
    order: 160,
    handler: crate::mcp::tool_audit,
}),
    run,
};

struct AuditArgs { target: Option<String>, trusted: bool, json: bool }

fn parse_audit(args: &[String]) -> Result<AuditArgs, String> {
    let mut target = None;
    let mut trusted = false;
    let mut json = false;
    for a in args {
        match a.as_str() {
            "--trusted" => trusted = true,
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime audit`")),
            p => {
                if target.is_some() {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                target = Some(p.to_owned());
            }
        }
    }
    Ok(AuditArgs { target, trusted, json })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_audit(args).map_err(CliError::usage)?;
    if a.trusted {
        crate::v05_cli::cmd_audit_trusted(a.target.as_deref(), a.json).map_err(CliError::runtime)
    } else {
        crate::v05_cli::cmd_audit(a.target.as_deref(), a.json).map_err(CliError::runtime)
    }
}
