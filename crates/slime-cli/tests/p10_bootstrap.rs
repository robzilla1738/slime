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

fn package(bridge: &mut Bridge, file: &str, source: &str) {
    let reply = bridge.query(&format!("profile\t-\t{}", hex(source)));
    let policy = Manifest::parse(source).unwrap_or_else(|e| panic!("{file}: {e}"));
    let expected = policy.package.map_or_else(
        || "-".to_owned(),
        |p| {
            let targets = p
                .targets
                .iter()
                .map(|t| t.as_str())
                .collect::<Vec<_>>()
                .join(",");
            format!(
                "{}|{}|{}|{}|{}",
                p.name, p.version, p.edition, targets, p.trusted
            )
        },
    );
    assert_eq!(reply, expected, "{file}");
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
            package(bridge, name, &source);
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

fn generated_programs(bridge: &mut Bridge) {
    use slime_vm::{Value, Vm};

    let mut seed = 0xf19283c4u32;
    let mut sample = |n: u32| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        ((seed >> 8) % n) as i32
    };
    for j in 0..128 {
        let a = sample(27) + 1;
        let b = sample(19);
        let c = sample(23) + 1;
        let gap = ["", " ", "\t", "   "][sample(4) as usize];
        let inside = if sample(2) == 0 { "\t" } else { "  " };
        let expr = match j % 4 {
            0 => format!("(v*{a}i32) + {b}i32"),
            1 => format!("if v<{c}i32 {{ v+{a}i32 }} else {{ v- {b}i32 }}"),
            2 => format!("v+{a}i32\n        /* subtract */ - {b}i32"),
            _ => format!("(v + {b}i32) * {c}i32"),
        };
        let code=format!("pub fn f(v:{gap}i32)->i32 {{\n{inside}let t{gap}={gap}{expr} // case {j}\n{inside}t\n}}");
        let rendered = format(bridge, &code, Edition::V05, "generated");
        assert!(same_syntax("generated", &code, &rendered, Edition::V05));
        for text in [&code, &rendered] {
            let module =
                slime_lower::compile_to_mir("case", text).expect("generated program lowers");
            let mut vm = Vm::new(&module);
            for v in [-11, 0, c - 1, c, 73] {
                let expected = match j % 4 {
                    0 => v * a + b,
                    1 => {
                        if v < c {
                            v + a
                        } else {
                            v - b
                        }
                    }
                    2 => v + a - b,
                    _ => (v + b) * c,
                };
                let out = vm
                    .call_by_name("f", vec![Value::I32(v)])
                    .expect("execution");
                assert!(out.bit_eq(&Value::I32(expected)), "{text} at {v}");
            }
        }
    }
    eprintln!("P10 randomized: 128 source pairs, 1,280 executions against independent answers");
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
            generated_programs(&mut tools);
            corpus(&mut tools, root);
            tools.close();
        })
        .expect("verifier")
        .join()
        .expect("independent bootstrap parity");
}
