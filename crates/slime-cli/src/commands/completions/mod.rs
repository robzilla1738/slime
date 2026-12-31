//! `slime completions` dynamically generates shell completions from `COMMANDS` (`Y08`).

use std::fmt::Write as _;

use crate::cli::*;
use crate::commands::COMMANDS;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"completions"##,
    about: r##"Generate shell completions for bash, zsh, fish, or powershell"##,
    help: &[HelpBlock {
        order: 143,
        text: r##"  completions <bash|zsh|fish|powershell>         Generate shell completion script"##,
    }],
    options: &[],
    json: JsonSpec::None,
    agent: None,
    run,
};

fn subcommand_values(name: &str) -> &'static [&'static str] {
    match name {
        "completions" => &["bash", "zsh", "fish", "powershell"],
        "script" => &["run", "check", "compile", "lock", "effects"],
        "notebook" => &["run", "replay", "inspect", "edit", "step-back"],
        "observe" => &["export", "profile", "verify-isolation"],
        _ => &[],
    }
}

fn flags_for(spec: &CommandSpec) -> Vec<&'static str> {
    spec.options
        .iter()
        .flat_map(|o| o.flags.iter().copied())
        .collect()
}

fn generate_bash() -> String {
    let mut cmds: Vec<&str> = COMMANDS.iter().map(|c| c.name).collect();
    cmds.sort_unstable();
    let mut out = String::from(
        "_slime_completions() {\n\
         \x20 local cur=\"${COMP_WORDS[COMP_CWORD]}\"\n\
         \x20 local cmd=\"${COMP_WORDS[1]}\"\n\
         \x20 if [[ $COMP_CWORD -eq 1 ]]; then\n",
    );
    let _ = writeln!(
        out,
        "    COMPREPLY=( $(compgen -W \"{} --help --version\" -- \"$cur\") )\n    return 0\n  fi",
        cmds.join(" ")
    );
    out.push_str("  case \"$cmd\" in\n");
    for spec in COMMANDS {
        let mut words: Vec<&str> = flags_for(spec);
        words.extend_from_slice(subcommand_values(spec.name));
        if words.is_empty() {
            continue;
        }
        let _ = writeln!(
            out,
            "    {})\n      COMPREPLY=( $(compgen -W \"{}\" -- \"$cur\") )\n      ;;",
            spec.name,
            words.join(" ")
        );
    }
    out.push_str(
        "  esac\n\
         \x20 return 0\n\
         }\n\
         complete -F _slime_completions slime\n",
    );
    out
}

fn generate_zsh() -> String {
    let mut out = String::from("#compdef slime\n\n_slime() {\n  local -a commands\n  commands=(\n");
    for spec in COMMANDS {
        let about = spec.about.replace('\'', "''");
        let _ = writeln!(out, "    '{}:{about}'", spec.name);
    }
    out.push_str(
        "  )\n\
         \x20 if (( CURRENT == 2 )); then\n\
         \x20   _describe 'command' commands\n\
         \x20   return\n\
         \x20 fi\n\
         \x20 case \"$words[2]\" in\n",
    );
    for spec in COMMANDS {
        let mut words: Vec<&str> = flags_for(spec);
        words.extend_from_slice(subcommand_values(spec.name));
        if words.is_empty() {
            continue;
        }
        let _ = writeln!(out, "    {}) _values 'option' {} ;;", spec.name, words.join(" "));
    }
    out.push_str("  esac\n}\n\n_slime \"$@\"\n");
    out
}

fn generate_fish() -> String {
    let mut out = String::from("# Fish completions for slime\n");
    for spec in COMMANDS {
        let about = spec.about.replace('\'', "\\'");
        let _ = writeln!(
            out,
            "complete -c slime -n '__fish_use_subcommand' -a '{}' -d '{about}'",
            spec.name
        );
        for sub in subcommand_values(spec.name) {
            let _ = writeln!(
                out,
                "complete -c slime -n '__fish_seen_subcommand_from {}' -a '{sub}'",
                spec.name
            );
        }
        for opt in spec.options {
            let desc = opt.help.replace('\'', "\\'");
            for flag in opt.flags {
                if let Some(long) = flag.strip_prefix("--") {
                    let _ = writeln!(
                        out,
                        "complete -c slime -n '__fish_seen_subcommand_from {}' -l '{long}' -d '{desc}'",
                        spec.name
                    );
                } else if let Some(short) = flag.strip_prefix('-') {
                    if short.len() == 1 {
                        let _ = writeln!(
                            out,
                            "complete -c slime -n '__fish_seen_subcommand_from {}' -s '{short}' -d '{desc}'",
                            spec.name
                        );
                    }
                }
            }
        }
    }
    out
}

fn generate_powershell() -> String {
    let mut cmds: Vec<String> = COMMANDS.iter().map(|c| format!("'{}'", c.name)).collect();
    cmds.sort();
    let mut out = String::from(
        "Register-ArgumentCompleter -Native -CommandName slime -ScriptBlock {\n\
         \x20 param($wordToComplete, $commandAst, $cursorPosition)\n\
         \x20 $elements = $commandAst.CommandElements\n\
         \x20 if ($elements.Count -le 2) {\n",
    );
    let _ = writeln!(
        out,
        "    @({}) | Where-Object {{ $_ -like \"$wordToComplete*\" }} | ForEach-Object {{ [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_) }}\n    return\n  }}\n  switch ($elements[1].Value) {{",
        cmds.join(", ")
    );
    for spec in COMMANDS {
        let mut words: Vec<String> = flags_for(spec)
            .into_iter()
            .chain(subcommand_values(spec.name).iter().copied())
            .map(|w| format!("'{w}'"))
            .collect();
        if words.is_empty() {
            continue;
        }
        words.sort();
        words.dedup();
        let _ = writeln!(
            out,
            "    '{}' {{ @({}) | Where-Object {{ $_ -like \"$wordToComplete*\" }} | ForEach-Object {{ [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_) }} }}",
            spec.name,
            words.join(", ")
        );
    }
    out.push_str("  }\n}\n");
    out
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let [shell] = args else {
        return Err(CliError::usage(
            "usage: slime completions <bash|zsh|fish|powershell>",
        ));
    };
    let script = match shell.as_str() {
        "bash" => generate_bash(),
        "zsh" => generate_zsh(),
        "fish" => generate_fish(),
        "powershell" => generate_powershell(),
        other => {
            return Err(CliError::usage(format!(
                "unsupported shell `{other}` (expected bash|zsh|fish|powershell)"
            )));
        }
    };
    print!("{script}");
    Ok(0)
}
