//! Live stdio LSP tests for dynamic `slime/debugConfig` and `slime/inspectKernel` (Y09).

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_lsp::json::{parse_json, JsonValue};
use slime_lsp::LspServer;

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let seq = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_helium3_lsp_{label}_{}_{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn frame(msg: &str) -> Vec<u8> {
    format!("Content-Length: {}\r\n\r\n{msg}", msg.len()).into_bytes()
}

fn run_stdio_session(messages: &[String]) -> Vec<JsonValue> {
    let mut input = Vec::new();
    for m in messages {
        input.extend_from_slice(&frame(m));
    }
    let mut reader = Cursor::new(input);
    let mut output = Vec::new();
    let mut server = LspServer::new();
    let code = server.serve(&mut reader, &mut output).expect("serve stdio");
    assert_eq!(code, 0, "expected graceful shutdown exit 0");

    let mut parsed = Vec::new();
    let mut slice = output.as_slice();
    while !slice.is_empty() {
        let end = slice
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("header terminator");
        let hdr = std::str::from_utf8(&slice[..end]).expect("utf8 header");
        let cl: usize = hdr
            .lines()
            .find_map(|l| l.strip_prefix("Content-Length:"))
            .expect("Content-Length")
            .trim()
            .parse()
            .expect("length");
        let body_start = end + 4;
        let body = std::str::from_utf8(&slice[body_start..body_start + cl]).expect("utf8 body");
        parsed.push(parse_json(body).expect("json body"));
        slice = &slice[body_start + cl..];
    }
    parsed
}

fn file_uri(path: &std::path::Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

fn json_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

#[test]
fn debug_config_resolves_workspace_bin_binary_and_gpu_kernel_over_stdio() {
    let root = temp_dir("debug_cfg");
    fs::create_dir_all(root.join("src")).expect("mkdir src");
    fs::create_dir_all(root.join("target/debug")).expect("mkdir target/debug");
    let exe_name = if cfg!(windows) { "demo_app.exe" } else { "demo_app" };
    let fake_bin = root.join("target/debug").join(exe_name);
    fs::write(&fake_bin, b"binary").expect("write fake bin");

    fs::write(
        root.join("slime.toml"),
        "[package]\nname = \"demo_pkg\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"demo_app\"\npath = \"src/main.slime\"\n",
    )
    .expect("write manifest");

    let src_text = "@copy\nstruct Params { scale: f32 }\n\n@gpu(compute)\n@workgroup_size(64, 1, 1)\npub fn scale_kernel(@builtin(global_invocation_id) id: vec3u, @uniform p: Params, @storage(read_write) out: gpu_buf<f32>) {\n    if id.x == 0u32 && id.y == 0u32 && id.z == 0u32 {\n        out[0u32] = p.scale\n    }\n}\n\npub fn main() -> i32 { 0 }\n";
    let main_path = root.join("src/main.slime");
    fs::write(&main_path, src_text).expect("write main.slime");

    let root_uri = file_uri(&root);
    let doc_uri = file_uri(&main_path);
    let msgs = vec![
        format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"processId":null,"rootUri":"{root_uri}","capabilities":{{}}}}}}"#
        ),
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#.to_owned(),
        format!(
            r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{doc_uri}","languageId":"slime","version":1,"text":"{}"}}}}}}"#,
            json_escape(src_text)
        ),
        format!(
            r#"{{"jsonrpc":"2.0","id":2,"method":"slime/debugConfig","params":{{"textDocument":{{"uri":"{doc_uri}"}},"fn":"main"}}}}"#
        ),
        format!(
            r#"{{"jsonrpc":"2.0","id":3,"method":"slime/debugConfig","params":{{"textDocument":{{"uri":"{doc_uri}"}},"target":"web"}}}}"#
        ),
        format!(
            r#"{{"jsonrpc":"2.0","id":4,"method":"slime/inspectKernel","params":{{"textDocument":{{"uri":"{doc_uri}"}}}}}}"#
        ),
        format!(
            r#"{{"jsonrpc":"2.0","id":5,"method":"slime/inspectKernel","params":{{"textDocument":{{"uri":"{doc_uri}"}},"kernel":"missing_kernel"}}}}"#
        ),
        r#"{"jsonrpc":"2.0","id":9,"method":"shutdown","params":null}"#.to_owned(),
        r#"{"jsonrpc":"2.0","method":"exit","params":null}"#.to_owned(),
    ];

    let responses = run_stdio_session(&msgs);
    let by_id = |id: u64| {
        responses
            .iter()
            .find(|v| v.get("id").and_then(JsonValue::as_u64) == Some(id))
            .unwrap_or_else(|| panic!("missing response id={id}"))
            .get("result")
            .unwrap_or_else(|| panic!("missing result for id={id}"))
    };

    let dbg = by_id(2);
    assert_eq!(dbg.get("package").and_then(JsonValue::as_str), Some("demo_pkg"));
    assert_eq!(dbg.get("entryKind").and_then(JsonValue::as_str), Some("bin"));
    assert_eq!(dbg.get("targetName").and_then(JsonValue::as_str), Some("demo_app"));
    assert_eq!(dbg.get("target").and_then(JsonValue::as_str), Some("native"));
    assert_eq!(dbg.get("binaryExists"), Some(&JsonValue::Bool(true)));
    assert_eq!(dbg.get("fn").and_then(JsonValue::as_str), Some("main"));
    assert_eq!(dbg.get("gpuKernel").and_then(JsonValue::as_str), Some("scale_kernel"));
    assert_eq!(dbg.get("workgroups").and_then(JsonValue::as_str), Some("64,1,1"));
    assert!(
        dbg.get("binaryPath")
            .and_then(JsonValue::as_str)
            .is_some_and(|p| p.ends_with(exe_name)),
        "unexpected binaryPath: {dbg:?}"
    );
    let args: Vec<&str> = dbg
        .get("args")
        .and_then(JsonValue::as_array)
        .expect("args array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert!(args.contains(&"--fn") && args.contains(&"main"), "{args:?}");
    assert!(args.contains(&"--gpu-kernel") && args.contains(&"scale_kernel"), "{args:?}");
    assert!(args.contains(&"--workgroups") && args.contains(&"64,1,1"), "{args:?}");

    let dbg_web = by_id(3);
    assert_eq!(dbg_web.get("target").and_then(JsonValue::as_str), Some("web"));
    assert_eq!(dbg_web.get("binaryExists"), Some(&JsonValue::Bool(false)));
    assert!(
        dbg_web
            .get("binaryPath")
            .and_then(JsonValue::as_str)
            .is_some_and(|p| p.ends_with("demo_app.wasm")),
        "unexpected web binaryPath: {dbg_web:?}"
    );

    let kern_resp = by_id(4);
    assert_eq!(kern_resp.get("target").and_then(JsonValue::as_str), Some("native"));
    assert!(
        kern_resp
            .get("errors")
            .and_then(JsonValue::as_array)
            .is_some_and(|e| e.is_empty()),
        "unexpected kernel errors: {kern_resp:?}"
    );
    let kernels = kern_resp
        .get("kernels")
        .and_then(JsonValue::as_array)
        .expect("kernels array");
    assert_eq!(kernels.len(), 1, "expected 1 kernel: {kernels:?}");
    let k = &kernels[0];
    assert_eq!(k.get("name").and_then(JsonValue::as_str), Some("scale_kernel"));
    assert_eq!(k.get("stage").and_then(JsonValue::as_str), Some("compute"));
    let wg: Vec<u64> = k
        .get("workgroupSize")
        .and_then(JsonValue::as_array)
        .expect("workgroupSize")
        .iter()
        .filter_map(JsonValue::as_u64)
        .collect();
    assert_eq!(wg, vec![64, 1, 1]);
    let bindings = k
        .get("bindings")
        .and_then(JsonValue::as_array)
        .expect("bindings");
    assert!(bindings.len() >= 2, "expected uniform + storage bindings: {bindings:?}");
    let structs = k
        .get("structs")
        .and_then(JsonValue::as_array)
        .expect("structs");
    assert!(
        structs
            .iter()
            .any(|s| s.get("name").and_then(JsonValue::as_str) == Some("Params")),
        "expected Params struct layout: {structs:?}"
    );
    assert!(
        k.get("signature")
            .and_then(JsonValue::as_str)
            .is_some_and(|sig| sig.contains("scale_kernel")),
        "expected kernel signature: {k:?}"
    );

    let missing = by_id(5)
        .get("kernels")
        .and_then(JsonValue::as_array)
        .expect("missing kernels array");
    assert!(missing.is_empty(), "expected empty filter result: {missing:?}");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn debug_config_and_inspect_kernel_handle_standalone_non_gpu_file() {
    let root = temp_dir("standalone");
    let src_text = "pub fn add(a: i32, b: i32) -> i32 { a + b }\n";
    let path = root.join("plain.slime");
    fs::write(&path, src_text).expect("write plain.slime");
    let uri = file_uri(&path);
    let msgs = vec![
        format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"processId":null,"rootUri":"{}","capabilities":{{}}}}}}"#,
            file_uri(&root)
        ),
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#.to_owned(),
        format!(
            r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{uri}","languageId":"slime","version":1,"text":"{}"}}}}}}"#,
            json_escape(src_text)
        ),
        format!(r#"{{"jsonrpc":"2.0","id":2,"method":"slime/debugConfig","params":{{"textDocument":{{"uri":"{uri}"}}}}}}"#),
        format!(r#"{{"jsonrpc":"2.0","id":3,"method":"slime/inspectKernel","params":{{"textDocument":{{"uri":"{uri}"}}}}}}"#),
        r#"{"jsonrpc":"2.0","id":4,"method":"shutdown","params":null}"#.to_owned(),
        r#"{"jsonrpc":"2.0","method":"exit","params":null}"#.to_owned(),
    ];
    let responses = run_stdio_session(&msgs);
    let dbg = responses
        .iter()
        .find(|v| v.get("id").and_then(JsonValue::as_u64) == Some(2))
        .and_then(|v| v.get("result"))
        .expect("dbg result");
    assert_eq!(dbg.get("entryKind").and_then(JsonValue::as_str), Some("file"));
    assert_eq!(dbg.get("package"), Some(&JsonValue::Null));
    assert_eq!(dbg.get("gpuKernel"), Some(&JsonValue::Null));
    assert_eq!(dbg.get("binaryExists"), Some(&JsonValue::Bool(false)));

    let kern = responses
        .iter()
        .find(|v| v.get("id").and_then(JsonValue::as_u64) == Some(3))
        .and_then(|v| v.get("result"))
        .expect("kern result");
    assert_eq!(
        kern.get("kernels")
            .and_then(JsonValue::as_array)
            .map(<[_]>::len),
        Some(0)
    );
    let _ = fs::remove_dir_all(&root);
}
