//! `slime vendor` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"vendor"##,
    about: r##"Install a pinned source package offline"##,
    help: &[
        HelpBlock { order: 5, text: r##"  vendor <package> --into <client>               Install a pinned source package offline"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--into"##], value: Some(r##"CLIENT"##), help: r##"Install into this client package directory"## },
    ],
    json: JsonSpec::None,
    agent: None,
    run,
};

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let parsed = match args {
        [source, flag, client] if flag == "--into" => Ok((source.clone(), client.clone())),
        _ => Err("usage: slime vendor <package> --into <client>".to_owned()),
    };
    let (source, client) = parsed.map_err(CliError::usage)?;
    slime_pkg::vendor_package(source.as_ref(), client.as_ref())
        .map(|path| {
            println!("{}", path.display());
            0
        })
        .map_err(CliError::runtime)
}
