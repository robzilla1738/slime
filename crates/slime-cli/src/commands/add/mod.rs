//! `slime add` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"add"##,
    about: r##"Add pinned Git or signed registry package + Trust Card"##,
    help: &[
        HelpBlock { order: 124, text: r##"  add <source> [--path DIR] [--rev REV] [--registry DIR] [--pubkey HEX] [--cap C]... [--allow-trusted] [--json]
                                                 Add pinned Git or signed registry package + Trust Card"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--c"##], value: Some(r##"LIB"##), help: r##"Bind a system C library"## },
        OptionSpec { flags: &[r##"--name"##], value: Some(r##"PKG"##), help: r##"Package name for --c"## },
        OptionSpec { flags: &[r##"--path"##], value: Some(r##"DIR"##), help: r##"Client package directory"## },
        OptionSpec { flags: &[r##"--rev"##], value: Some(r##"REV"##), help: r##"Git revision"## },
        OptionSpec { flags: &[r##"--registry"##], value: Some(r##"DIR"##), help: r##"Local registry directory"## },
        OptionSpec { flags: &[r##"--pubkey"##], value: Some(r##"HEX"##), help: r##"Expected registry public key"## },
        OptionSpec { flags: &[r##"--cap"##], value: Some(r##"C"##), help: r##"Grant a capability (repeatable)"## },
        OptionSpec { flags: &[r##"--allow-trusted"##], value: None, help: r##"Mark dependency trusted"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,name,version,vendor_dir,sha256,trust_card" },
    agent: None,
    run,
};

fn parse_add(args: &[String]) -> Result<AddArgs, String> {
    let mut source = None;
    let mut c_lib = None;
    let mut pkg_name = None;
    let mut client_path = ".".to_owned();
    let mut has_path = false;
    let mut rev = None;
    let mut registry = None;
    let mut pubkey = None;
    let mut caps = Vec::new();
    let mut allow_trusted = false;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--c" => c_lib = Some(next_arg(args, &mut i, "--c")?),
            "--name" => pkg_name = Some(next_arg(args, &mut i, "--name")?),
            "--path" => {
                client_path = next_arg(args, &mut i, "--path")?;
                has_path = true;
            }
            "--rev" => rev = Some(next_arg(args, &mut i, "--rev")?),
            "--registry" => registry = Some(next_arg(args, &mut i, "--registry")?),
            "--pubkey" => pubkey = Some(next_arg(args, &mut i, "--pubkey")?),
            "--cap" => caps.push(next_arg(args, &mut i, "--cap")?),
            "--allow-trusted" => allow_trusted = true,
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime add`")),
            p => {
                if c_lib.is_some() {
                    if has_path {
                        return Err(format!("unexpected extra argument `{p}`"));
                    }
                    client_path = p.to_owned();
                    has_path = true;
                } else {
                    if source.is_some() {
                        return Err(format!("unexpected extra argument `{p}`"));
                    }
                    source = Some(p.to_owned());
                }
            }
        }
        i += 1;
    }
    if let Some(lib_name) = c_lib {
        if rev.is_some() || registry.is_some() || pubkey.is_some() || !caps.is_empty() || allow_trusted {
            return Err("`slime add --c` cannot be combined with `--rev`, `--registry`, `--pubkey`, `--cap`, or `--allow-trusted`".to_owned());
        }
        if let Some(src) = source {
            if has_path {
                return Err(format!("unexpected extra argument `{src}`"));
            }
            client_path = src;
        }
        return Ok(AddArgs::C {
            lib_name,
            client_path,
            pkg_name,
            json,
        });
    }
    if pkg_name.is_some() {
        return Err("`--name` is only valid with `slime add --c <lib>`".to_owned());
    }
    Ok(AddArgs::Package {
        source: source.ok_or_else(|| "missing <source> for `slime add`".to_owned())?,
        client_path,
        rev,
        registry,
        pubkey,
        caps,
        allow_trusted,
        json,
    })
}

enum AddArgs {
    Package { source: String, client_path: String, rev: Option<String>, registry: Option<String>,
             pubkey: Option<String>, caps: Vec<String>, allow_trusted: bool, json: bool },
    C { lib_name: String, client_path: String, pkg_name: Option<String>, json: bool },
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    match parse_add(args).map_err(CliError::usage)? {
        AddArgs::Package { source, client_path, rev, registry, pubkey, caps, allow_trusted, json } =>
            crate::v05_cli::cmd_add(&source, &client_path, rev.as_deref(), registry.as_deref(), pubkey.as_deref(), &caps, allow_trusted, json).map_err(CliError::runtime),
        AddArgs::C { lib_name, client_path, pkg_name, json } =>
            crate::v05_cli::cmd_add_c(&lib_name, &client_path, pkg_name.as_deref(), json).map_err(CliError::runtime),
    }
}

