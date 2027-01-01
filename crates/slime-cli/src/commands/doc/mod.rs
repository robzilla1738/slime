//! `slime doc` command declaration and implementation.

use crate::cli::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"doc"##,
    about: r##"Generate docs with effects, growth, allocation, and runnable examples"##,
    help: &[HelpBlock {
        order: 38,
        text: r##"  doc <file|dir|slime.toml> [--out DIR] [--check-examples] [--json]  Generate API docs and verify examples"##,
    }],
    options: &[
        OptionSpec {
            flags: &[r##"--out"##],
            value: Some(r##"DIR"##),
            help: r##"Output directory for HTML and JSON docs"##,
        },
        OptionSpec {
            flags: &[r##"--check-examples"##],
            value: None,
            help: r##"Compile and run fenced Slime doc examples"##,
        },
        OptionSpec {
            flags: &[r##"--json"##],
            value: None,
            help: r##"Emit JSON documentation report"##,
        },
    ],
    json: JsonSpec::Flag {
        flag: "--json",
        schema: "schema_version,files,function_count,example_count,failed_examples,broken_links,output_dir,functions,examples",
    },
    agent: None,
    run,
};

fn parse_doc(args: &[String]) -> Result<(String, Option<String>, bool, bool), String> {
    let mut path = None;
    let mut out = None;
    let mut check_examples = false;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                i += 1;
                out = Some(args.get(i).ok_or("missing value after `--out`")?.clone());
            }
            "--check-examples" => check_examples = true,
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime doc`")),
            pos => {
                if path.is_some() {
                    return Err(format!("unexpected extra argument `{pos}` for `slime doc`"));
                }
                path = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    Ok((
        path.ok_or_else(|| "missing <file|dir|slime.toml> for `slime doc`".to_owned())?,
        out,
        check_examples,
        json,
    ))
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let (path, out, check_examples, json) = parse_doc(args).map_err(CliError::usage)?;
    let report =
        crate::doc_gen::generate_docs(&path, out.as_deref(), check_examples).map_err(CliError::runtime)?;
    if json {
        println!("{}", report.to_json());
    } else {
        println!(
            "ok: documented {} function(s) across {} file(s); {} example(s) checked ({} failed), {} broken link(s)",
            report.functions.len(),
            report.files,
            report.examples.len(),
            report.failed_examples(),
            report.broken_links
        );
    }
    Ok(if report.failed_examples() > 0 || report.broken_links > 0 {
        1
    } else {
        0
    })
}
