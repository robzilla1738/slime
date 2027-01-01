//! Declarative command registry contract and generated help/agent-tool output.
//!
//! Every command lives in its own folder under `src/commands/<name>/` and
//! exports one `COMMAND` declaration containing its name, options, JSON output
//! contract, help text and handler. `build.rs` discovers those folders and
//! generates the registry; help text and the MCP tool list are rendered from
//! the declarations below.

use slime_lsp::json::JsonValue;

use crate::commands::COMMANDS;

/// One verbatim help block emitted in the top-level `slime --help` output.
pub struct HelpBlock {
    /// Global ordering key preserving the published help layout.
    pub order: u32,
    /// Help lines without a trailing newline.
    pub text: &'static str,
}

/// One CLI option accepted by a command.
#[allow(dead_code)]
pub struct OptionSpec {
    /// Canonical flag followed by any aliases (all start with `-`).
    pub flags: &'static [&'static str],
    /// Optional value placeholder shown after the flag.
    pub value: Option<&'static str>,
    /// One-line description of the option.
    pub help: &'static str,
}

/// Declaration of a command's machine-readable output.
#[allow(dead_code)]
pub enum JsonSpec {
    /// The command does not emit JSON; golden `output.txt` holds its text.
    None,
    /// Passing `flag` switches stdout to JSON (golden `json.txt`).
    Flag { flag: &'static str, schema: &'static str },
    /// Stdout is always JSON (golden `json.txt`).
    Always { schema: &'static str },
    /// Stdout is a JSON protocol stream (golden `json.txt`).
    Protocol { schema: &'static str },
}

/// Argument type for a generated MCP tool input schema.
pub enum AgentArgType {
    String,
    Boolean,
    Integer,
    Enum(&'static [&'static str]),
}

/// One argument in an agent tool declaration.
pub struct AgentArg {
    pub name: &'static str,
    pub kind: AgentArgType,
    pub minimum: Option<u32>,
    pub required: bool,
}

/// Agent tool metadata and handler contributed by a command declaration.
pub struct AgentToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub args: &'static [AgentArg],
    pub additional_properties: bool,
    pub order: u32,
    pub handler: fn(&JsonValue) -> Result<(String, bool), String>,
}

/// The single declaration every command folder provides.
#[allow(dead_code)]
pub struct CommandSpec {
    /// Top-level subcommand token (for example `build` or `upgrade-diff`).
    pub name: &'static str,
    /// Short one-line summary for diagnostics and documentation.
    pub about: &'static str,
    /// Help blocks rendered into `slime --help` and `slime <name> --help`.
    pub help: &'static [HelpBlock],
    /// Every option flag and alias accepted by the command parser.
    pub options: &'static [OptionSpec],
    /// Machine-readable output declaration.
    pub json: JsonSpec,
    /// Optional MCP agent tool backed by the same command.
    pub agent: Option<AgentToolSpec>,
    /// Parse and execute the command with arguments after its name.
    pub run: fn(&[String]) -> Result<i32, CliError>,
}

/// CLI error distinguishing usage/parse failures (exit 2) from runtime
/// failures (exit 1), preserving the historical exit-code contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliError {
    Usage(String),
    Runtime(String),
}

impl CliError {
    pub fn usage(message: impl Into<String>) -> Self {
        Self::Usage(message.into())
    }

    pub fn runtime(message: impl Into<String>) -> Self {
        Self::Runtime(message.into())
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Usage(message) | Self::Runtime(message) => message,
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Usage(_) => 2,
            Self::Runtime(_) => 1,
        }
    }
}

/// Renders the top-level help text from all command declarations.
pub fn help_text() -> String {
    let mut blocks: Vec<&HelpBlock> = COMMANDS
        .iter()
        .flat_map(|command| command.help.iter())
        .collect();
    blocks.sort_by_key(|block| block.order);
    let mut text = format!(
        "Slime v{} — native + WebAssembly + unified CPU/GPU systems language toolchain\n\nUsage: slime <command> [options]\n\nCommands:\n",
        env!("CARGO_PKG_VERSION")
    );
    for block in blocks {
        text.push_str(block.text);
        text.push('\n');
    }
    text
}

/// Render every declared invocation form in the same order as global help.
/// Subcommands may have multiple blocks separated by other commands.
pub fn usage_for(sub: &str) -> Option<String> {
    let mut blocks = find(sub)?.help.iter().collect::<Vec<_>>();
    blocks.sort_by_key(|block| block.order);
    let prefix = format!("  {sub} ");
    Some(blocks.into_iter()
        .flat_map(|block| block.text.lines())
        .map(|line| if line.starts_with(&prefix) {
            format!("slime {}", line.trim_start())
        } else {
            line.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

/// Looks up a registered command by its top-level token.
pub fn find(name: &str) -> Option<&'static CommandSpec> {
    COMMANDS.iter().copied().find(|command| command.name == name)
}

/// Renders the JSON schema for an agent tool from its declared arguments.
pub fn agent_schema_json(tool: &AgentToolSpec) -> String {
    let mut properties = Vec::new();
    let mut required = Vec::new();
    for arg in tool.args {
        let mut body = String::from("{");
        match arg.kind {
            AgentArgType::String => body.push_str(r#""type":"string""#),
            AgentArgType::Boolean => body.push_str(r#""type":"boolean""#),
            AgentArgType::Integer => {
                body.push_str(r#""type":"integer""#);
                if let Some(minimum) = arg.minimum {
                    body.push_str(&format!(r#","minimum":{minimum}"#));
                }
            }
            AgentArgType::Enum(values) => {
                let items: Vec<String> = values.iter().map(|v| format!("\"{v}\"")).collect();
                body.push_str(&format!(r#""type":"string","enum":[{}]"#, items.join(",")));
            }
        }
        body.push('}');
        properties.push(format!("\"{}\":{}", arg.name, body));
        if arg.required {
            required.push(format!("\"{}\"", arg.name));
        }
    }
    let mut schema = format!(
        r#"{{"type":"object","properties":{{{}}}}}"#,
        properties.join(",")
    );
    if !required.is_empty() {
        schema.pop();
        schema.push_str(&format!(r#","required":[{}]}}"#, required.join(",")));
    }
    if tool.additional_properties {
        schema.pop();
        schema.push_str(r#","additionalProperties":false}"#);
    }
    schema
}

/// One MCP tool entry rendered from a command declaration.
pub struct AgentTool<'a> {
    pub name: &'a str,
    pub description: &'a str,
    pub schema_json: String,
    pub handler: fn(&JsonValue) -> Result<(String, bool), String>,
}

/// Returns every declared agent tool ordered for stable `tools/list` output.
pub fn agent_tools() -> Vec<AgentTool<'static>> {
    let mut tools: Vec<&'static AgentToolSpec> = COMMANDS
        .iter()
        .filter_map(|command| command.agent.as_ref())
        .collect();
    tools.sort_by_key(|tool| tool.order);
    tools
        .into_iter()
        .map(|tool| AgentTool {
            name: tool.name,
            description: tool.description,
            schema_json: agent_schema_json(tool),
            handler: tool.handler,
        })
        .collect()
}

/// Handles global flags, command lookup, per-command help and dispatch.
pub fn dispatch(args: &[String]) -> Result<i32, CliError> {
    let Some(sub) = args.first() else {
        print!("{}", help_text());
        return Ok(0);
    };
    let rest = &args[1..];
    if matches!(sub.as_str(), "-h" | "--help" | "help") {
        print!("{}", help_text());
        return Ok(0);
    }
    if matches!(sub.as_str(), "-V" | "--version" | "version") {
        println!("slime {}", env!("CARGO_PKG_VERSION"));
        return Ok(0);
    }
    if matches!(rest, [flag] if flag == "-h" || flag == "--help") {
        if let Some(usage) = usage_for(sub) {
            println!("{usage}");
            return Ok(0);
        }
    }
    let Some(command) = find(sub) else {
        return Err(CliError::usage(format!(
            "unknown subcommand `{sub}` (run `slime --help`)"
        )));
    };
    (command.run)(rest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    fn golden_dir(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden/commands")
            .join(name.replace('-', "_"))
    }

    fn flags_in(text: &str) -> BTreeSet<String> {
        let mut flags = BTreeSet::new();
        let bytes = text.as_bytes();
        let mut i = 0;
        while i + 1 < bytes.len() {
            if bytes[i] == b'-' && bytes[i + 1] == b'-' {
                let mut j = i + 2;
                while j < bytes.len()
                    && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-')
                {
                    j += 1;
                }
                if j > i + 2 {
                    flags.insert(text[i..j].to_owned());
                }
                i = j;
            } else {
                i += 1;
            }
        }
        flags
    }

    #[test]
    fn command_declarations_are_complete_unique_and_consistent() {
        let mut names = BTreeSet::new();
        let mut help_orders = BTreeSet::new();
        let mut tool_names = BTreeSet::new();
        let mut tool_orders = BTreeSet::new();
        let full_help = help_text();
        for command in COMMANDS {
            assert!(names.insert(command.name), "duplicate command {}", command.name);
            assert!(!command.about.trim().is_empty(), "{} missing about", command.name);
            assert!(!command.help.is_empty(), "{} missing help", command.name);
            let mut declared = BTreeSet::new();
            let mut help_text = String::new();
            for block in command.help {
                assert!(help_orders.insert(block.order), "duplicate help order {}", block.order);
                assert!(
                    block.text.lines().next().is_some_and(|line| line.starts_with(&format!("  {} ", command.name))),
                    "{} help block starts with wrong command: {:?}",
                    command.name,
                    block.text.lines().next()
                );
                assert!(full_help.contains(block.text), "{} help block not rendered", command.name);
                help_text.push_str(block.text);
                help_text.push('\n');
            }
            for option in command.options {
                assert!(!option.flags.is_empty(), "{} option with no flag", command.name);
                assert!(!option.help.trim().is_empty(), "{} option {:?} missing help", command.name, option.flags);
                for flag in option.flags {
                    assert!(flag.starts_with('-'), "{} option {flag} missing dash", command.name);
                    assert!(declared.insert(*flag), "{} duplicate option {flag}", command.name);
                }
            }
            let advertised = flags_in(&help_text);
            for flag in &advertised {
                assert!(
                    declared.contains(flag.as_str()),
                    "{} help advertises undeclared option {flag}",
                    command.name
                );
            }
            match &command.json {
                JsonSpec::None => {
                    assert!(
                        !declared.contains("--json"),
                        "{} declares no JSON but accepts --json",
                        command.name
                    );
                }
                JsonSpec::Flag { flag, schema } => {
                    assert!(declared.contains(*flag), "{} JSON flag {flag} not an option", command.name);
                    assert!(!schema.trim().is_empty(), "{} missing JSON schema", command.name);
                }
                JsonSpec::Always { schema } | JsonSpec::Protocol { schema } => {
                    assert!(!schema.trim().is_empty(), "{} missing JSON schema", command.name);
                }
            }
            if let Some(tool) = &command.agent {
                assert!(tool_names.insert(tool.name), "duplicate agent tool {}", tool.name);
                assert!(tool_orders.insert(tool.order), "duplicate agent order {}", tool.order);
                assert!(!tool.description.trim().is_empty(), "tool {} missing description", tool.name);
                let schema = agent_schema_json(tool);
                assert!(schema.starts_with(r#"{"type":"object""#), "{schema}");
            }
            let dir = golden_dir(command.name);
            let help_file = dir.join("help.txt");
            assert!(help_file.is_file(), "missing golden help {}", help_file.display());
            let has_json = !matches!(command.json, JsonSpec::None);
            if has_json {
                let json_file = dir.join("json.txt");
                assert!(json_file.is_file(), "missing golden JSON {}", json_file.display());
            } else {
                assert!(dir.join("output.txt").is_file(), "{} missing golden output.txt", command.name);
            }
        }
        assert_eq!(agent_tools().len(), tool_names.len());
        assert!(full_help.starts_with("Slime v"));
        assert!(full_help.contains("Commands:"));
        let commands_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/commands");
        let folders: Vec<String> = std::fs::read_dir(&commands_dir)
            .expect("read src/commands")
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(folders.len(), COMMANDS.len(), "registry and command folders disagree");
        for folder in &folders {
            assert!(
                commands_dir.join(folder).join("mod.rs").is_file(),
                "command folder {folder} is missing mod.rs"
            );
        }
    }

    #[test]
    fn dispatch_help_matches_generated_text() {
        assert_eq!(usage_for("run").expect("run usage").lines().next(), Some("slime run <file|pkg> [--fn F] [--arg T:V]... [--backend vm|jit|tiered|native] [--jit-verify] [--json]"));
        assert!(dispatch(&["--help".into()]).is_ok());
        assert!(dispatch(&["no-such-command".into()]).err().is_some_and(|e| e.exit_code() == 2));
    }
}
