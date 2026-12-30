//! `slime new` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"new"##,
    about: r##"Scaffold a new Slime project"##,
    help: &[
        HelpBlock { order: 8, text: r##"  new <name> [--template app|game|lib|service|dispatch]   Scaffold a new Slime project"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--template"##], value: Some(r##"KIND"##), help: r##"Scaffold template app|game|lib|service|dispatch"## },
        OptionSpec { flags: &[r##"-t"##], value: Some(r##"KIND"##), help: r##"Alias for --template"## },
    ],
    json: JsonSpec::None,
    agent: None,
    run,
};

/// `slime new <name> [--template app|game|lib]`
pub fn cmd_new(name: &str, scaffold: Scaffold) -> Result<i32, String> {
    if name.trim().is_empty() || name.contains('/') || name.contains('\\') || name == ".." {
        return Err(format!("invalid project name `{name}`"));
    }
    let dir = Path::new(name);
    if dir.exists() {
        return Err(format!("directory `{name}` already exists"));
    }
    let Scaffold::Project(template) = scaffold else {
        let root = resource_root().ok_or_else(|| {
            "missing Dispatch resources: expected `<sdk>/share/slime` alongside the `slime` binary. Reinstall or re-extract the matching Slime SDK archive (keeping `bin/` and `share/slime/` together), or run `slime new <name> --template app|game|lib|service` which requires no external SDK resources.".to_owned()
        })?;
        let files = include_str!("../../../../../apps/dispatch/example.files");
        let sources = files.lines().map(|rel| {
            let expected = root.join(rel);
            let content = fs::read(&expected)
                .map_err(|e| {
                    format!(
                        "missing Dispatch resource {rel} (expected at `{}`): {e}. Re-extract the matching Slime SDK archive, or use `slime new <name> --template app|game|lib|service`.",
                        expected.display()
                    )
                })?;
            Ok((dir.join(rel), content))
        }).collect::<Result<Vec<_>, String>>()?;
        fs::create_dir(dir).map_err(|e| format!("cannot create {name}: {e}"))?;
        for (path, bytes) in sources {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        fs::write(dir.join(".gitignore"), "/target/\n/apps/dispatch/compute/generated/\n")
            .map_err(|e| e.to_string())?;
        println!("Created {name}. Run bash apps/dispatch/start.sh from that directory.");
        return Ok(0);
    };
    fs::create_dir_all(dir).map_err(|e| format!("failed to create `{name}`: {e}"))?;
    fs::write(dir.join("slime.toml"), template.manifest(name))
        .map_err(|e| format!("failed to write slime.toml: {e}"))?;
    fs::write(dir.join(".gitignore"), ProjectTemplate::gitignore())
        .map_err(|e| format!("failed to write .gitignore: {e}"))?;
    let entry = template.entry_file();
    let entry_path = dir.join(entry);
    if let Some(parent) = entry_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
    }
    fs::write(&entry_path, template.source(name))
        .map_err(|e| format!("failed to write {entry}: {e}"))?;
    for (rel, content) in template.extra_files(name) {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
        }
        fs::write(&p, content).map_err(|e| format!("failed to write {rel}: {e}"))?;
    }
    println!("Created Slime project `{name}` ({entry}).");
    Ok(0)
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let mut name = None;
    let mut template = Scaffold::Project(ProjectTemplate::App);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--template" | "-t" => {
                let raw = next_arg(args, &mut i, "--template").map_err(CliError::usage)?;
                template = Scaffold::parse(&raw)
                    .ok_or_else(|| CliError::usage(format!("unknown template `{raw}` (expected app|game|lib|service|dispatch)")))?;
            }
            a if a.starts_with('-') => return Err(CliError::usage(format!("unknown option `{a}` for `slime new`"))),
            pos => {
                if name.is_some() {
                    return Err(CliError::usage(format!("unexpected extra argument `{pos}`")));
                }
                name = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    let name = name.ok_or_else(|| CliError::usage("missing project <name> for `slime new`"))?;
    cmd_new(&name, template).map_err(CliError::runtime)
}
