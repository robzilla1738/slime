//! `slime dap` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"dap"##,
    about: r##"Run Content-Length stdio DAP server"##,
    help: &[
        HelpBlock { order: 112, text: r##"  dap [<file.slimerun>] [--live <file|pkg> [--fn F] [--arg T:V]... [--capture|--no-capture] [--gpu-kernel ENTRY] [--workgroups X,Y,Z] [--dwarf PATH] [--optimized]]  Run Content-Length stdio DAP server"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--live"##], value: Some(r##"FILE|PKG"##), help: r##"Debug a live Slime program on the VM"## },
        OptionSpec { flags: &[r##"--fn"##], value: Some(r##"F"##), help: r##"Entrypoint function for --live"## },
        OptionSpec { flags: &[r##"--arg"##], value: Some(r##"T:V"##), help: r##"Typed positional argument for --live"## },
        OptionSpec { flags: &[r##"--capture"##], value: None, help: r##"Enable reverse-navigation snapshot capture"## },
        OptionSpec { flags: &[r##"--no-capture"##], value: None, help: r##"Disable reverse-navigation snapshot capture"## },
        OptionSpec { flags: &[r##"--gpu-kernel"##], value: Some(r##"ENTRY"##), help: r##"Attach CPU-copy debugger for a @gpu kernel"## },
        OptionSpec { flags: &[r##"--workgroups"##], value: Some(r##"X,Y,Z"##), help: r##"Workgroup grid for --gpu-kernel"## },
        OptionSpec { flags: &[r##"--dwarf"##], value: Some(r##"PATH"##), help: r##"Attach DWARF/sidecar variable visibility report"## },
        OptionSpec { flags: &[r##"--optimized"##], value: None, help: r##"Mark DWARF/live visibility as optimized release"## },
    ],
    json: JsonSpec::Protocol { schema: "DAP Content-Length JSON frames" },
    agent: None,
    run,
};

enum DapMode {
    Replay(Option<String>),
    Live(crate::live_debug::LiveDapArgs),
}

fn parse_workgroups(raw: &str) -> Result<[u32; 3], String> {
    let parts: Vec<&str> = raw.split(',').collect();
    if parts.len() != 3 {
        return Err(format!("invalid `--workgroups` `{raw}` (expected X,Y,Z)"));
    }
    let mut dims = [1u32; 3];
    for (dst, s) in dims.iter_mut().zip(parts) {
        *dst = s
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|&v| v > 0)
            .ok_or_else(|| format!("invalid workgroup count `{s}`"))?;
    }
    Ok(dims)
}

fn parse_dap(args: &[String]) -> Result<DapMode, String> {
    let mut path = None;
    let mut live_file = None;
    let mut fn_name = None;
    let mut raw_args = Vec::new();
    let mut capture_reverse = true;
    let mut gpu_kernel = None;
    let mut workgroups = [1u32, 1, 1];
    let mut dwarf_path = None;
    let mut is_optimized = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--live" => {
                i += 1;
                live_file = Some(args.get(i).ok_or("missing value for `--live`")?.clone());
            }
            "--fn" => {
                i += 1;
                fn_name = Some(args.get(i).ok_or("missing value for `--fn`")?.clone());
            }
            "--arg" => {
                i += 1;
                raw_args.push(args.get(i).ok_or("missing value for `--arg`")?.clone());
            }
            "--capture" => capture_reverse = true,
            "--no-capture" => capture_reverse = false,
            "--gpu-kernel" => {
                i += 1;
                gpu_kernel = Some(args.get(i).ok_or("missing value for `--gpu-kernel`")?.clone());
            }
            "--workgroups" => {
                i += 1;
                let raw = args.get(i).ok_or("missing value for `--workgroups`")?;
                workgroups = parse_workgroups(raw)?;
            }
            "--dwarf" => {
                i += 1;
                dwarf_path = Some(args.get(i).ok_or("missing value for `--dwarf`")?.clone());
            }
            "--optimized" => is_optimized = true,
            a if a.starts_with('-') => {
                return Err(format!("unknown option `{a}` for `slime dap`"));
            }
            a => {
                if path.is_some() {
                    return Err(format!("unexpected extra argument `{a}`"));
                }
                path = Some(a.to_owned());
            }
        }
        i += 1;
    }
    if let Some(file) = live_file {
        if path.is_some() {
            return Err("cannot combine `<file.slimerun>` with `--live`".to_owned());
        }
        return Ok(DapMode::Live(crate::live_debug::LiveDapArgs {
            file,
            fn_name,
            raw_args,
            capture_reverse,
            gpu_kernel,
            workgroups,
            dwarf_path,
            is_optimized,
        }));
    }
    if fn_name.is_some()
        || !raw_args.is_empty()
        || gpu_kernel.is_some()
        || dwarf_path.is_some()
        || is_optimized
    {
        return Err("`--fn`, `--arg`, `--gpu-kernel`, `--dwarf`, and `--optimized` require `--live`".to_owned());
    }
    Ok(DapMode::Replay(path))
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    match parse_dap(args).map_err(CliError::usage)? {
        DapMode::Replay(path) => {
            crate::v05_cli::cmd_dap(path.as_deref()).map_err(CliError::runtime)
        }
        DapMode::Live(live) => {
            crate::live_debug::cmd_dap_live(&live).map_err(CliError::runtime)
        }
    }
}
