//! Independent adversarial tests for LSP cancellation and stale-output protection.
use slime_lsp::{JsonValue, LspServer};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

fn num_code(v: &JsonValue) -> Option<f64> {
    match v {
        JsonValue::Number(n) => Some(*n),
        _ => None,
    }
}

fn temp_dir(prefix: &str) -> PathBuf {
    let n = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("slime_b02_rev_lsp_{prefix}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn init_server(server: &mut LspServer, root_uri: Option<&str>) {
    let params = match root_uri {
        Some(uri) => format!(
            r#"{{"rootUri":{}}}"#,
            JsonValue::String(uri.to_owned()).to_json_string()
        ),
        None => "{}".to_owned(),
    };
    let (resps, exit) = server.handle_raw(&format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{params}}}"#
    ));
    assert!(!exit);
    assert!(resps[0].get("result").is_some(), "init failed: {:?}", resps[0]);
}

#[test]
fn stale_version_delayed_save_and_invalid_multirange_preserve_latest_buffer() {
    let mut server = LspServer::new();
    init_server(&mut server, None);
    let uri = "file:///tmp/b02_rev_ver.slime";
    server.handle_raw(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{uri}","version":1,"text":"fn f() -> i32 {{ 1 }}\n"}}}}}}"#
    ));
    server.handle_raw(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"{uri}","version":3}},"contentChanges":[{{"text":"fn f() -> i32 {{ missing_v3 }}\n"}}]}}}}"#
    ));
    // Stale version 2 MUST be ignored.
    let (stale, _) = server.handle_raw(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"{uri}","version":2}},"contentChanges":[{{"text":"fn f() -> i32 {{ 2 }}\n"}}]}}}}"#
    ));
    assert!(stale.is_empty(), "stale version must produce no diagnostics: {stale:?}");
    let fid = server.db().file_id(uri).expect("fid");
    assert_eq!(server.db().source(fid), Some("fn f() -> i32 { missing_v3 }\n"));

    // Delayed didSave with older text while buffer is open MUST NOT overwrite v3.
    server.handle_raw(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didSave","params":{{"textDocument":{{"uri":"{uri}"}},"text":"fn f() -> i32 {{ 99 }}\n"}}}}"#
    ));
    assert_eq!(server.db().source(fid), Some("fn f() -> i32 { missing_v3 }\n"));

    // Multi-range didChange where second range is invalid must roll back atomically.
    let (bad, _) = server.handle_raw(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"{uri}","version":4}},"contentChanges":[{{"range":{{"start":{{"line":0,"character":0}},"end":{{"line":0,"character":2}}}},"text":"fn"}},{{"range":{{"start":{{"line":99,"character":0}},"end":{{"line":99,"character":5}}}},"text":"bad"}}]}}}}"#
    ));
    assert!(bad.is_empty(), "invalid multi-range edit must not publish: {bad:?}");
    assert_eq!(server.db().source(fid), Some("fn f() -> i32 { missing_v3 }\n"));
}

#[test]
fn cancel_distinguishes_number_and_string_ids_and_pre_init_guard() {
    let mut server = LspServer::new();
    // Pre-init cancel of id 1 must not allow silent cancellation to hijack initialize
    // (or verify exact documented behavior when cancelling before init).
    let (c_resps, _) = server.handle_raw(
        r#"{"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":99}}"#,
    );
    assert!(c_resps.is_empty());
    init_server(&mut server, None);

    // Cancel string "7", numeric 7 must still succeed.
    server.handle_raw(r#"{"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":"7"}}"#);
    let (num7, _) = server.handle_raw(r#"{"jsonrpc":"2.0","id":7,"method":"slime/stats"}"#);
    assert!(num7[0].get("result").is_some(), "numeric id 7 must not be cancelled by string \"7\": {num7:?}");

    let (str7, _) = server.handle_raw(r#"{"jsonrpc":"2.0","id":"7","method":"slime/stats"}"#);
    assert_eq!(
        str7[0].get("error").and_then(|e| e.get("code")).and_then(num_code),
        Some(-32800.0),
        "string id \"7\" must return -32800: {str7:?}"
    );

    // Cancelling > 1024 ids must remain bounded and cancel recent IDs.
    for i in 100..1200 {
        server.handle_raw(&format!(
            r#"{{"jsonrpc":"2.0","method":"$/cancelRequest","params":{{"id":{i}}}}}"#
        ));
    }
    let (recent, _) = server.handle_raw(r#"{"jsonrpc":"2.0","id":1199,"method":"slime/stats"}"#);
    assert_eq!(
        recent[0].get("error").and_then(|e| e.get("code")).and_then(num_code),
        Some(-32800.0)
    );
    let (evicted, _) = server.handle_raw(r#"{"jsonrpc":"2.0","id":100,"method":"slime/stats"}"#);
    assert!(evicted[0].get("result").is_some(), "oldest cancelled ID past cap must be evicted");
}

#[test]
fn did_close_reverts_overlay_and_republishes_dependent_diagnostics() {
    let dir = temp_dir("close_revert");
    let dep = dir.join("dep");
    let app = dir.join("app");
    fs::create_dir_all(dep.join("src")).expect("dep src");
    fs::create_dir_all(app.join("src")).expect("app src");
    fs::write(dir.join("slime.toml"), "[workspace]\nmembers = [\"dep\", \"app\"]\n").expect("ws");
    fs::write(dep.join("slime.toml"), "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nentry = \"src/main.slime\"\n").expect("dep");
    fs::write(dep.join("src/main.slime"), "pub fn api(x: i32) -> i32 { x + 1 }\n").expect("dep src");
    fs::write(app.join("slime.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.slime\"\n[dependencies]\ndep = { path = \"../dep\" }\n").expect("app");
    fs::write(app.join("src/main.slime"), "use dep.api\nfn main() -> i32 { api(1) }\n").expect("app src");

    let root_uri = slime_lsp::server::path_to_file_uri(&fs::canonicalize(&dir).expect("canon dir"));
    let dep_uri = slime_lsp::server::path_to_file_uri(&fs::canonicalize(dep.join("src/main.slime")).expect("canon dep"));
    let app_uri = slime_lsp::server::path_to_file_uri(&fs::canonicalize(app.join("src/main.slime")).expect("canon app"));
    let dep_uri_json = JsonValue::String(dep_uri.clone()).to_json_string();

    let mut server = LspServer::new();
    init_server(&mut server, Some(&root_uri));
    server.handle_raw(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":{dep_uri_json},"version":1,"text":"fn api(x: i32) -> i32 {{ x + 1 }}\n"}}}}}}"#
    ));
    let (close_out, _) = server.handle_raw(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didClose","params":{{"textDocument":{{"uri":{dep_uri_json}}}}}}}"#
    ));
    let app_pub = close_out
        .iter()
        .find(|m| {
            m.get("params")
                .and_then(|p| p.get("uri"))
                .and_then(JsonValue::as_str)
                == Some(app_uri.as_str())
        })
        .expect("didClose must republish invalidated dependent app diagnostics");
    let diags = app_pub
        .get("params")
        .and_then(|p| p.get("diagnostics"))
        .and_then(JsonValue::as_array)
        .expect("diagnostics array");
    assert!(diags.is_empty(), "closing overlay must restore clean app diagnostics: {diags:?}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn initialize_rejects_invalid_target_option() {
    let mut server = LspServer::new();
    let (resps, _) = server.handle_raw(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"initializationOptions":{"slimeCompileTarget":"bogus"}}}"#,
    );
    assert_eq!(
        resps[0].get("error").and_then(|e| e.get("code")).and_then(num_code),
        Some(-32602.0)
    );
}
