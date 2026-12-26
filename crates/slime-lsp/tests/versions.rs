//! Out-of-order and malformed incremental text document notifications.

use slime_lsp::{json::JsonValue, server::offset_to_lsp_pos, LspServer};

fn notify(server: &mut LspServer, method: &str, params: &str) -> Vec<JsonValue> {
    server
        .handle_raw(&format!(
            r#"{{"jsonrpc":"2.0","method":"textDocument/{method}","params":{params}}}"#
        ))
        .0
}

#[test]
fn diagnostics_follow_the_latest_complete_version() {
    let mut server = LspServer::new();
    server.handle_raw(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
    let open =
        r#"{"textDocument":{"uri":"buffer","version":1,"text":"fn answer() -> i32 { true }"}}"#;
    let out = notify(&mut server, "didOpen", open);
    let params = out[0].get("params").expect("publishDiagnostics");
    assert_eq!(params.get("version"), Some(&JsonValue::Number(1.0)));
    assert_ne!(params.get("diagnostics"), Some(&JsonValue::Array(vec![])));

    let update = r#"{"textDocument":{"uri":"buffer","version":3},"contentChanges":[
        {"text":"//😀\nfn answer() -> i32 { 7 }"},
        {"range":{"start":{"line":0,"character":4},"end":{"line":0,"character":4}},"text":"!"}
    ]}"#;
    let out = notify(&mut server, "didChange", update);
    let params = out[0].get("params").expect("publishDiagnostics");
    assert_eq!(params.get("version"), Some(&JsonValue::Number(3.0)));
    assert_eq!(params.get("diagnostics"), Some(&JsonValue::Array(vec![])));

    for version in ["2", "3", "4.5", "null"] {
        let stale = format!(
            r#"{{"textDocument":{{"uri":"buffer","version":{version}}},"contentChanges":[{{"text":"broken"}}]}}"#
        );
        assert!(notify(&mut server, "didChange", &stale).is_empty());
    }
    notify(
        &mut server,
        "didSave",
        r#"{"textDocument":{"uri":"buffer"},"text":"broken"}"#,
    );
    let next = update
        .replace("version\":3", "version\":4")
        .replace(" 7 ", " 8 ");
    let malformed = next.replace("character\":4", "character\":3");
    assert!(notify(&mut server, "didChange", &malformed).is_empty());
    let fid = server.db().file_id("buffer").expect("open file");
    assert_eq!(
        server.db().source(fid),
        Some("//😀!\nfn answer() -> i32 { 7 }")
    );
    assert_eq!(server.db().stats().0, 2);
    assert_eq!(notify(&mut server, "didChange", &next).len(), 1);
    assert_eq!(
        server.db().source(fid),
        Some("//😀!\nfn answer() -> i32 { 8 }")
    );
    notify(
        &mut server,
        "didClose",
        r#"{"textDocument":{"uri":"buffer"}}"#,
    );
    assert!(notify(&mut server, "didChange", &next).is_empty());
    assert!(server.db().file_id("buffer").is_none());
    assert_eq!(notify(&mut server, "didOpen", open).len(), 1);
}

fn open(server: &mut LspServer, version: i32, text: &str) -> Vec<JsonValue> {
    let text = JsonValue::String(text.to_owned()).to_json_string();
    notify(
        server,
        "didOpen",
        &format!(r#"{{"textDocument":{{"uri":"buffer","version":{version},"text":{text}}}}}"#),
    )
}

fn replace(server: &mut LspServer, version: i32, text: &str) -> Vec<JsonValue> {
    let text = JsonValue::String(text.to_owned()).to_json_string();
    notify(
        server,
        "didChange",
        &format!(
            r#"{{"textDocument":{{"uri":"buffer","version":{version}}},"contentChanges":[{{"text":{text}}}]}}"#
        ),
    )
}

fn query(server: &mut LspServer, method: &str, source: &str, needle: &str) -> Vec<JsonValue> {
    let offset = source.rfind(needle).expect("query text exists");
    let (line, col) = offset_to_lsp_pos(source, offset);
    let params = format!(
        r#"{{"textDocument":{{"uri":"buffer"}},"position":{{"line":{line},"character":{col}}}}}"#
    );
    server
        .handle_raw(&format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"textDocument/{method}","params":{params}}}"#
        ))
        .0
}

#[test]
fn overlapping_versions_keep_lsp_results_equal_to_clean_server() {
    let mut active = LspServer::new();
    active.handle_raw(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
    let sources = [
        (
            1,
            "fn helper(x: i32) -> i32 { x + 1 }\nfn entry() -> i32 { helper(2) }\n",
        ),
        (
            3,
            "fn helper(x: i32) -> i32 { x + 2 }\nfn entry() -> i32 { helper(2) }\n",
        ),
        (
            5,
            "// 🍃 edited\nfn helper(x: i32) -> i32 { x + 2 }\nfn entry() -> i32 { helper(2) }\n",
        ),
        (
            7,
            "// 🍃 edited\nfn helper(x: i32) -> i32 { true }\nfn entry() -> i32 { helper(2) }\n",
        ),
        (
            9,
            "// 🍃 repaired\nfn helper(x: i32) -> i32 { x + 3 }\nfn entry() -> i32 { helper(2) }\n",
        ),
    ];
    for (index, &(version, source)) in sources.iter().enumerate() {
        let published = if index == 0 {
            open(&mut active, version, source)
        } else {
            replace(&mut active, version, source)
        };
        let mut clean = LspServer::new();
        clean.handle_raw(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
        assert_eq!(
            published,
            open(&mut clean, version, source),
            "diagnostics at version {version}"
        );
        for method in ["hover", "definition", "references"] {
            assert_eq!(
                query(&mut active, method, source, "helper(2)"),
                query(&mut clean, method, source, "helper(2)"),
                "{method} at version {version}"
            );
        }
        if index > 0 {
            let stale = replace(&mut active, version - 1, "fn helper() -> i32 { false }");
            assert!(stale.is_empty(), "stale diagnostic publication");
            let id = active.db().file_id("buffer").expect("open buffer");
            assert_eq!(
                active.db().source(id),
                Some(source),
                "stale buffer replaced current text"
            );
            assert_eq!(
                query(&mut active, "definition", source, "helper(2)"),
                query(&mut clean, "definition", source, "helper(2)")
            );
        }
    }
}

#[test]
fn full_text_saves_preserve_large_unicode_buffers_and_latest_diagnostics() {
    let mut server = LspServer::new();
    server.handle_raw(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
    let prefix = "// café 🍵 \"rate\" \\zone\r\n".repeat(100_000);
    let before = format!("{prefix}fn fare() -> i32 {{ 7 }}");
    let save = |server: &mut LspServer, source: &str| {
        let encoded = JsonValue::String(source.to_owned()).to_json_string();
        notify(
            server,
            "didSave",
            &format!(r#"{{"textDocument":{{"uri":"buffer"}},"text":{encoded}}}"#),
        )
    };

    let clean = save(&mut server, &before);
    let fid = server.db().file_id("buffer").expect("saved document");
    assert_eq!(server.db().source(fid), Some(before.as_str()));
    assert_eq!(
        clean[0].get("params").and_then(|p| p.get("diagnostics")),
        Some(&JsonValue::Array(vec![]))
    );

    open(&mut server, 1, &before);
    let edit = r#"{"textDocument":{"uri":"buffer","version":2},"contentChanges":[
        {"range":{"start":{"line":100000,"character":19},"end":{"line":100000,"character":20}},"text":"true"}
    ]}"#;
    let changed = notify(&mut server, "didChange", edit);
    let params = changed[0].get("params").expect("published diagnostics");
    assert_eq!(params.get("version"), Some(&JsonValue::Number(2.0)));
    let diagnostics = params
        .get("diagnostics")
        .and_then(JsonValue::as_array)
        .expect("diagnostics");
    assert_eq!(diagnostics.len(), 1);
    let start = diagnostics[0]
        .get("range")
        .and_then(|r| r.get("start"))
        .expect("error location");
    assert_eq!(
        start.get("line").and_then(JsonValue::as_usize),
        Some(100_000)
    );
    assert_eq!(
        start.get("character").and_then(JsonValue::as_usize),
        Some(19)
    );

    // Delayed save notifications have no version and cannot replace an open overlay.
    let after = format!("{prefix}fn fare() -> i32 {{ true }}");
    assert_eq!(save(&mut server, &before), changed);
    assert_eq!(save(&mut server, &after), changed);
    assert_eq!(server.db().source(fid), Some(after.as_str()));
}

#[test]
fn raw_utf8_runs_stop_at_escapes_and_report_invalid_byte_offsets() {
    use slime_lsp::json::{parse_json, JsonError};
    let valid = r#""é\n茶\uD83D\uDE00ñ\\𐐀\"終""#;
    assert_eq!(
        parse_json(valid).expect("mixed string").as_str(),
        Some("é\n茶😀ñ\\𐐀\"終")
    );
    let prefix = "\"é\\n茶😀";
    let invalid = format!("{prefix}\x01tail\"");
    assert!(
        matches!(parse_json(&invalid), Err(JsonError::UnexpectedToken {pos,..}) if pos == prefix.len())
    );
    for invalid in [
        r#""é\uD800茶""#,
        r#""é\uDC00""#,
        r#""é\u00🍵""#,
        r#""é\q""#,
        r#""é🍵"#,
    ] {
        assert!(parse_json(invalid).is_err(), "{invalid}");
    }
}

#[test]
fn staged_ranges_shift_later_lines_and_roll_back_together() {
    let mut server = LspServer::new();
    server.handle_raw(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
    let original = "//🌿\r\nfn answer() -> i32 { true }\n";
    open(&mut server, 1, original);
    let id = server.db().file_id("buffer").expect("opened");
    let changes = r#"{"textDocument":{"uri":"buffer","version":2},"contentChanges":[
        {"range":{"start":{"line":0,"character":4},"end":{"line":0,"character":4}},"text":"\r\n//more"},
        {"range":{"start":{"line":2,"character":21},"end":{"line":2,"character":25}},"text":"42"}
    ]}"#;
    let malformed = changes.replace(r#""line":2"#, r#""line":9"#);
    assert!(notify(&mut server, "didChange", &malformed).is_empty());
    assert_eq!(server.db().source(id), Some(original));
    let out = notify(&mut server, "didChange", changes);
    let params = out[0].get("params").expect("diagnostics");
    assert_eq!(params.get("version"), Some(&JsonValue::Number(2.0)));
    assert_eq!(params.get("diagnostics"), Some(&JsonValue::Array(vec![])));
    assert_eq!(server.db().source(id), Some("//🌿\r\n//more\r\nfn answer() -> i32 { 42 }\n"));
}
