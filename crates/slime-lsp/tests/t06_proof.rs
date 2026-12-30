//! Baseline failing proofs and passing controls for T06 LSP defects.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_lsp::json::{obj, JsonValue};
use slime_lsp::server::offset_to_lsp_pos;
use slime_lsp::LspServer;

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

fn temp_dir(prefix: &str) -> PathBuf {
    let n = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("slime_t06_proof_{prefix}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn init(server: &mut LspServer, root_uri: Option<&str>) -> JsonValue {
    let params = match root_uri {
        Some(uri) => obj([("rootUri", JsonValue::String(uri.to_owned()))]),
        None => obj([]),
    };
    let (out, _) = server.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_owned())),
            ("id", JsonValue::Number(1.0)),
            ("method", JsonValue::String("initialize".to_owned())),
            ("params", params),
        ])
        .to_json_string(),
    );
    out[0].clone()
}

fn file_uri(path: &std::path::Path) -> String {
    format!("file://{}", path.display())
}

#[test]
fn passing_control_basic_hover_and_definition_work() {
    let mut server = LspServer::new();
    let res = init(&mut server, None);
    assert!(res.get("result").is_some());
    let src = "fn helper(x: i32) -> i32 { x + 1 }\nfn main() -> i32 { helper(2) }\n";
    let uri = "file:///t06_control.slime";
    server.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_owned())),
            ("method", JsonValue::String("textDocument/didOpen".to_owned())),
            (
                "params",
                obj([(
                    "textDocument",
                    obj([
                        ("uri", JsonValue::String(uri.to_owned())),
                        ("version", JsonValue::Number(1.0)),
                        ("text", JsonValue::String(src.to_owned())),
                    ]),
                )]),
            ),
        ])
        .to_json_string(),
    );
    let call_off = src.find("helper(2)").expect("call");
    let (line, col) = offset_to_lsp_pos(src, call_off);
    let (def, _) = server.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_owned())),
            ("id", JsonValue::Number(2.0)),
            ("method", JsonValue::String("textDocument/definition".to_owned())),
            (
                "params",
                obj([
                    ("textDocument", obj([("uri", JsonValue::String(uri.to_owned()))])),
                    (
                        "position",
                        obj([
                            ("line", JsonValue::Number(line as f64)),
                            ("character", JsonValue::Number(col as f64)),
                        ]),
                    ),
                ]),
            ),
        ])
        .to_json_string(),
    );
    assert_eq!(
        def[0]
            .get("result")
            .and_then(|r| r.get("range"))
            .and_then(|r| r.get("start"))
            .and_then(|p| p.get("line"))
            .and_then(JsonValue::as_u64),
        Some(0)
    );
}

#[test]
fn did_close_workspace_overlay_must_invalidate_line_index_cache() {
    let dir = temp_dir("overlay_line_idx");
    fs::create_dir_all(dir.join("src")).expect("mkdir src");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"overlay_idx\"\nversion = \"0.1.0\"\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write manifest");
    let lib_path = dir.join("src/lib.slime");
    let disk_src = "pub fn target() -> i32 { 42 }\n";
    fs::write(&lib_path, disk_src).expect("write lib");
    let root = fs::canonicalize(&dir).expect("canon");
    let lib_canon = fs::canonicalize(&lib_path).expect("canon lib");
    let uri = file_uri(&lib_canon);

    let mut server = LspServer::new();
    init(&mut server, Some(&file_uri(&root)));

    // Open a multi-line overlay with short lines so reverted byte offsets land on a later stale line.
    let overlay_src = "// a\n// b\n// c\npub fn target() -> i32 { 42 }\n";
    server.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_owned())),
            ("method", JsonValue::String("textDocument/didOpen".to_owned())),
            (
                "params",
                obj([(
                    "textDocument",
                    obj([
                        ("uri", JsonValue::String(uri.clone())),
                        ("version", JsonValue::Number(1.0)),
                        ("text", JsonValue::String(overlay_src.to_owned())),
                    ]),
                )]),
            ),
        ])
        .to_json_string(),
    );
    // Prime line_indexes cache on the dirty overlay.
    let _ = server.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_owned())),
            ("id", JsonValue::Number(2.0)),
            ("method", JsonValue::String("textDocument/documentSymbol".to_owned())),
            ("params", obj([("textDocument", obj([("uri", JsonValue::String(uri.clone()))]))])),
        ])
        .to_json_string(),
    );

    // Close overlay -> reverts to 1-line disk_src (`target` is back on line 0).
    server.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_owned())),
            ("method", JsonValue::String("textDocument/didClose".to_owned())),
            ("params", obj([("textDocument", obj([("uri", JsonValue::String(uri.clone()))]))])),
        ])
        .to_json_string(),
    );
    let (syms, _) = server.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_owned())),
            ("id", JsonValue::Number(3.0)),
            ("method", JsonValue::String("textDocument/documentSymbol".to_owned())),
            ("params", obj([("textDocument", obj([("uri", JsonValue::String(uri))]))])),
        ])
        .to_json_string(),
    );
    let _ = fs::remove_dir_all(&dir);
    let line = syms[0]
        .get("result")
        .and_then(JsonValue::as_array)
        .and_then(|a| a.first())
        .and_then(|s| s.get("selectionRange"))
        .and_then(|r| r.get("start"))
        .and_then(|p| p.get("line"))
        .and_then(JsonValue::as_u64);
    assert_eq!(line, Some(0), "stale line_indexes after didClose revert: {syms:?}");
}

#[test]
fn lsp_supports_workspace_symbol_rename_signature_help_and_inlay_hints() {
    let mut server = LspServer::new();
    let res = init(&mut server, None);
    let caps = res
        .get("result")
        .and_then(|r| r.get("capabilities"))
        .expect("capabilities");
    for cap in [
        "workspaceSymbolProvider",
        "renameProvider",
        "signatureHelpProvider",
        "inlayHintProvider",
    ] {
        assert!(caps.get(cap).is_some(), "missing LSP capability `{cap}` in {caps:?}");
    }
}

#[test]
fn lsp_diagnostic_uses_primary_span_and_emits_related_information() {
    let src = "@gpu(fragment)\npub fn bad(\n    @binding(0, 0) a: texture2d<f32>,\n    @binding(0, 0) b: sampler\n) -> @location(0) vec4 {\n    a.sample(b, vec2(0.0, 0.0))\n}\n";
    let uri = "file:///t06_primary_span.slime";
    let mut server = LspServer::new();
    init(&mut server, None);
    let (out, _) = server.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_owned())),
            ("method", JsonValue::String("textDocument/didOpen".to_owned())),
            (
                "params",
                obj([(
                    "textDocument",
                    obj([
                        ("uri", JsonValue::String(uri.to_owned())),
                        ("version", JsonValue::Number(1.0)),
                        ("text", JsonValue::String(src.to_owned())),
                    ]),
                )]),
            ),
        ])
        .to_json_string(),
    );
    let diags = out[0]
        .get("params")
        .and_then(|p| p.get("diagnostics"))
        .and_then(JsonValue::as_array)
        .expect("diagnostics");
    let dup = diags
        .iter()
        .find(|d| d.get("code").and_then(JsonValue::as_str) == Some("E0331"))
        .expect("E0331 diagnostic");
    let primary_line = dup
        .get("range")
        .and_then(|r| r.get("start"))
        .and_then(|p| p.get("line"))
        .and_then(JsonValue::as_u64);
    assert_eq!(primary_line, Some(3), "expected primary span on line 3 (b), got {dup:?}");
    let rel = dup
        .get("relatedInformation")
        .and_then(JsonValue::as_array)
        .expect("relatedInformation missing on diagnostic with secondary label");
    assert!(!rel.is_empty(), "expected secondary label in relatedInformation: {dup:?}");
}
