//! R06 regression checks: standard HTTP imports in both editions, library source
//! identity in diagnostics, and byte-exact partial writes across retries.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
#[path = "support/mod.rs"]
mod support;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slime_r06_{label}_{}_{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |t| t.as_nanos())
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn create_pkg(root: &Path, name: &str, edition: &str, extra: &str, body: &str) -> PathBuf {
    create_pkg_at(root, name, edition, extra, "src/main.slime", body)
}

fn create_pkg_at(root: &Path, name: &str, edition: &str, extra: &str, entry: &str, body: &str) -> PathBuf {
    let pkg = root.join(name);
    fs::create_dir_all(pkg.join("src")).expect("create src");
    fs::write(
        pkg.join("slime.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n{extra}"
        ),
    )
    .expect("write manifest");
    fs::write(pkg.join(entry), body).expect("write entry");
    pkg
}

fn run_check(target: &Path) -> (bool, String) {
    let out = Command::new(slime_bin())
        .arg("check")
        .arg(target)
        .output()
        .expect("slime check");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

#[test]
fn both_editions_import_http_as_package_and_file() {
    let root = temp_dir("editions");
    let source = "use std.http.{default_client_options, HttpServerOptions}\npub fn main() {\n    let _opts = default_client_options()\n}\n";
    for edition in ["0.4", "0.5"] {
        // Package entry.
        let pkg = create_pkg(&root, &format!("pkg_{}", edition.replace('.', "_")), edition, "", source);
        let (ok, text) = run_check(&pkg);
        assert!(ok, "edition {edition} package import failed:\n{text}");

        // Package primary entry file takes the package path.
        let (ok, text) = run_check(&pkg.join("src/main.slime"));
        assert!(ok, "edition {edition} package file import failed:\n{text}");

        // A non-primary file inside the same manifest exercises the standalone file path.
        fs::write(pkg.join("src/lib.slime"), "pub fn lib_marker() -> i32 { 1i32 }\n")
            .expect("write lib");
        fs::write(
            pkg.join("slime.toml"),
            format!(
                "[package]\nname = \"pkg_{}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n[lib]\npath = \"src/lib.slime\"\n",
                edition.replace('.', "_")
            ),
        )
        .expect("write manifest with lib");
        let standalone = pkg.join("tools/entry.slime");
        fs::create_dir_all(standalone.parent().expect("tools parent")).expect("create tools");
        fs::write(&standalone, source).expect("write standalone entry");
        let (ok, text) = run_check(&standalone);
        assert!(ok, "edition {edition} standalone file import failed:\n{text}");
    }

    // Standalone file outside any manifest defaults to edition 0.5.
    let solo = root.join("solo.slime");
    fs::write(&solo, source).expect("write solo");
    let (ok, text) = run_check(&solo);
    assert!(ok, "default edition standalone import failed:\n{text}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn public_std_modules_import_in_both_editions() {
    let root = temp_dir("all_public_std");
    // Cover each shipped module independently, including built-in impls.
    let std_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
    let mut modules = Vec::new();
    for entry in fs::read_dir(std_dir).expect("standard library") {
        let path = entry.expect("module entry").path();
        if path.extension().is_some_and(|ext| ext == "slime") {
            let module = path.file_stem().and_then(|name| name.to_str()).expect("UTF-8 module name");
            modules.push(module.to_owned());
        }
    }
    modules.sort();
    assert!(modules.len() >= 31);
    let mut failures = Vec::new();
    for edition in ["0.4", "0.5"] {
        for module in &modules {
            for (kind, manifest, entry, main) in [
                ("bin", "", "src/main.slime", "pub fn main() { mark() }\n"),
                ("lib", "[lib]\npath = \"src/lib.slime\"\n", "src/lib.slime", ""),
            ] {
                let name = format!("{kind}_{module}_{}", edition.replace('.', "_"));
                let body = format!("use std.{module}.*\npub fn mark() {{}}\n{main}");
                let pkg = create_pkg_at(&root, &name, edition, manifest, entry, &body);
                let (ok, text) = run_check(&pkg);
                if !ok {
                    failures.push(format!("{edition} {kind} could not import std.{module}:\n{text}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn standard_import_does_not_supply_an_executable_entry() {
    let root = temp_dir("no_main");
    for edition in ["0.4", "0.5"] {
        let pkg = create_pkg(&root, "missing_main", edition, "", "use std.assets.*\npub fn mark() {}\n");
        let (ok, text) = run_check(&pkg);
        assert!(!ok && text.contains("E0201"), "{text}");
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn linked_builtin_methods_work_without_privileging_the_importer() {
    let root = temp_dir("provenance");
    for edition in ["0.4", "0.5"] {
        let pkg = create_pkg(&root, "uses_vec", edition, "", r#"use std.vec.*
pub fn main() {
    let mut xs: Vec<i32> = Vec.new()
    xs.push(1i32)
    xs.reverse()
}
"#);
        let (ok, text) = run_check(&pkg);
        assert!(ok, "{edition} {text}");

        let fake = create_pkg(&root, "pretender", edition, "", r#"use std.vec.*
impl<T> Vec<T> { pub fn sneaky(self) {} }
pub fn main() {}
"#);
        let (ok, text) = run_check(&fake);
        let normalized = text.replace('\\', "/");
        assert!(!ok && normalized.contains("E0316") && normalized.contains("src/main.slime"), "{text}");
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn empty_strings_can_stay_on_the_stack_but_real_growth_is_rejected() {
    let root = temp_dir("allocation");
    for (label, body, allocation) in [
        ("nonempty", "String.from(\"x\")", true),
        ("reserved", "String.with_capacity(4usize)", true),
        ("dynamic", "String.with_capacity(n)", true),
        ("growing", "{ let mut s = String.with_capacity(0usize)\n s.push_str(\"x\")\n s }", true),
        ("default", "String.new()", true),
        ("empty", "String.with_capacity(0usize)", false),
    ] {
        let src = format!("@no_alloc\nfn make(n: usize) -> String {{ {body} }}\npub fn main() {{ let _s = make(0usize) }}\n");
        let pkg = create_pkg(&root, label, "0.5", "", &src);
        let (ok, text) = run_check(&pkg);
        assert_eq!(ok, !allocation, "{label}: {text}");
        assert_eq!(text.contains("E_ALLOC_IN_NO_ALLOC"), allocation, "{label}: {text}");
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn shop_and_order_service_check() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for target in [
        repo.join("apps/slime_shop"),
        repo.join("apps/slime_shop/server/main.slime"),
        repo.join("apps/order_service"),
        repo.join("apps/order_service/slime_native/src/main.slime"),
    ] {
        let (ok, text) = run_check(&target);
        assert!(ok, "{} failed to check:\n{text}", target.display());
    }
}

#[test]
fn standalone_http_diagnostics_resolve_to_library_source() {
    let root = temp_dir("library_location");
    let pkg = root.join("shop_like");
    fs::create_dir_all(pkg.join("src")).expect("create src");
    fs::create_dir_all(pkg.join("server")).expect("create server");
    fs::write(
        pkg.join("slime.toml"),
        "[package]\nname = \"shop_like\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write manifest");
    fs::write(pkg.join("src/lib.slime"), "pub fn lib_marker() -> i32 { 1i32 }\n")
        .expect("write lib");
    let entry = pkg.join("server/main.slime");
    fs::write(
        &entry,
        "use std.http.{default_client_options}\npub fn main() {\n    let _opts = default_client_options()\n}\n",
    )
    .expect("write server");
    let (ok, text) = run_check(&entry);
    if !ok {
        assert!(
            text.contains("std/http.slime:"),
            "library diagnostic must resolve to std/http.slime, not the importing file:\n{text}"
        );
    }
    assert!(ok, "Shop-style standalone HTTP file must check cleanly:\n{text}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn std_module_spans_keep_library_identity() {
    use slime_diagnostics::FileId;
    let first = slime_hir::resolve_std_module("http", FileId(7)).expect("std.http");
    let item = first.module.items.first().expect("http item");
    assert_ne!(
        item.span.file,
        FileId(7),
        "standard library spans must not be attributed to the importing file"
    );
    let second = slime_hir::resolve_std_module("http", FileId(99)).expect("std.http");
    assert_eq!(
        first.module.items.first().expect("item").span.file,
        second.module.items.first().expect("item").span.file,
        "standard library source identity must be stable across importers"
    );
}

#[test]
fn standard_library_diagnostic_spans_resolve_inside_library_source() {
    use slime_diagnostics::SourceMap;
    let mut sources = SourceMap::new();
    let importing = sources.add_file(
        "server/main.slime",
        "use std.http.{default_client_options}\npub fn main() {}\n",
    );
    slime_hir::register_std_sources(&mut sources);
    let parsed = slime_hir::resolve_std_module("http", importing).expect("std.http");
    let last = parsed.module.items.last().expect("http item");
    let (file, start, _) = sources
        .locate(last.span)
        .expect("standard-library span must resolve");
    assert_eq!(file.name(), "std/http.slime");
    assert!(start.line > 1 && start.line <= file.line_count());
    assert!(
        !file.line_text(start.line - 1).unwrap_or("").trim().is_empty(),
        "diagnostic line must not fall on blank importing-file line 1024"
    );
}

#[test]
fn package_std_http_records_library_edition_independent_of_client() {
    use slime_diagnostics::SourceMap;
    use slime_pkg::{compile_package_with_sources, CompilePkgOptions};
    use slime_syntax::Edition;
    let root = temp_dir("library_edition");
    for (edition, tag) in [("0.4", "edition 0.4"), ("0.5", "edition 0.5")] {
        let pkg = root.join(format!("client_{}", edition.replace('.', "_")));
        fs::create_dir_all(pkg.join("src")).expect("create src");
        fs::write(
            pkg.join("slime.toml"),
            format!(
                "[package]\nname = \"client_{}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n",
                edition.replace('.', "_")
            ),
        )
        .expect("write manifest");
        fs::write(
            pkg.join("src/lib.slime"),
            "use std.http.{default_client_options}\npub fn make() {\n    let _opts = default_client_options()\n}\n",
        )
        .expect("write lib");
        let mut sources = SourceMap::new();
        let compiled = compile_package_with_sources(&pkg, &CompilePkgOptions::default(), &mut sources)
            .unwrap_or_else(|e| panic!("{tag}: {e:?}"));
        let file = compiled
            .sources
            .files()
            .find(|f| f.name() == "std/http.slime")
            .unwrap_or_else(|| panic!("{tag}: missing std/http.slime source"));
        assert_eq!(
            compiled.hir.source_editions.get(&file.id()).copied(),
            Some(Edition::V05),
            "{tag}: std.http must carry its own library edition"
        );
        let span = compiled
            .hir
            .fns
            .values()
            .find(|f| f.span.file == file.id())
            .map(|f| f.span)
            .unwrap_or_else(|| panic!("{tag}: no standard-library function span"));
        let (located, start, _) = compiled
            .sources
            .locate(span)
            .unwrap_or_else(|| panic!("{tag}: standard-library span has no source"));
        assert_eq!(located.name(), "std/http.slime", "{tag}");
        assert!(start.line > 0, "{tag}");
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn serde_keeps_library_edition_in_both_client_editions() {
    use slime_diagnostics::SourceMap;
    use slime_pkg::{compile_package_with_sources, CompilePkgOptions};
    use slime_syntax::Edition;
    let root = temp_dir("serde_edition");
    for edition in ["0.4", "0.5"] {
        let name = format!("serde_client_{}", edition.replace('.', "_"));
        let pkg = root.join(&name);
        fs::create_dir_all(pkg.join("src")).expect("create src");
        fs::write(
            pkg.join("slime.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n"),
        )
        .expect("write manifest");
        fs::write(
            pkg.join("src/lib.slime"),
            "@copy\nstruct Row { id: i32 }\nuse std.serde.{json_encode_struct}\npub fn encode() -> String { json_encode_struct(Row { id: 1i32 }) }\n",
        )
        .expect("write lib");
        let mut sources = SourceMap::new();
        let compiled = compile_package_with_sources(&pkg, &CompilePkgOptions::default(), &mut sources)
            .unwrap_or_else(|e| panic!("edition {edition}: {e:?}"));
        let file = compiled
            .sources
            .files()
            .find(|f| f.name() == "std/serde.slime")
            .expect("std/serde.slime source");
        assert_eq!(
            compiled.hir.source_editions.get(&file.id()).copied(),
            Some(Edition::V04),
            "edition {edition}: std.serde keeps its literal-brace library edition"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

fn partial_write_case(edition: &str) {
    let root = temp_dir(&format!("partial_write_{}", edition.replace('.', "_")));
    let tmp = TcpListener::bind("127.0.0.1:0").expect("bind probe");
    let port = tmp.local_addr().expect("probe address").port();
    drop(tmp);
    let src = format!(
        r#"
use std.http.{{serve, default_server_options, HttpHandler, HttpServerReq, HttpServerResp}}

@copy
struct PatternApp {{}}

impl HttpHandler for PatternApp {{
    fn handle(self, _req: HttpServerReq) -> HttpServerResp {{
        let mut body: Vec<u8> = Vec.new()
        let mut i = 0usize
        while i < 131072usize {{
            body.push(65u8)
            body.push(66u8)
            body.push(67u8)
            body.push(68u8)
            i = i + 1usize
        }}
        HttpServerResp {{ status: 200u32, content_type: String.from("application/octet-stream"), extra_headers: String.new(), body }}
    }}
}}

pub fn main() -> i32 uses {{ Net, Http, Clock, Process }} {{
    Process.install_shutdown_signals()
    let mut opts = default_server_options()
    opts.write_timeout_ms = 5000u64
    opts.read_timeout_ms = 2000u64
    match serve("127.0.0.1:{port}", opts, PatternApp {{}}) {{
        Ok(_) => 0i32,
        Err(_) => 1i32,
    }}
}}
"#
    );
    let pkg = create_pkg(&root, "pattern_server", edition, "", &src);
    let out_dir = root.join("out");
    fs::create_dir_all(&out_dir).expect("create out");
    let build = Command::new(slime_bin())
        .args(["build", "--target", "native", "--release", "-o"])
        .arg(&out_dir)
        .arg(&pkg)
        .output()
        .expect("build pattern server");
    assert!(
        build.status.success(),
        "server build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let bin = out_dir.join(format!("pattern_server{}", std::env::consts::EXE_SUFFIX));
    let mut srv_cmd = Command::new(&bin);
    srv_cmd
        .env("SLIME_GRANT_NET", format!("listen:127.0.0.1:{port}"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    support::isolate_process_group(&mut srv_cmd);
    let mut child = srv_cmd.spawn().expect("spawn pattern server");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        assert!(Instant::now() < deadline, "pattern server did not start");
        thread::sleep(Duration::from_millis(20));
    }

    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream
        .write_all(b"GET /pattern HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .expect("write request");
    // Pause before reading so the loopback send buffer fills and the server's
    // non-blocking flush must return early and retry from its byte offset.
    thread::sleep(Duration::from_millis(250));
    let mut response = Vec::new();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("set timeout");
    stream.read_to_end(&mut response).expect("read full response");
    let split = response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("response head terminator");
    let head = String::from_utf8_lossy(&response[..split]);
    assert!(head.starts_with("HTTP/1.1 200 OK"), "bad head: {head}");
    let body = &response[split + 4..];
    assert_eq!(body.len(), 524_288, "response body truncated or duplicated");
    for (idx, chunk) in body.chunks(4).enumerate() {
        assert_eq!(chunk, b"ABCD", "body diverged at block {idx}");
    }

    support::request_graceful_shutdown(&child);
    let status = child.wait().expect("wait server");
    assert!(status.success(), "server exited abnormally: {status:?}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn partial_writes_and_retries_preserve_response_bytes() {
    partial_write_case("0.5");
}

#[test]
fn edition_04_package_partial_writes_and_retries_preserve_response_bytes() {
    partial_write_case("0.4");
}

#[test]
fn serde_runtime_keeps_literal_braces_independent_of_client_edition() {
    let root = temp_dir("serde_runtime");
    let src = r#"use std.serde.{json_encode_struct}
@copy
struct Row { id: i32, score: i32 }
pub fn main() -> i32 {
    let out = json_encode_struct(Row { id: 1i32, score: 2i32 })
    println(out)
    if out == "{\"id\":1,\"score\":2}" { 0i32 } else { 9i32 }
}
"#;
    for edition in ["0.4", "0.5"] {
        let pkg = create_pkg(
            &root,
            &format!("serde_runtime_{}", edition.replace('.', "_")),
            edition,
            "",
            src,
        );
        for backend in ["vm", "jit", "native"] {
            let out = Command::new(slime_bin())
                .arg("run")
                .arg(&pkg)
                .args(["--backend", backend, "--no-record"])
                .output()
                .expect("slime run");
            assert!(
                out.status.success(),
                "edition {edition} {backend} failed:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let stdout = String::from_utf8_lossy(&out.stdout);
            let lines: Vec<_> = stdout.lines().collect();
            assert_eq!(
                lines.first().copied(),
                Some("{\"id\":1,\"score\":2}"),
                "edition {edition} {backend}: {stdout}"
            );
            assert_eq!(
                lines.last().copied(),
                Some("0"),
                "edition {edition} {backend}: {stdout}"
            );
        }
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn empty_buffer_agrees_with_codegen_and_grows_on_first_write() {
    let root = temp_dir("empty_buffer");
    let path = root.join("empty.slime");
    fs::write(&path, r#"@no_alloc
pub fn empty() -> String { String.with_capacity(0usize) }
pub fn main() -> i32 {
    let mut s = empty()
    assert s.len() == 0usize
    assert s.as_str() == ""
    s.push_str("abc")
    assert s.as_str() == "abc"
    0i32
}
"#).expect("write input");
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .arg("run").arg(&path).args(["--backend", backend, "--no-record"])
            .output().expect("execute");
        assert!(out.status.success(), "{backend}: {}", String::from_utf8_lossy(&out.stderr));
    }
    let out = Command::new(slime_bin())
        .args(["explain", "codegen"]).arg(&path)
        .args(["--fn", "empty", "--target", "native", "--opt", "speed", "--json"])
        .output().expect("inspect codegen");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let report = String::from_utf8(out.stdout).expect("utf8");
    for field in ["\"no_alloc_verified\":true", "\"mir_heap_allocs\":[]", "\"alloc_chains\":[]"] {
        assert!(report.contains(field), "missing {field} in {report}");
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn editor_and_package_keep_explicit_and_implicit_library_editions() {
    use slime_diagnostics::FileId;
    use slime_pkg::{compile_package_with_sources, CompilePkgOptions, TargetKind};
    use slime_syntax::Edition;

    let root = temp_dir("source_editions");
    for (name, edition) in [("0.4", Edition::V04), ("0.5", Edition::V05)] {
        let mut db = slime_db::SlimeDb::new();
        for prefix in ["", "// relocated\n"] {
            let src = format!("{prefix}use std.http.{{default_client_options}}\npub fn main() {{\n    let _opts = default_client_options()\n    let mut xs: Vec<i32> = Vec.new()\n    xs.reverse()\n}}\n");
            let file = db.set_file_with_edition("main.slime", &src, TargetKind::Native, edition).file;
            let pkg = create_pkg(&root, "both", name, "", &src);
            let mut sources = slime_diagnostics::SourceMap::new();
            let package = compile_package_with_sources(&pkg, &CompilePkgOptions::default(), &mut sources)
                .expect("compile package");
            for (module, expected) in [("http", Edition::V05), ("vec", Edition::V04)] {
                let id = slime_hir::resolve_std_module(module, FileId(0)).expect("standard module").module.span.file;
                for (path, hir) in [("editor", db.hir(file).expect("editor HIR")), ("package", &package.hir)] {
                    assert!(hir.defs.iter().any(|def| def.span.file == id), "missing {module} in {path}");
                    assert_eq!(hir.source_editions.get(&id), Some(&expected), "{path} {name} std.{module}");
                }
            }
        }
    }
    let _ = fs::remove_dir_all(&root);
}
