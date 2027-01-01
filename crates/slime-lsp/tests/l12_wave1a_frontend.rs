//! Focused L12 check verifying loose LSP buffers default to Edition 0.5.

use std::io::Cursor;

use slime_lsp::json::{obj, parse_json, JsonValue};
use slime_lsp::transport::{read_message, write_message};
use slime_lsp::LspServer;

fn frame(val: &JsonValue) -> Vec<u8> {
    let mut buf = Vec::new();
    write_message(&mut buf, &val.to_json_string()).expect("frame LSP message");
    buf
}

fn read_all(bytes: &[u8]) -> Vec<JsonValue> {
    let mut cur = Cursor::new(bytes);
    let mut out = Vec::new();
    while let Some(raw) = read_message(&mut cur).expect("read LSP frame") {
        out.push(parse_json(&raw).expect("parse LSP JSON"));
    }
    out
}

#[test]
fn loose_lsp_buffer_defaults_to_edition_v05() {
    let good_uri = "file:///tmp/slime_loose_v05_good.slime";
    let bad_uri = "file:///tmp/slime_loose_v05_bad.slime";
    let mut inbound = Vec::new();
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("id", JsonValue::Number(1.0)),
        ("method", JsonValue::String("initialize".into())),
        ("params", obj([])),
    ])));
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("method", JsonValue::String("initialized".into())),
        ("params", obj([])),
    ])));
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("method", JsonValue::String("textDocument/didOpen".into())),
        (
            "params",
            obj([(
                "textDocument",
                obj([
                    ("uri", JsonValue::String(good_uri.into())),
                    ("languageId", JsonValue::String("slime".into())),
                    ("version", JsonValue::Number(1.0)),
                    (
                        "text",
                        JsonValue::String("pub fn greet(name: str) -> bool { \"hi {name}\" == \"hi x\" }\n".into()),
                    ),
                ]),
            )]),
        ),
    ])));
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("method", JsonValue::String("textDocument/didOpen".into())),
        (
            "params",
            obj([(
                "textDocument",
                obj([
                    ("uri", JsonValue::String(bad_uri.into())),
                    ("languageId", JsonValue::String("slime".into())),
                    ("version", JsonValue::Number(1.0)),
                    (
                        "text",
                        JsonValue::String("pub fn broken() -> bool { \"hi {missing}\" == \"hi x\" }\n".into()),
                    ),
                ]),
            )]),
        ),
    ])));
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("id", JsonValue::Number(2.0)),
        ("method", JsonValue::String("shutdown".into())),
        ("params", obj([])),
    ])));

    let mut outbound = Vec::new();
    let mut server = LspServer::new();
    let mut reader = Cursor::new(inbound);
    server.serve(&mut reader, &mut outbound).expect("serve LSP session");
    let msgs = read_all(&outbound);

    let diags_for = |uri: &str| {
        msgs.iter()
            .find(|m| {
                m.get("method").and_then(JsonValue::as_str) == Some("textDocument/publishDiagnostics")
                    && m.get("params")
                        .and_then(|p| p.get("uri"))
                        .and_then(JsonValue::as_str)
                        == Some(uri)
            })
            .and_then(|m| m.get("params")?.get("diagnostics")?.as_array())
            .map(<[JsonValue]>::to_vec)
            .unwrap_or_default()
    };

    let good = diags_for(good_uri);
    assert!(good.is_empty(), "valid 0.5 interpolation must have 0 diagnostics: {good:?}");
    let bad = diags_for(bad_uri);
    assert!(
        !bad.is_empty(),
        "unresolved 0.5 interpolation must fail under default Edition::V05: {msgs:?}"
    );
}
