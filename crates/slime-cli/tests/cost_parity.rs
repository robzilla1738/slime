//! Compare the actual CLI, JSON-RPC responses, C compiler and linked code.
use slime_lsp::{
    json::{parse_json, JsonValue as Json},
    LspServer,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const RECORD: &str = r#"
@copy
pub struct Record {
    pub flag: bool,
    pub count: u32,
    pub value: u64,
    pub last: bool,
}
@export
pub fn score(r: Record) -> u64 {
    if r.flag && !r.last { r.value + r.count.to_u64() } else { 0u64 }
}
fn reserve() -> usize { let items: Vec<u32> = Vec.new(); items.len() }
pub fn visit() -> usize { reserve() }
"#;

fn run(command: &mut Command) -> Output {
    let out = command.output().expect("launch tool");
    assert!(
        out.status.success(),
        "{command:?}: {}\n{}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    out
}

fn cli(args: &[&str]) -> Json {
    let out = run(Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(args)
        .arg("--json"));
    let text = std::str::from_utf8(&out.stdout).expect("CLI output must be UTF-8");
    parse_json(text)
        .unwrap_or_else(|error| panic!("{args:?} emitted invalid JSON: {error}\n{text}"))
}

fn quote(s: &str) -> String {
    Json::String(s.to_owned()).to_json_string()
}

struct Fixture {
    dir: PathBuf,
    file: String,
    uri: String,
    server: LspServer,
}

impl Fixture {
    fn new() -> Self {
        let mut attempt = 0;
        let dir = loop {
            let path =
                std::env::temp_dir().join(format!("slime-cost-{}-{attempt}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => break path,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => attempt += 1,
                Err(e) => panic!("create fixture {}: {e}", path.display()),
            }
        };
        let file = dir
            .join("fixture.slime")
            .to_str()
            .expect("UTF-8 fixture path")
            .to_owned();
        fs::write(&file, RECORD).expect("write initial fixture");
        let uri = quote(&format!("file://{file}"));
        let mut server = LspServer::new();
        server.handle_raw(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
        let text = quote(RECORD);
        server.handle_raw(&format!(r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":{uri},"version":1,"text":{text}}}}}}}"#));
        Self {
            dir,
            file,
            uri,
            server,
        }
    }

    fn request(&mut self, method: &str, fields: &str) -> Json {
        let (out, _) = self.server.handle_raw(&format!(
            r#"{{"jsonrpc":"2.0","id":2,"method":"slime/{method}","params":{{{fields}}}}}"#
        ));
        out[0]
            .get("result")
            .unwrap_or_else(|| panic!("{method}: {out:?}"))
            .clone()
    }

    fn layout(&mut self, target: &str) -> Json {
        self.request(
            "inspectLayout",
            &format!(
                r#""uri":{},"target":"{target}","typeName":"Record""#,
                self.uri
            ),
        )
    }

    fn check_layout(&mut self, target: &str) -> Json {
        let report = cli(&[
            "inspect", "layout", &self.file, "--type", "Record", "--target", target,
        ]);
        assert_eq!(self.layout(target), report);
        report
    }

    fn build(&self, target: &str) -> PathBuf {
        let out = self.dir.join(target);
        let result = cli(&[
            "build",
            &self.file,
            "--target",
            target,
            "--lib",
            "--release",
            "--out",
            out.to_str().expect("UTF-8 build path"),
        ]);
        assert_eq!(result.get("ok"), Some(&Json::Bool(true)));
        out
    }
}

fn number(value: &Json, field: &str) -> usize {
    value
        .get(field)
        .and_then(Json::as_usize)
        .unwrap_or_else(|| panic!("missing integer {field} in {value:?}"))
}

fn array<'a>(value: &'a Json, field: &str) -> &'a [Json] {
    value
        .get(field)
        .and_then(Json::as_array)
        .unwrap_or_else(|| panic!("missing array {field} in {value:?}"))
}

fn text_field<'a>(value: &'a Json, field: &str) -> &'a str {
    value
        .get(field)
        .and_then(Json::as_str)
        .unwrap_or_else(|| panic!("missing text {field} in {value:?}"))
}

fn check_c_layout(dir: &Path, report: &Json, web: bool) {
    let mut checks = String::from("#include \"fixture.h\"\n");
    let (size, align) = (
        number(report, "cpu_size_bytes"),
        number(report, "cpu_align_bytes"),
    );
    checks.push_str(&format!("_Static_assert(sizeof(Record)=={size}, \"size\");\n_Static_assert(_Alignof(Record)=={align}, \"alignment\");\n"));
    let mut end = 0;
    let mut payload = 0;
    let fields = array(report, "fields");
    assert_eq!(fields.len(), 4);
    for field in fields {
        let name = text_field(field, "name");
        let offset = number(field, "cpu_offset");
        let bytes = number(field, "cpu_size");
        assert_eq!(number(field, "padding_before"), offset - end);
        assert_eq!(number(field, "soa_column_stride"), bytes);
        assert_eq!(
            field.get("observed_upload_bytes_per_row"),
            Some(&Json::Null)
        );
        checks.push_str(&format!("_Static_assert(offsetof(Record,{name})=={offset}, \"{name} offset\");\n_Static_assert(sizeof(((Record*)0)->{name})=={bytes}, \"{name} size\");\n"));
        end = offset + bytes;
        payload += bytes;
    }
    assert_eq!(number(report, "total_padding_bytes"), size - payload);
    assert_eq!(number(report, "soa_row_stride_bytes"), payload);
    let wrong = number(&fields[2], "cpu_offset") + 1;
    checks.push_str(&format!("#ifdef BAD_OFFSET\n_Static_assert(offsetof(Record,value)=={wrong}, \"intentional offset mismatch\");\n#endif\n"));
    fs::write(dir.join("layout.c"), checks).expect("write C layout assertions");
    let mut clang = Command::new("clang");
    clang.current_dir(dir).args([
        "-std=c11",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-pedantic",
        "-c",
        "layout.c",
    ]);
    if web {
        clang.arg("--target=wasm32-unknown-unknown");
    }
    run(&mut clang);
    let bad = clang
        .arg("-DBAD_OFFSET")
        .output()
        .expect("compile negative offset fixture");
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("intentional offset mismatch"));
}

#[test]
fn cli_editor_and_compiled_record_agree() {
    let mut f = Fixture::new();
    let native = f.check_layout("native");
    let web = f.check_layout("web");
    let dir = f.build("native");
    // This fixture contains no pointers. Compile the same generated declaration
    // for both data models, testing the two reports independently.
    check_c_layout(&dir, &native, false);
    check_c_layout(&dir, &web, true);
    fs::write(
        dir.join("call.c"),
        r#"
#include "fixture.h"
int main(void) {
    Record r = {.flag=1, .count=6, .value=10000000001ULL, .last=0};
    if (score(r) != 10000000007ULL) return 1;
    r.last = 1;
    return score(r) != 0;
}
"#,
    )
    .expect("write C caller");
    run(Command::new("clang").current_dir(&dir).args([
        "-std=c11",
        "call.c",
        "libfixture.a",
        "-o",
        "call",
    ]));
    run(&mut Command::new(dir.join("call")));

    let dir = f.build("web");
    assert_eq!(
        text_field(
            web.get("exported_abi").expect("web ABI report"),
            "passing_mode"
        ),
        "by_value"
    );
    run(Command::new("node").current_dir(&dir).args([
        "--input-type=module",
        "-e",
        r#"
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { loadFixture } from './fixture.mjs';
const bytes = readFileSync('fixture.wasm');
const {exports: {score}} = new WebAssembly.Instance(new WebAssembly.Module(bytes));
assert.equal(score.length,4);
const f = await loadFixture(bytes);
const r = {flag:true,count:6,value:10000000001n,last:false};
assert.equal(f.score(r),10000000007n);
assert.equal(f.score({...r,last:true}),0n);
"#,
    ]));
    let path = dir.join("fixture.wasm");
    let path = path.to_str().expect("UTF-8 WASM path");
    let why = cli(&[
        "size", path, "--why", "--source", &f.file, "--target", "web",
    ]);
    let params = format!(
        r#""sourceUri":{},"binaryPath":{},"target":"web""#,
        f.uri,
        quote(path)
    );
    assert_eq!(f.request("explainSize", &params), why);
    assert_eq!(
        number(&why, "total_raw_bytes"),
        fs::metadata(path).expect("stat WASM binary").len() as usize
    );
}

#[test]
fn allocation_chain_and_live_document_revision_agree() {
    let mut f = Fixture::new();
    let params = format!(r#""uri":{},"fnName":"visit""#, f.uri);
    let args = ["query", &f.file, "--explain-allocation", "--fn", "visit"];
    let costs = cli(&args);
    assert_eq!(f.request("explainAllocation", &params), costs);
    let chains = array(&costs, "chains");
    let chain = array(chains.first().expect("allocation from visit"), "call_chain");
    let names: Vec<_> = chain
        .iter()
        .map(|step| text_field(step, "func_name"))
        .collect();
    assert_eq!(names, ["visit", "reserve"]);

    let old = f.check_layout("native");
    let edit = RECORD
        .replace("count: u32", "count: usize")
        .replace("reserve() }", "0usize }");
    let text = quote(&edit);
    f.server.handle_raw(&format!(r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":{},"version":2}},"contentChanges":[{{"text":{text}}}]}}}}"#,f.uri));
    let live = f.layout("native");
    assert_ne!(
        number(&live, "cpu_size_bytes"),
        number(&old, "cpu_size_bytes")
    );
    assert_eq!(
        cli(&["inspect", "layout", &f.file, "--type", "Record"]),
        old
    );
    fs::write(&f.file, edit).expect("save editor revision");
    assert_eq!(f.check_layout("native"), live);
    assert_eq!(number(&f.check_layout("web"), "cpu_size_bytes"), 24);
    let updated = cli(&["query", &f.file, "--explain-allocation", "--fn", "visit"]);
    assert_eq!(updated.get("allocation_free"), Some(&Json::Bool(true)));
    assert_eq!(f.request("explainAllocation", &params), updated);
}

#[test]
fn size_why_excludes_unused_dependency_and_names_used_first_path() {
    let mut attempt = 0;
    let dir = loop {
        let path = std::env::temp_dir().join(format!(
            "slime-cost-deps-{}-{attempt}",
            std::process::id()
        ));
        match fs::create_dir(&path) {
            Ok(()) => break path,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => attempt += 1,
            Err(e) => panic!("create dep fixture {}: {e}", path.display()),
        }
    };
    let used_dir = dir.join("used_dep");
    let unused_dir = dir.join("unused_dep");
    let app_dir = dir.join("app");
    fs::create_dir_all(used_dir.join("src")).expect("create used_dep/src");
    fs::create_dir_all(unused_dir.join("src")).expect("create unused_dep/src");
    fs::create_dir_all(app_dir.join("src")).expect("create app/src");
    fs::write(
        used_dir.join("slime.toml"),
        "[package]\nname = \"used_dep\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write used_dep manifest");
    fs::write(
        used_dir.join("src/lib.slime"),
        "pub fn used_helper(n: u32) -> u32 {\n    if n < 2u32 { n } else { used_helper(n - 1u32).wrapping_add(used_helper(n - 2u32)) }\n}\n",
    )
    .expect("write used_dep source");
    fs::write(
        unused_dir.join("slime.toml"),
        "[package]\nname = \"unused_dep\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write unused_dep manifest");
    fs::write(
        unused_dir.join("src/lib.slime"),
        "pub fn heavy_unused(n: u32) -> u32 {\n    let mut acc = n\n    let mut i = 0u32\n    while i < 16u32 {\n        acc = acc.wrapping_mul(1103515245u32).wrapping_add(12345u32)\n        i = i + 1u32\n    }\n    acc\n}\n",
    )
    .expect("write unused_dep source");
    fs::write(
        app_dir.join("slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nused_dep = { path = \"../used_dep\" }\nunused_dep = { path = \"../unused_dep\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write app manifest");
    fs::write(
        app_dir.join("src/lib.slime"),
        "use used_dep.{used_helper}\n@export\npub fn compute(n: u32) -> u32 { used_helper(n) }\n",
    )
    .expect("write app source");

    let out = dir.join("out");
    let app_str = app_dir.to_str().expect("UTF-8 app path");
    let out_str = out.to_str().expect("UTF-8 out path");
    let built = cli(&["build", app_str, "--target", "web", "--lib", "--release", "--out", out_str]);
    assert_eq!(built.get("ok"), Some(&Json::Bool(true)));
    let wasm = out.join("app.wasm");
    let wasm_str = wasm.to_str().expect("UTF-8 wasm path");
    let why = cli(&[
        "size", wasm_str, "--why", "--source", app_str, "--target", "web",
    ]);
    let raw = why.to_json_string();
    assert!(
        raw.contains("__pkg_used_dep__used_helper"),
        "expected used dependency symbol in {raw}"
    );
    assert!(
        raw.contains(r#""category":"private_dependency""#),
        "expected private_dependency category in {raw}"
    );
    assert!(
        raw.contains(r#""first_path":["compute","__pkg_used_dep__used_helper"]"#),
        "expected first inclusion path in {raw}"
    );
    assert!(
        !raw.contains("heavy_unused") && !raw.contains("unused_dep"),
        "unused dependency leaked into size report: {raw}"
    );

    let mut server = LspServer::new();
    server.handle_raw(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
    let source_uri = quote(&format!("file://{app_str}"));
    let (resp, _) = server.handle_raw(&format!(
        r#"{{"jsonrpc":"2.0","id":2,"method":"slime/explainSize","params":{{"binaryPath":{},"sourceUri":{source_uri},"target":"web"}}}}"#,
        quote(wasm_str)
    ));
    assert_eq!(resp[0].get("result"), Some(&why));
    let _ = fs::remove_dir_all(&dir);
}
