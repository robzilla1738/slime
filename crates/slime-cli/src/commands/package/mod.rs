//! `slime package` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"package"##,
    about: r##"Package a desktop app (.deb, AppImage, NSIS, .app)"##,
    help: &[
        HelpBlock { order: 9, text: r##"  package [file|pkg] [--format deb|appimage|appdir|nsis|app|all] [--name NAME]
                     [--id ID] [--version VER] [--description DESC] [--categories LIST]
                     [--icon PATH] [--binary PATH] [--include PATH]... [--triple TRIPLE]
                     [--no-window] [--out DIR] [--sign-cmd CMD] [--json]
                                                 Package a desktop app (.deb, AppImage, NSIS, .app)"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--format"##], value: Some(r##"FORMATS"##), help: r##"deb, appimage, appdir, nsis, app, or all"## },
        OptionSpec { flags: &[r##"--name"##], value: Some(r##"NAME"##), help: r##"Application display name"## },
        OptionSpec { flags: &[r##"--id"##], value: Some(r##"ID"##), help: r##"Reverse-DNS application id"## },
        OptionSpec { flags: &[r##"--version"##], value: Some(r##"VER"##), help: r##"Package version"## },
        OptionSpec { flags: &[r##"--description"##], value: Some(r##"DESC"##), help: r##"Short summary"## },
        OptionSpec { flags: &[r##"--categories"##], value: Some(r##"LIST"##), help: r##"Desktop categories"## },
        OptionSpec { flags: &[r##"--icon"##], value: Some(r##"PATH"##), help: r##"PNG, ICO or ICNS icon"## },
        OptionSpec { flags: &[r##"--binary"##], value: Some(r##"PATH"##), help: r##"Prebuilt executable to package"## },
        OptionSpec { flags: &[r##"--include"##], value: Some(r##"PATH"##), help: r##"Extra payload file (repeatable)"## },
        OptionSpec { flags: &[r##"--triple"##, r##"--target-triple"##], value: Some(r##"TRIPLE"##), help: r##"Target triple"## },
        OptionSpec { flags: &[r##"--no-window"##], value: None, help: r##"Force main entry over app exports"## },
        OptionSpec { flags: &[r##"--out"##], value: Some(r##"DIR"##), help: r##"Output directory"## },
        OptionSpec { flags: &[r##"--sign-cmd"##], value: Some(r##"CMD"##), help: r##"Signing hook command"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,command,name,id,slug,version,arch,signing_note,artifacts" },
    agent: None,
    run,
};

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    crate::package::PackageArgs::parse(args)
        .map_err(CliError::usage)?
        .run()
        .map_err(CliError::runtime)
}
