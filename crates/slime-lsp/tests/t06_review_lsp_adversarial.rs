//! Independent blind adversarial tests for T06 (`slime-lsp` and `slime-db` unified queries).

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_diagnostics::Span;
use slime_lsp::json::{parse_json, JsonValue};
use slime_lsp::server::offset_to_lsp_pos;
use slime_lsp::LspServer;

fn as_bool(v: &JsonValue) -> Option<bool> {
    match v {
        JsonValue::Bool(b) => Some(*b),
        _ => None,
    }
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(prefix: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{}", std::process::id(), id));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn json_str(value: &str) -> String {
    JsonValue::String(value.to_owned()).to_json_string()
}

fn file_uri(path: &std::path::Path) -> String {
    let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    slime_lsp::server::path_to_file_uri(&canon)
}

fn init_server(root: Option<&std::path::Path>) -> LspServer {
    let mut srv = LspServer::new();
    let msg = match root {
        Some(dir) => format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"rootUri":{}}}}}"#,
            json_str(&file_uri(dir))
        ),
        None => r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#.to_owned(),
    };
    let (res, exit) = srv.handle_raw(&msg);
    assert!(!exit);
    assert_eq!(res.len(), 1);
    assert!(res[0].get("result").is_some(), "init failed: {:?}", res[0]);
    let _ = srv.handle_raw(r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#);
    srv
}

fn req(srv: &mut LspServer, id: u64, method: &str, params_json: &str) -> JsonValue {
    let raw = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params_json}}}"#);
    let (out, exit) = srv.handle_raw(&raw);
    assert!(!exit);
    assert_eq!(out.len(), 1, "expected 1 reply for {method}, got {out:?}");
    out.into_iter().next().expect("reply")
}

fn did_open(srv: &mut LspServer, uri: &str, version: i32, text: &str) -> Vec<JsonValue> {
    let uri_json = json_str(uri);
    let escaped = json_str(text);
    let raw = format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":{uri_json},"languageId":"slime","version":{version},"text":{escaped}}}}}}}"#
    );
    srv.handle_raw(&raw).0
}

fn did_change_full(srv: &mut LspServer, uri: &str, version: i32, text: &str) -> Vec<JsonValue> {
    let uri_json = json_str(uri);
    let escaped = json_str(text);
    let raw = format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":{uri_json},"version":{version}}},"contentChanges":[{{"text":{escaped}}}]}}}}"#
    );
    srv.handle_raw(&raw).0
}

fn did_close(srv: &mut LspServer, uri: &str) -> Vec<JsonValue> {
    let uri_json = json_str(uri);
    let raw = format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didClose","params":{{"textDocument":{{"uri":{uri_json}}}}}}}"#
    );
    srv.handle_raw(&raw).0
}

fn utf16_pos_oracle(text: &str, byte_offset: usize) -> (usize, usize) {
    let mut line = 0usize;
    let mut col = 0usize;
    for ch in text[..byte_offset].chars() {
        if ch == '\n' {
            line += 1;
            col = 0;
        } else if ch != '\r' {
            col += ch.len_utf16();
        }
    }
    (line, col)
}

fn pos_params(uri: &str, text: &str, byte_offset: usize) -> String {
    let (l, c) = utf16_pos_oracle(text, byte_offset);
    format!(r#"{{"textDocument":{{"uri":{}}},"position":{{"line":{l},"character":{c}}}}}"#, json_str(uri))
}

#[test]
fn moved_declaration_unicode_crlf_matches_cold_lsp_positions() {
    let uri = "file:///review_moved_unicode.slime";
    let v1 = "fn caller() -> i32 {\r\n    let v = helper(10)\r\n    v\r\n}\r\nfn helper(x: i32) -> i32 {\r\n    x + 1\r\n}\r\n";
    let v2 = concat!(
        "// 日本語 😀 header\r\n",
        "/* 😀中é */\tfn helper(x: i32) -> i32 {\r\n",
        "    x + 1\r\n",
        "}\r\n",
        "/* αβγ 😀 */\tfn caller() -> i32 {\r\n",
        "    let v = /* 😀 */ helper(10)\r\n",
        "    v\r\n",
        "}\r\n",
    );

    let mut warm = init_server(None);
    did_open(&mut warm, uri, 1, v1);
    did_change_full(&mut warm, uri, 2, v2);

    let mut cold = init_server(None);
    did_open(&mut cold, uri, 1, v2);

    let call_off = v2.rfind("helper(10)").expect("call site");
    let fn_off = v2.find("fn helper(x").expect("fn def site");
    let (exp_dl, exp_dc) = utf16_pos_oracle(v2, fn_off);
    assert_eq!(offset_to_lsp_pos(v2, fn_off), (exp_dl, exp_dc));

    let pos = pos_params(uri, v2, call_off);
    let warm_def = req(&mut warm, 10, "textDocument/definition", &pos);
    let cold_def = req(&mut cold, 10, "textDocument/definition", &pos);
    assert_eq!(warm_def, cold_def, "definition drift after move+unicode edit");
    let start = warm_def
        .get("result")
        .and_then(|r| r.get("range"))
        .and_then(|r| r.get("start"))
        .expect("def range start");
    assert_eq!(start.get("line").and_then(JsonValue::as_u64), Some(exp_dl as u64));
    assert_eq!(start.get("character").and_then(JsonValue::as_u64), Some(exp_dc as u64));

    for method in [
        "textDocument/hover",
        "textDocument/references",
        "textDocument/documentSymbol",
        "textDocument/formatting",
    ] {
        let p = if method == "textDocument/documentSymbol" || method == "textDocument/formatting" {
            format!(r#"{{"textDocument":{{"uri":"{uri}"}}}}"#)
        } else {
            pos.clone()
        };
        let w = req(&mut warm, 20, method, &p);
        let c = req(&mut cold, 20, method, &p);
        assert_eq!(w, c, "{method} mismatch between warm moved and cold server");
    }
}

#[test]
fn partial_syntax_fuzz_never_panics_and_returns_valid_ranges() {
    let cases = [
        "fn f(",
        "fn f() { let x = }",
        "fn f() { x. }",
        "struct S { a: ",
        "match x { Some(v) => ",
        "let s = \"😀",
        "/* unclosed comment 😀",
        "fn f() uses { ",
        "enum E { A, ",
        "fn f(a: i32, ",
    ];
    let mut srv = init_server(None);
    for (idx, src) in cases.iter().enumerate() {
        let uri = format!("file:///partial_{idx}.slime");
        let notifs = did_open(&mut srv, &uri, 1, src);
        for n in notifs {
            assert!(n.get("params").and_then(|p| p.get("diagnostics")).is_some());
        }
        let doc_only = format!(r#"{{"textDocument":{{"uri":"{uri}"}}}}"#);
        let mut safe_off = src.len().saturating_sub(1);
        while safe_off > 0 && !src.is_char_boundary(safe_off) {
            safe_off -= 1;
        }
        let pos = pos_params(&uri, src, safe_off);
        for method in [
            "textDocument/hover",
            "textDocument/definition",
            "textDocument/references",
            "textDocument/completion",
            "textDocument/prepareRename",
            "textDocument/signatureHelp",
            "slime/diagnosticsGrouped",
            "slime/legalNextCalls",
            "slime/capabilityPaths",
            "slime/affectedTests",
        ] {
            let r = req(&mut srv, 100 + idx as u64, method, &pos);
            assert!(r.get("error").is_none(), "{method} errored on {src:?}: {r:?}");
        }
        for method in ["textDocument/documentSymbol", "textDocument/formatting"] {
            let r = req(&mut srv, 200 + idx as u64, method, &doc_only);
            assert!(r.get("error").is_none(), "{method} errored on {src:?}: {r:?}");
        }
        let ws = req(&mut srv, 300 + idx as u64, "workspace/symbol", r#"{"query":""}"#);
        assert!(ws.get("result").is_some());
        let ca = req(
            &mut srv,
            400 + idx as u64,
            "textDocument/codeAction",
            &format!(r#"{{"textDocument":{{"uri":"{uri}"}},"range":{{"start":{{"line":0,"character":0}},"end":{{"line":0,"character":0}}}},"context":{{"diagnostics":[]}}}}"#),
        );
        assert!(ca.get("result").is_some());
    }
}

#[test]
fn rename_rejects_bad_targets_preserves_comments_strings_and_other_scopes() {
    let uri = "file:///review_rename_local.slime";
    let src = concat!(
        "// total should stay untouched\n",
        "fn other() -> i32 {\n",
        "    let total = 99\n",
        "    total\n",
        "}\n",
        "fn outer() -> i32 { 7 }\n",
        "fn compute(base: i32) -> i32 {\n",
        "    let /* 😀 */ total = base + outer()\n",
        "    let label = \"total\"\n",
        "    let keep = 5\n",
        "    total + keep\n",
        "}\n",
    );
    let mut srv = init_server(None);
    did_open(&mut srv, uri, 1, src);

    // prepareRename must reject keyword, comment, string literal, and whitespace.
    for needle in ["fn other", "total should", "\"total\"", "    let"] {
        let off = src.find(needle).expect(needle);
        let p = pos_params(uri, src, off);
        let r = req(&mut srv, 1, "textDocument/prepareRename", &p);
        assert_eq!(r.get("result"), Some(&JsonValue::Null), "should reject prepareRename at {needle:?}: {r:?}");
    }

    let total_def = src.find("/* 😀 */ total").expect("def") + "/* 😀 */ ".len();
    let _p = pos_params(uri, src, total_def);

    for bad_name in ["fn", "123", "a-b", "total", "keep", "outer"] {
        let rp = format!(
            r#"{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{},"character":{}}},"newName":"{bad_name}"}}"#,
            utf16_pos_oracle(src, total_def).0,
            utf16_pos_oracle(src, total_def).1
        );
        let r = req(&mut srv, 2, "textDocument/rename", &rp);
        assert!(r.get("error").is_some(), "rename to `{bad_name}` should fail: {r:?}");
    }

    // Valid rename of local `total` -> `sum` must touch only `compute`'s two occurrences.
    let (line, ch) = utf16_pos_oracle(src, total_def);
    let r = req(
        &mut srv,
        3,
        "textDocument/rename",
        &format!(r#"{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{line},"character":{ch}}},"newName":"sum"}}"#),
    );
    let result = r.get("result").unwrap_or_else(|| panic!("valid rename failed: {r:?}"));
    let edits = result
        .get("changes")
        .and_then(|c| c.get(uri))
        .and_then(JsonValue::as_array)
        .expect("changes edits");
    assert_eq!(edits.len(), 2, "expected only 2 edits in compute(), got {edits:?}");
    // Verify versioned documentChanges matches version 1.
    let dc = result
        .get("documentChanges")
        .and_then(JsonValue::as_array)
        .expect("documentChanges");
    assert_eq!(dc.len(), 1);
    assert_eq!(
        dc[0].get("textDocument").and_then(|t| t.get("version")).and_then(JsonValue::as_u64),
        Some(1)
    );
}

#[test]
fn cross_pkg_rename_must_not_corrupt_unrelated_struct_field_literal() {
    let root = temp_dir("slime_t06_xpkg_rename");
    let lib_dir = root.join("lib");
    let app_dir = root.join("app");
    fs::create_dir_all(lib_dir.join("src")).expect("unwrap");
    fs::create_dir_all(app_dir.join("src")).expect("unwrap");
    fs::write(lib_dir.join("slime.toml"), "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n").expect("unwrap");
    let lib_src = "pub fn helper(x: i32) -> i32 { x + 1 }\n";
    let lib_file = lib_dir.join("src/lib.slime");
    fs::write(&lib_file, lib_src).expect("unwrap");

    fs::write(
        app_dir.join("slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\nlib = { path = \"../lib\" }\n",
    )
    .expect("unwrap");
    let app_src = concat!(
        "use lib.helper\n",
        "struct Boxed { helper: i32 }\n",
        "pub fn main() -> i32 {\n",
        "    let b = Boxed { helper: 10 }\n",
        "    helper(b.helper)\n",
        "}\n",
    );
    let app_file = app_dir.join("src/main.slime");
    fs::write(&app_file, app_src).expect("unwrap");

    let mut srv = init_server(Some(&app_dir));
    let app_uri = file_uri(&app_file);
    let lib_uri = file_uri(&lib_file);
    did_open(&mut srv, &lib_uri, 1, lib_src);
    did_open(&mut srv, &app_uri, 1, app_src);

    let def_off = lib_src.find("helper").expect("lib helper");
    let (line, ch) = utf16_pos_oracle(lib_src, def_off);
    let res = req(
        &mut srv,
        10,
        "textDocument/rename",
        &format!(r#"{{"textDocument":{{"uri":{}}},"position":{{"line":{line},"character":{ch}}},"newName":"bump"}}"#, json_str(&lib_uri)),
    );
    assert!(res.get("error").is_none(), "rename failed: {res:?}");
    let lib_edits = res
        .get("result")
        .and_then(|r| r.get("changes"))
        .and_then(|c| c.get(lib_uri.as_str()))
        .and_then(JsonValue::as_array)
        .expect("lib edits present");
    assert_eq!(lib_edits.len(), 1, "expected 1 lib edit, got {lib_edits:?}");
    let app_edits = res
        .get("result")
        .and_then(|r| r.get("changes"))
        .and_then(|c| c.get(app_uri.as_str()))
        .and_then(JsonValue::as_array)
        .map(<[JsonValue]>::to_vec)
        .unwrap_or_default();
    assert!(
        !app_edits.is_empty(),
        "expected cross-pkg app edits for `use lib.helper` and `helper(...)`: {res:?}"
    );
    let field_line = app_src.lines().position(|l| l.contains("Boxed { helper: 10 }")).expect("field line");
    for e in &app_edits {
        let edit_line = e
            .get("range")
            .and_then(|r| r.get("start"))
            .and_then(|s| s.get("line"))
            .and_then(JsonValue::as_u64)
            .expect("unwrap");
        assert_ne!(
            edit_line, field_line as u64,
            "cross-pkg rename corrupted unrelated struct field literal `Boxed {{ helper: 10 }}`: {app_edits:?}"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn signature_help_handles_nested_calls_strings_and_raw_strings() {
    let uri = "file:///review_sig.slime";
    let src = concat!(
        "fn take3(a: str, b: i32, c: i32) -> i32 { b + c }\n",
        "fn g(x: i32, y: i32) -> i32 { x + y }\n",
        "fn caller() -> i32 {\n",
        "    let p1 = take3(\"a, b\", g(1, 2), 3)\n",
        "    let p2 = take3(r#\"a, \"x, y\"\"#, 2, 3)\n",
        "    p1 + p2\n",
        "}\n",
    );
    let mut srv = init_server(None);
    did_open(&mut srv, uri, 1, src);

    let off1 = src.find("3)").expect("arg 2 of first call");
    let r1 = req(&mut srv, 1, "textDocument/signatureHelp", &pos_params(uri, src, off1));
    assert_eq!(
        r1.get("result").and_then(|v| v.get("activeParameter")).and_then(JsonValue::as_u64),
        Some(2),
        "wrong activeParameter with normal string + nested call: {r1:?}"
    );

    let off2 = src.find("2, 3)").expect("arg 1 of raw string call");
    let r2 = req(&mut srv, 2, "textDocument/signatureHelp", &pos_params(uri, src, off2));
    assert_eq!(
        r2.get("result").and_then(|v| v.get("activeParameter")).and_then(JsonValue::as_u64),
        Some(1),
        "wrong activeParameter after raw string containing comma: {r2:?}"
    );
}

#[test]
fn legal_next_calls_does_not_block_pure_user_fn_sharing_builtin_name() {
    let uri = "file:///review_legal_next.slime";
    let src = concat!(
        "fn read() -> i32 { 42 }\n",
        "fn pure_caller() -> i32 {\n",
        "    read()\n",
        "}\n",
    );
    let mut srv = init_server(None);
    did_open(&mut srv, uri, 1, src);
    let off = src.find("read()").expect("call inside pure_caller");
    let res = req(&mut srv, 1, "slime/legalNextCalls", &pos_params(uri, src, off));
    let calls = res
        .get("result")
        .and_then(|r| r.get("calls"))
        .and_then(JsonValue::as_array)
        .expect("calls array");
    let read_entry = calls
        .iter()
        .find(|c| c.get("label").and_then(JsonValue::as_str) == Some("read"))
        .expect("user fn `read` in legal next calls");
    assert_eq!(
        read_entry.get("callable_now").and_then(as_bool),
        Some(true),
        "pure user fn `read()` was falsely blocked as requiring a capability: {read_entry:?}"
    );
}

#[test]
fn code_action_only_refactor_is_empty_and_verify_fix_checks_new_errors() {
    let uri = "file:///review_actions.slime";
    let src = "fn f(a: i32, b: i64) -> i32 { a + b }\n";
    let mut srv = init_server(None);
    did_open(&mut srv, uri, 1, src);
    let r = req(
        &mut srv,
        1,
        "textDocument/codeAction",
        &format!(r#"{{"textDocument":{{"uri":"{uri}"}},"range":{{"start":{{"line":0,"character":0}},"end":{{"line":0,"character":37}}}},"context":{{"diagnostics":[],"only":["refactor"]}}}}"#),
    );
    assert_eq!(
        r.get("result").and_then(JsonValue::as_array).map(<[JsonValue]>::len),
        Some(0),
        "unexpected refactor actions: {r:?}"
    );

    // verify_fix_compiles doc promises not to introduce new unrelated error codes:
    // Create a file with 2 E0211 errors and test a bogus edit replacing both with syntax garbage `@@@` (1 E0001 error!).
    let mut db = slime_db::SlimeDb::new();
    let bad = "fn f() -> i32 { missing_one + missing_two }\n";
    let rep = db.set_file("two_errs.slime", bad);
    let s = bad.find("missing_one").expect("start");
    let e = bad.find("missing_two").expect("end") + "missing_two".len();
    let bogus = slime_diagnostics::Suggestion::safe("corrupt", Span::new(rep.file, s as u32, e as u32), "\"oops\"");
    assert!(
        !db.verify_fix_compiles(rep.file, &bogus),
        "verify_fix_compiles accepted a corrupting edit that replaced 2 E0211 errors with a brand-new lexer/syntax error"
    );
}

#[test]
fn cross_pkg_did_change_did_close_and_workspace_symbol_stay_consistent() {
    let root = temp_dir("slime_t06_xpkg_lsp");
    let lib_dir = root.join("lib");
    let app_dir = root.join("app");
    fs::create_dir_all(lib_dir.join("src")).expect("unwrap");
    fs::create_dir_all(app_dir.join("src")).expect("unwrap");
    fs::write(lib_dir.join("slime.toml"), "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n").expect("unwrap");
    let lib_ok = "pub fn scale_val(x: i32) -> i32 { x * 2 }\n";
    let lib_bad = "pub fn scale_val(x: str) -> i32 { 0 }\n";
    let lib_file = lib_dir.join("src/lib.slime");
    fs::write(&lib_file, lib_ok).expect("unwrap");
    fs::write(
        app_dir.join("slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\nlib = { path = \"../lib\" }\n",
    )
    .expect("unwrap");
    let app_src = "use lib.scale_val\npub fn main() -> i32 { scale_val(21) }\n";
    let app_file = app_dir.join("src/main.slime");
    fs::write(&app_file, app_src).expect("unwrap");

    let mut srv = init_server(Some(&app_dir));
    let lib_uri = file_uri(&lib_file);
    let app_uri = file_uri(&app_file);
    did_open(&mut srv, &lib_uri, 1, lib_ok);
    did_open(&mut srv, &app_uri, 1, app_src);

    let ws = req(&mut srv, 1, "workspace/symbol", r#"{"query":"scale_val"}"#);
    let syms = ws.get("result").and_then(JsonValue::as_array).expect("symbols");
    assert!(syms.iter().any(|s| {
        s.get("name").and_then(JsonValue::as_str) == Some("scale_val")
            && s.get("location").and_then(|l| l.get("uri")).and_then(JsonValue::as_str) == Some(lib_uri.as_str())
    }), "missing lib scale_val in workspace/symbol: {ws:?}");

    // Break lib signature -> app must receive republished error diagnostic.
    let updates = did_change_full(&mut srv, &lib_uri, 2, lib_bad);
    let app_diag = updates
        .iter()
        .find(|n| n.get("params").and_then(|p| p.get("uri")).and_then(JsonValue::as_str) == Some(app_uri.as_str()))
        .expect("app diagnostics republished on lib change");
    let app_diags = app_diag.get("params").and_then(|p| p.get("diagnostics")).and_then(JsonValue::as_array).expect("unwrap");
    assert!(!app_diags.is_empty(), "expected type error in app after breaking lib signature");

    // Closing lib reverts overlay -> app errors clear.
    let revert = did_close(&mut srv, &lib_uri);
    let app_reverted = revert
        .iter()
        .find(|n| n.get("params").and_then(|p| p.get("uri")).and_then(JsonValue::as_str) == Some(app_uri.as_str()))
        .expect("app diagnostics republished on lib close");
    let reverted_diags = app_reverted.get("params").and_then(|p| p.get("diagnostics")).and_then(JsonValue::as_array).expect("unwrap");
    assert!(reverted_diags.is_empty(), "expected app diagnostics cleared after lib didClose: {reverted_diags:?}");

    // Ensure slime/diagnosticsGrouped matches valid JSON shape cleanly.
    let grp = req(&mut srv, 2, "slime/diagnosticsGrouped", &format!(r#"{{"textDocument":{{"uri":{}}}}}"#, json_str(&app_uri)));
    let grp_json = grp.get("result").expect("grouped result");
    assert_eq!(grp_json.get("schema_version").and_then(JsonValue::as_u64), Some(2));
    assert_eq!(grp_json.get("ok").and_then(as_bool), Some(true));
    let _ = parse_json(&grp_json.to_json_string()).expect("valid json");

    let _ = fs::remove_dir_all(&root);
}
