//! Independent Slime-in-Slime acceptance. Keep the reference parser and
//! natural-loop pass on the Rust side of a binary-safe process boundary.
#[path = "p10_bootstrap/analysis.rs"]
mod analysis;
use slime_diagnostics::FileId;
use slime_pkg::{parse_toml, Manifest, TomlValue};
use slime_syntax::{format_module, parse_with_edition, Edition, ParseResult};
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};

struct Bridge {
    worker: Child,
    input: BufReader<std::process::ChildStdout>,
}

impl Bridge {
    fn build(root: &Path) -> Self {
        let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("p10-tools");
        let result = Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(root)
            .args([
                "build",
                "packages/bootstrap_tools",
                "--locked",
                "--offline",
                "--lib",
                "--target",
                "web",
                "--release",
                "--out",
            ])
            .arg(&out)
            .output()
            .expect("build bootstrap tools");
        assert!(result.status.success(), "{result:?}");
        let mut worker = Command::new("node")
            .current_dir(root)
            .arg("tools/bootstrap/tests/bridge.mjs")
            .arg(out)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("Node on PATH");
        let input = BufReader::new(worker.stdout.take().expect("stdout pipe"));
        Self { worker, input }
    }

    fn query(&mut self, command: &str) -> String {
        writeln!(self.worker.stdin.as_mut().expect("stdin"), "{command}").expect("send request");
        let mut line = String::new();
        assert_ne!(
            self.input.read_line(&mut line).expect("reply"),
            0,
            "tool exited"
        );
        line.trim_end().to_string()
    }

    fn close(mut self) {
        drop(self.worker.stdin.take());
        assert!(self.worker.wait().expect("reap tools").success());
    }
}

fn hex(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for byte in text.bytes() {
        write!(out, "{byte:02x}").expect("string write");
    }
    out
}

fn format(bridge: &mut Bridge, text: &str, edition: Edition, path: &str) -> String {
    let reply = bridge.query(&format!("format\t{edition}\t{}", hex(text)));
    assert!(!reply.starts_with('!'), "{path}: {reply}");
    let bytes = (0..reply.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&reply[i..i + 2], 16).expect("hex"))
        .collect();
    String::from_utf8(bytes).expect("UTF-8 source")
}

fn diagnostics(parsed: &ParseResult) -> Vec<String> {
    parsed
        .diagnostics
        .as_slice()
        .iter()
        .map(|d| format!("{:?} {:?} {}", d.severity, d.code, d.message))
        .collect()
}

fn same_syntax(path: &str, input: &str, output: &str, edition: Edition) -> bool {
    let a = parse_with_edition(FileId(0), input, edition);
    let b = parse_with_edition(FileId(0), output, edition);
    assert_eq!(diagnostics(&a), diagnostics(&b), "{path}");
    assert_eq!(a.tokens.len(), b.tokens.len(), "{path}");
    for (l, r) in a.tokens.iter().zip(&b.tokens) {
        assert_eq!(l.kind, r.kind, "{path} at {:?}", l.span);
        if !matches!(l.kind, slime_syntax::token::TokenKind::Eof) {
            assert_eq!(l.has_newline_before, r.has_newline_before, "{path}");
        }
        let comments = |token: &slime_syntax::token::Token| {
            token
                .leading_trivia
                .iter()
                .filter(|t| t.is_comment())
                .map(|t| (t.kind, t.text.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(comments(l), comments(r), "{path}");
    }
    if a.diagnostics.has_errors() {
        return false;
    }
    assert_eq!(format_module(&a.module), format_module(&b.module), "{path}");
    true
}

fn record(value: &TomlValue) -> String {
    match value {
        TomlValue::Str(s) => format!("s{};", hex(s)),
        TomlValue::Int(i) => format!("i{i};"),
        TomlValue::Bool(true) => "t".into(),
        TomlValue::Bool(false) => "f".into(),
        TomlValue::Array(a) => format!("[{}]", a.iter().map(record).collect::<String>()),
        TomlValue::Table(entries) => {
            let children = entries
                .iter()
                .map(|(k, v)| format!("s{};{}", hex(k), record(v)))
                .collect::<String>();
            format!("{{{children}}}")
        }
    }
}

fn manifest(bridge: &mut Bridge, file: &str, text: &str) {
    let reply = bridge.query(&format!("manifest\t-\t{}", hex(text)));
    match parse_toml(text) {
        Ok(table) => assert_eq!(reply, record(&TomlValue::Table(table)), "{file}"),
        Err(message) => {
            let line = message.split(':').next().expect("reference error line");
            assert!(
                reply.starts_with(&format!("!{line}:")),
                "{file} {message} {reply}"
            );
        }
    }
}

fn corpus(bridge: &mut Bridge, root: &Path) {
    let tracked = Command::new("git")
        .current_dir(root)
        .args(["ls-files", "-z", "--", "*.slime", "*slime.toml"])
        .output()
        .expect("tracked corpus");
    assert!(tracked.status.success());
    let mut sources = 0;
    let mut manifests = 0;
    let mut valid = 0;
    let mut changed = 0;
    for name in std::str::from_utf8(&tracked.stdout)
        .expect("paths")
        .split_terminator('\0')
    {
        let path = root.join(name);
        let source = std::fs::read_to_string(&path).expect("source file");
        if name.ends_with(".toml") {
            manifest(bridge, name, &source);
            manifests += 1;
        } else {
            let edition = Manifest::source_edition(&path).expect("source edition");
            let rendered = format(bridge, &source, edition, name);
            changed += usize::from(rendered != source);
            valid += usize::from(same_syntax(name, &source, &rendered, edition));
            sources += 1;
        }
    }
    eprintln!("P10 corpus: {sources} sources, {changed} reformatted, {valid} valid ASTs, {manifests} manifests");
    assert!(sources > 2600 && manifests > 390 && changed > 0);
}

#[test]
fn independently_verify_bootstrap_tools() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo");
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let mut tools = Bridge::build(root);
            analysis::exercise(&mut tools);
            corpus(&mut tools, root);
            tools.close();
        })
        .expect("verifier")
        .join()
        .expect("independent bootstrap parity");
}
