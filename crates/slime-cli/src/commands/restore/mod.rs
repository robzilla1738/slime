//! `slime restore` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"restore"##,
    about: r##"Restore an exact signed registry pin from slime.lock"##,
    help: &[
        HelpBlock { order: 7, text: r##"  restore NAME                                   Restore an exact signed registry pin from slime.lock"## },
    ],
    options: &[
    ],
    json: JsonSpec::None,
    agent: None,
    run,
};

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let [name] = args else {
        return Err(CliError::usage("usage: slime restore NAME"));
    };
    slime_pkg::restore_registry_package(std::path::Path::new("."), name)
        .map(|path| {
            println!("{}", path.display());
            0
        })
        .map_err(CliError::runtime)
}
