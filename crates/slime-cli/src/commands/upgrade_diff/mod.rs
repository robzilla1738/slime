//! `slime upgrade-diff` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"upgrade-diff"##,
    about: r##"Audit v0.2/v0.3 compatibility and v0.4 upgrades"##,
    help: &[
        HelpBlock { order: 31, text: r##"  upgrade-diff <path> [--baseline OLD.wasm] [--json]
                                                 Audit v0.2/v0.3 compatibility and v0.4 upgrades"## },
        HelpBlock { order: 33, text: r##"  upgrade-diff OLD NEW [--consumer DIR]... [--repin] [--history FILE] [--plan|--apply] [--edition 0.5] [--json]
                                                 Check package changes and consumers (exit 3 on breakage)
  upgrade-diff CONSUMER --restore DIGEST [--json]
                                                 Restore the exact files from a verified upgrade"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--baseline"##], value: Some(r##"OLD.wasm"##), help: r##"Baseline artifact for single-path audit"## },
        OptionSpec { flags: &[r##"--consumer"##], value: Some(r##"DIR"##), help: r##"Consumer package to recheck (repeatable)"## },
        OptionSpec { flags: &["--plan"], value: None, help: "Preview verified path and source edits" },
        OptionSpec { flags: &["--apply"], value: None, help: "Apply a compatible, replayed path upgrade" },
        OptionSpec { flags: &["--edition"], value: Some("0.5"), help: "Migrate the consumer's edition with the upgrade" },
        OptionSpec { flags: &["--restore"], value: Some("DIGEST"), help: "Restore the consumer's previous files" },
        OptionSpec { flags: &["--history"], value: Some("FILE"), help: "Replay typed invocation records from JSONL offline" },
        OptionSpec { flags: &[r##"--repin"##], value: None, help: r##"Preview exact vendor pin updates"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,mode,path|old/new,compatible,diagnostics,findings,size_delta|breaking,changes" },
    agent: None,
    run,
};

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    crate::upgrade::UpgradeArgs::parse(args)
        .map_err(CliError::usage)?
        .run()
        .map_err(CliError::runtime)
}
