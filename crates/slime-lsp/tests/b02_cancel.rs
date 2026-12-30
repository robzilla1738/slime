#![allow(clippy::unwrap_used, missing_docs)]

use slime_lsp::json::JsonValue;
use slime_lsp::LspServer;

fn open_msg(uri: &str, text: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{uri}","languageId":"slime","version":1,"text":"{text}"}}}}}}"#
    )
}

#[test]
fn cancel_request_cancels_matching_id_without_affecting_other_requests() {
    let mut srv = LspServer::new();
    let (init_res, exit) = srv.handle_raw(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
    );
    assert!(!exit);
    assert_eq!(init_res.len(), 1);
    let _ = srv.handle_raw(r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#);
    let uri = "file:///tmp/b02_cancel.slime";
    let _ = srv.handle_raw(&open_msg(uri, "fn answer() -> i32 { 42 }"));

    // Cancel id 42 before it is handled; must return LSP RequestCancelled (-32800).
    let (cancel_out, _) = srv.handle_raw(
        r#"{"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":42}}"#,
    );
    assert!(cancel_out.is_empty(), "notification must not reply: {cancel_out:?}");

    let (hover_42, _) = srv.handle_raw(&format!(
        r#"{{"jsonrpc":"2.0","id":42,"method":"textDocument/hover","params":{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":0,"character":4}}}}}}"#
    ));
    assert_eq!(hover_42.len(), 1);
    let err_code = hover_42[0]
        .get("error")
        .and_then(|e| e.get("code"))
        .and_then(|v| match v {
            JsonValue::Number(n) => Some(*n),
            _ => None,
        });
    assert_eq!(
        err_code,
        Some(-32800.0),
        "expected LSP RequestCancelled (-32800), got {:?}",
        hover_42[0]
    );

    // Passing control: uncancelled id 43 still returns a normal hover response.
    let (hover_43, _) = srv.handle_raw(&format!(
        r#"{{"jsonrpc":"2.0","id":43,"method":"textDocument/hover","params":{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":0,"character":4}}}}}}"#
    ));
    assert_eq!(hover_43.len(), 1);
    assert!(
        hover_43[0].get("error").is_none() && hover_43[0].get("result").is_some(),
        "control failed: {:?}",
        hover_43[0]
    );
}
