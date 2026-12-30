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
    slime_lsp::server::path_to_file_uri(path)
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
    // Prime line_indexes cache on the dirty overlay and confirm it sits on line 3.
    let (overlay_syms, _) = server.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_owned())),
            ("id", JsonValue::Number(2.0)),
            ("method", JsonValue::String("textDocument/documentSymbol".to_owned())),
            ("params", obj([("textDocument", obj([("uri", JsonValue::String(uri.clone()))]))])),
        ])
        .to_json_string(),
    );
    let overlay_line = overlay_syms[0]
        .get("result")
        .and_then(JsonValue::as_array)
        .and_then(|a| a.first())
        .and_then(|s| s.get("selectionRange"))
        .and_then(|r| r.get("start"))
        .and_then(|p| p.get("line"))
        .and_then(JsonValue::as_u64);
    assert_eq!(overlay_line, Some(3), "expected overlay target on line 3: {overlay_syms:?}");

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

fn rpc_call(server: &mut LspServer, id: f64, method: &str, params: JsonValue) -> JsonValue {
    let (out, _) = server.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_owned())),
            ("id", JsonValue::Number(id)),
            ("method", JsonValue::String(method.to_owned())),
            ("params", params),
        ])
        .to_json_string(),
    );
    out[0].clone()
}

fn did_open(server: &mut LspServer, uri: &str, version: f64, text: &str) -> Vec<JsonValue> {
    server
        .handle_raw(
            &obj([
                ("jsonrpc", JsonValue::String("2.0".to_owned())),
                ("method", JsonValue::String("textDocument/didOpen".to_owned())),
                (
                    "params",
                    obj([(
                        "textDocument",
                        obj([
                            ("uri", JsonValue::String(uri.to_owned())),
                            ("version", JsonValue::Number(version)),
                            ("text", JsonValue::String(text.to_owned())),
                        ]),
                    )]),
                ),
            ])
            .to_json_string(),
        )
        .0
}

#[test]
fn moved_declaration_unicode_partial_syntax_and_generic_origin() {
    let mut server = LspServer::new();
    init(&mut server, None);
    let uri = "file:///t06_moved_unicode.slime";
    let base = "// 🚀 header 漢字\nfn id<T>(x: T) -> T { x }\nfn main() -> i32 { id(42) }\n";
    let _ = did_open(&mut server, uri, 1.0, base);

    let moved = "// 🚀 header 漢字\n// spacer 1\n// spacer 2\nfn id<T>(x: T) -> T { x }\nfn main() -> i32 { id(42) }\n";
    server.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_owned())),
            ("method", JsonValue::String("textDocument/didChange".to_owned())),
            (
                "params",
                obj([
                    (
                        "textDocument",
                        obj([
                            ("uri", JsonValue::String(uri.to_owned())),
                            ("version", JsonValue::Number(2.0)),
                        ]),
                    ),
                    (
                        "contentChanges",
                        JsonValue::Array(vec![obj([("text", JsonValue::String(moved.to_owned()))])]),
                    ),
                ]),
            ),
        ])
        .to_json_string(),
    );

    let id_call = moved.find("id(42)").expect("id call");
    let (line, col) = offset_to_lsp_pos(moved, id_call);
    let pos = obj([
        ("line", JsonValue::Number(line as f64)),
        ("character", JsonValue::Number(col as f64)),
    ]);
    let def = rpc_call(
        &mut server,
        2.0,
        "textDocument/definition",
        obj([
            ("textDocument", obj([("uri", JsonValue::String(uri.to_owned()))])),
            ("position", pos.clone()),
        ]),
    );
    assert_eq!(
        def.get("result")
            .and_then(|r| r.get("range"))
            .and_then(|r| r.get("start"))
            .and_then(|p| p.get("line"))
            .and_then(JsonValue::as_u64),
        Some(3),
        "moved definition should track line 3: {def:?}"
    );
    let origin = rpc_call(
        &mut server,
        3.0,
        "slime/expansionOrigin",
        obj([
            ("textDocument", obj([("uri", JsonValue::String(uri.to_owned()))])),
            ("position", pos),
        ]),
    );
    assert!(
        origin.get("result").is_some_and(|v| !matches!(v, JsonValue::Null)),
        "expected expansion origin for generic call id(42): {origin:?}"
    );

    let ws_syms = rpc_call(
        &mut server,
        4.0,
        "workspace/symbol",
        obj([("query", JsonValue::String("id".to_owned()))]),
    );
    assert!(
        ws_syms
            .get("result")
            .and_then(JsonValue::as_array)
            .is_some_and(|a| a.iter().any(|s| s.get("name").and_then(JsonValue::as_str) == Some("id"))),
        "workspace/symbol missing id: {ws_syms:?}"
    );

    // Partial syntax must not panic and formatting must refuse to corrupt the buffer.
    let broken_uri = "file:///t06_partial.slime";
    let broken_diags = did_open(&mut server, broken_uri, 1.0, "fn broken(x: i32 { x +\n");
    assert!(
        broken_diags[0]
            .get("params")
            .and_then(|p| p.get("diagnostics"))
            .and_then(JsonValue::as_array)
            .is_some_and(|a| !a.is_empty()),
        "expected syntax diagnostic for partial buffer"
    );
    let fmt = rpc_call(
        &mut server,
        5.0,
        "textDocument/formatting",
        obj([("textDocument", obj([("uri", JsonValue::String(broken_uri.to_owned()))]))]),
    );
    assert_eq!(
        fmt.get("result").and_then(JsonValue::as_array).map(<[JsonValue]>::len),
        Some(0),
        "partial syntax formatting must return empty edits: {fmt:?}"
    );
}

#[test]
fn linked_library_cross_pkg_rename_and_queries() {
    let dir = temp_dir("cross_pkg");
    let lib_dir = dir.join("mathlib");
    let app_dir = dir.join("app");
    fs::create_dir_all(lib_dir.join("src")).expect("mkdir lib");
    fs::create_dir_all(app_dir.join("src")).expect("mkdir app");
    fs::write(
        dir.join("slime.toml"),
        "[workspace]\nmembers = [\"mathlib\", \"app\"]\n",
    )
    .expect("ws manifest");
    fs::write(
        lib_dir.join("slime.toml"),
        "[package]\nname = \"mathlib\"\nversion = \"0.1.0\"\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("lib manifest");
    let lib_src = "pub fn double_it(x: i32) -> i32 { x + x }\n";
    fs::write(lib_dir.join("src/lib.slime"), lib_src).expect("lib src");
    fs::write(
        app_dir.join("slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\nmathlib = { path = \"../mathlib\" }\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n",
    )
    .expect("app manifest");
    let app_src = "use mathlib.double_it\npub fn run_app(n: i32) -> i32 { double_it(n) }\ntest \"app\" { run_app(3) == 6 }\n";
    fs::write(app_dir.join("src/main.slime"), app_src).expect("app src");

    let root = fs::canonicalize(&dir).expect("canon root");
    let lib_canon = fs::canonicalize(lib_dir.join("src/lib.slime")).expect("canon lib");
    let app_canon = fs::canonicalize(app_dir.join("src/main.slime")).expect("canon app");
    let lib_uri = file_uri(&lib_canon);
    let app_uri = file_uri(&app_canon);

    let mut server = LspServer::new();
    init(&mut server, Some(&file_uri(&root)));
    let _ = did_open(&mut server, &lib_uri, 1.0, lib_src);
    let _ = did_open(&mut server, &app_uri, 2.0, app_src);

    let def_off = lib_src.find("double_it").expect("def");
    let (dl, dc) = offset_to_lsp_pos(lib_src, def_off);
    let pos = obj([("line", JsonValue::Number(dl as f64)), ("character", JsonValue::Number(dc as f64))]);
    let prep = rpc_call(
        &mut server,
        10.0,
        "textDocument/prepareRename",
        obj([
            ("textDocument", obj([("uri", JsonValue::String(lib_uri.clone()))])),
            ("position", pos.clone()),
        ]),
    );
    assert_eq!(
        prep.get("result")
            .and_then(|r| r.get("placeholder"))
            .and_then(JsonValue::as_str),
        Some("double_it"),
        "prepareRename: {prep:?}"
    );
    let ren = rpc_call(
        &mut server,
        11.0,
        "textDocument/rename",
        obj([
            ("textDocument", obj([("uri", JsonValue::String(lib_uri.clone()))])),
            ("position", pos),
            ("newName", JsonValue::String("twice".to_owned())),
        ]),
    );
    let changes = ren
        .get("result")
        .and_then(|r| r.get("changes"))
        .expect("workspace edit changes");
    assert!(changes.get(&lib_uri).is_some(), "expected lib edit: {ren:?}");
    assert!(changes.get(&app_uri).is_some(), "expected cross-pkg app edit: {ren:?}");
    assert!(
        ren.get("result")
            .and_then(|r| r.get("documentChanges"))
            .and_then(JsonValue::as_array)
            .is_some_and(|a| a.len() >= 2),
        "expected versioned documentChanges: {ren:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rename_rejects_keywords_collisions_and_shadowing_and_allows_safe_rename() {
    let mut server = LspServer::new();
    init(&mut server, None);
    let uri = "file:///t06_rename_guard.slime";
    let src = "fn taken() -> i32 { 1 }\nfn work(mut n: i32) -> i32 { let keep = 2\n n = n + keep\n n }\n";
    let _ = did_open(&mut server, uri, 1.0, src);

    let taken_off = src.find("work").expect("work");
    let (wl, wc) = offset_to_lsp_pos(src, taken_off);
    let work_pos = obj([("line", JsonValue::Number(wl as f64)), ("character", JsonValue::Number(wc as f64))]);

    for bad in ["fn", "taken", "123bad", "a b"] {
        let res = rpc_call(
            &mut server,
            20.0,
            "textDocument/rename",
            obj([
                ("textDocument", obj([("uri", JsonValue::String(uri.to_owned()))])),
                ("position", work_pos.clone()),
                ("newName", JsonValue::String(bad.to_owned())),
            ]),
        );
        assert!(res.get("error").is_some(), "expected rename to reject `{bad}`: {res:?}");
    }

    let ok = rpc_call(
        &mut server,
        21.0,
        "textDocument/rename",
        obj([
            ("textDocument", obj([("uri", JsonValue::String(uri.to_owned()))])),
            ("position", work_pos),
            ("newName", JsonValue::String("compute".to_owned())),
        ]),
    );
    assert!(ok.get("result").and_then(|r| r.get("changes")).is_some(), "expected safe rename: {ok:?}");

    // Renaming local `n` to `keep` inside `work` must fail (collision/shadowing).
    let n_off = src.find("n = n").expect("local n");
    let (nl, nc) = offset_to_lsp_pos(src, n_off);
    let n_pos = obj([("line", JsonValue::Number(nl as f64)), ("character", JsonValue::Number(nc as f64))]);
    let collide = rpc_call(
        &mut server,
        22.0,
        "textDocument/rename",
        obj([
            ("textDocument", obj([("uri", JsonValue::String(uri.to_owned()))])),
            ("position", n_pos),
            ("newName", JsonValue::String("keep".to_owned())),
        ]),
    );
    assert!(collide.get("error").is_some(), "expected local rename collision error: {collide:?}");
}

#[test]
fn signature_help_inlay_hints_and_verified_code_actions() {
    let mut server = LspServer::new();
    init(&mut server, None);
    let uri = "file:///t06_sig_inlay.slime";
    let src = "fn step(mut acc: i32, delta: i32) -> i32 { acc += delta\n acc }\nfn main() -> i32 { let mut x = 0\n let _s = \"(\"\n step(x, 2) }\n";
    let _ = did_open(&mut server, uri, 1.0, src);

    let arg2_off = src.find(", 2").expect("arg2") + 2;
    let (sl, sc) = offset_to_lsp_pos(src, arg2_off);
    let sig = rpc_call(
        &mut server,
        30.0,
        "textDocument/signatureHelp",
        obj([
            ("textDocument", obj([("uri", JsonValue::String(uri.to_owned()))])),
            ("position", obj([("line", JsonValue::Number(sl as f64)), ("character", JsonValue::Number(sc as f64))])),
        ]),
    );
    assert_eq!(
        sig.get("result")
            .and_then(|r| r.get("activeParameter"))
            .and_then(JsonValue::as_u64),
        Some(1),
        "expected activeParameter=1: {sig:?}"
    );

    let hints = rpc_call(
        &mut server,
        31.0,
        "textDocument/inlayHint",
        obj([
            ("textDocument", obj([("uri", JsonValue::String(uri.to_owned()))])),
            (
                "range",
                obj([
                    ("start", obj([("line", JsonValue::Number(0.0)), ("character", JsonValue::Number(0.0))])),
                    ("end", obj([("line", JsonValue::Number(10.0)), ("character", JsonValue::Number(0.0))])),
                ]),
            ),
        ]),
    );
    assert!(
        hints
            .get("result")
            .and_then(JsonValue::as_array)
            .is_some_and(|a| a.iter().any(|h| h.get("label").and_then(JsonValue::as_str).is_some_and(|l| l.contains("mut ")))),
        "expected borrow inlay hint: {hints:?}"
    );

    // Code action must offer compiling operand conversion (`a.to_i32() + b`) and drop broken `a + b.to_i32()`.
    let cast_uri = "file:///t06_lhs_cast.slime";
    let _ = did_open(&mut server, cast_uri, 1.0, "fn f(a: i64, b: i32) -> i32 { a + b }\n");
    let ca = rpc_call(
        &mut server,
        32.0,
        "textDocument/codeAction",
        obj([
            ("textDocument", obj([("uri", JsonValue::String(cast_uri.to_owned()))])),
            (
                "range",
                obj([
                    ("start", obj([("line", JsonValue::Number(0.0)), ("character", JsonValue::Number(0.0))])),
                    ("end", obj([("line", JsonValue::Number(2.0)), ("character", JsonValue::Number(0.0))])),
                ]),
            ),
            ("context", obj([("diagnostics", JsonValue::Array(Vec::new()))])),
        ]),
    );
    let actions = ca.get("result").and_then(JsonValue::as_array).expect("actions");
    assert!(
        actions.iter().any(|a| {
            a.get("edit")
                .and_then(|e| e.get("changes"))
                .and_then(|c| c.get(cast_uri))
                .and_then(JsonValue::as_array)
                .is_some_and(|eds| eds.iter().any(|ed| ed.get("newText").and_then(JsonValue::as_str) == Some("a.to_i32() + b")))
        }),
        "expected verified lhs cast `a.to_i32() + b`: {actions:?}"
    );
}

#[test]
fn round2_local_decl_rename_raw_string_sighelp_pure_user_builtin_and_verify_new_code() {
    let mut server = LspServer::new();
    init(&mut server, None);

    // 1. Rename starting from `let` and `mut` parameter declaration sites.
    let uri = "file:///t06_r2_local.slime";
    let src = "fn f(mut n: i32) -> i32 { let total = n + 1\n n = total\n n }\n";
    let _ = did_open(&mut server, uri, 1.0, src);
    for (needle, new_name) in [("total", "sum"), ("n:", "val")] {
        let off = src.find(needle).expect("needle");
        let (l, c) = offset_to_lsp_pos(src, off);
        let pos = obj([("line", JsonValue::Number(l as f64)), ("character", JsonValue::Number(c as f64))]);
        let prep = rpc_call(
            &mut server,
            40.0,
            "textDocument/prepareRename",
            obj([("textDocument", obj([("uri", JsonValue::String(uri.to_owned()))])), ("position", pos.clone())]),
        );
        assert!(prep.get("result").is_some_and(|v| !matches!(v, JsonValue::Null)), "prepareRename {needle}: {prep:?}");
        let ren = rpc_call(
            &mut server,
            41.0,
            "textDocument/rename",
            obj([
                ("textDocument", obj([("uri", JsonValue::String(uri.to_owned()))])),
                ("position", pos),
                ("newName", JsonValue::String(new_name.to_owned())),
            ]),
        );
        assert!(ren.get("result").and_then(|r| r.get("changes")).is_some(), "rename {needle}: {ren:?}");
    }

    // 2. Pure user fn named `read` must not be blocked by `.read` Fs builtin fallback.
    let pure_uri = "file:///t06_r2_pure.slime";
    let pure_src = "fn read() -> i32 { 42 }\nfn caller() -> i32 { read() }\n";
    let _ = did_open(&mut server, pure_uri, 1.0, pure_src);
    let call_off = pure_src.find("read()").expect("call");
    let (pl, pc) = offset_to_lsp_pos(pure_src, call_off);
    let legal = rpc_call(
        &mut server,
        42.0,
        "slime/legalNextCalls",
        obj([
            ("textDocument", obj([("uri", JsonValue::String(pure_uri.to_owned()))])),
            ("position", obj([("line", JsonValue::Number(pl as f64)), ("character", JsonValue::Number(pc as f64))])),
        ]),
    );
    let read_entry = legal
        .get("result")
        .and_then(|r| r.get("calls"))
        .and_then(JsonValue::as_array)
        .and_then(|a| a.iter().find(|c| c.get("label").and_then(JsonValue::as_str) == Some("read")))
        .expect("read in legalNextCalls");
    assert!(matches!(read_entry.get("callable_now"), Some(JsonValue::Bool(true))), "{read_entry:?}");
    assert!(matches!(read_entry.get("mutates"), Some(JsonValue::Bool(false))), "{read_entry:?}");

    // 3. signatureHelp skips raw strings containing commas and quotes.
    let raw_uri = "file:///t06_r2_raw.slime";
    let raw_src = "fn take3(a: str, b: i32, c: i32) -> i32 { b + c }\nfn m() -> i32 { take3(r#\"a, \"x, y\"\"#, 2, 3) }\n";
    let _ = did_open(&mut server, raw_uri, 1.0, raw_src);
    let arg2 = raw_src.find(", 2, 3").expect("arg2") + 2;
    let (rl, rc) = offset_to_lsp_pos(raw_src, arg2);
    let sig = rpc_call(
        &mut server,
        43.0,
        "textDocument/signatureHelp",
        obj([
            ("textDocument", obj([("uri", JsonValue::String(raw_uri.to_owned()))])),
            ("position", obj([("line", JsonValue::Number(rl as f64)), ("character", JsonValue::Number(rc as f64))])),
        ]),
    );
    assert_eq!(
        sig.get("result").and_then(|r| r.get("activeParameter")).and_then(JsonValue::as_u64),
        Some(1),
        "raw string commas must not advance activeParameter: {sig:?}"
    );

    // 4. verify_fix_compiles rejects replacing 2 E0211 errors with 1 brand-new E0301 error.
    let mut db = slime_db::SlimeDb::new();
    let bad_src = "fn f() -> i32 { missing_one + missing_two }\n";
    let fid = db.set_file("v.slime", bad_src).file;
    let st = bad_src.find("missing_one").expect("span") as u32;
    let en = bad_src.find(" }").expect("end") as u32;
    let bogus = slime_diagnostics::Suggestion::safe(
        "swap to wrong type",
        slime_diagnostics::Span::new(fid, st, en),
        "\"oops\"",
    );
    assert!(!db.verify_fix_compiles(fid, &bogus), "must reject edit introducing new error code E0301");
}
