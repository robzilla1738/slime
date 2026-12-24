//! Out-of-order and malformed incremental text document notifications.

use slime_lsp::{json::JsonValue, LspServer};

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
