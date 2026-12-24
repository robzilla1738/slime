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
