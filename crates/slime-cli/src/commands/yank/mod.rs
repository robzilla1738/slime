//! `slime yank` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"yank"##,
    about: r##"Withdraw a local registry version from new adds"##,
    help: &[
        HelpBlock { order: 6, text: r##"  yank NAME@VERSION --registry DIR               Withdraw a local registry version from new adds"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--registry"##], value: Some(r##"DIR"##), help: r##"Local registry index directory"## },
    ],
    json: JsonSpec::None,
    agent: None,
    run,
};

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let (spec, registry) = match args {
        [spec, flag, registry] if flag == "--registry" => Ok((spec.clone(), registry.clone())),
        _ => Err("usage: slime yank NAME@VERSION --registry DIR".to_owned()),
    }
    .map_err(CliError::usage)?;
    let (name, version) = spec.split_once('@').ok_or_else(|| CliError::usage("expected name@version"))?;
    let version: semver::Version = version
        .parse()
        .map_err(|e| CliError::usage(format!("invalid version: {e}")))?;
    slime_pkg::yank_registry_version(std::path::Path::new(&registry), name, &version)
        .map(|()| {
            println!("yanked {name}@{version}");
            0
        })
        .map_err(CliError::runtime)
}
