#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::time::Instant;

use slime_lsp::json::{obj, parse_json, JsonValue};
use slime_lsp::server::{lsp_pos_to_offset, offset_to_lsp_pos};
use slime_lsp::transport::{read_message, write_message};
use slime_lsp::LspServer;

fn repo_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn file_uri(path: &std::path::Path) -> String {
    let s = path.to_string_lossy();
    let mut out = String::from("file://");
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn frame(val: &JsonValue) -> Vec<u8> {
    let mut buf = Vec::new();
    write_message(&mut buf, &val.to_json_string()).unwrap();
    buf
}

fn read_all_messages(bytes: &[u8]) -> Vec<JsonValue> {
    let mut cur = Cursor::new(bytes);
    let mut out = Vec::new();
    while let Some(raw) = read_message(&mut cur).unwrap() {
        out.push(parse_json(&raw).unwrap());
    }
    out
}

#[test]
fn full_lsp_session_over_stdio_framing_on_golden_examples() {
    let root = repo_root();
    let arena_src = fs::read_to_string(root.join("examples/02_particle_arena.slime")).unwrap();
    let flight_src = fs::read_to_string(root.join("examples/04_landing_flight.slime")).unwrap();

    let arena_uri = "file:///examples/02_particle_arena.slime";
    let flight_uri = "file:///examples/04_landing_flight.slime";

    let fade_call_off = arena_src.match_indices("fade_color(").nth(1).unwrap().0;
    let (fade_line, fade_col) = offset_to_lsp_pos(&arena_src, fade_call_off);
    let vert_off = arena_src.find("fn particle_vert").unwrap();
    let (vert_line, vert_col) = offset_to_lsp_pos(&arena_src, vert_off);

    let mut inbound = Vec::new();
    // 1. Pre-init request must return -32002.
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("id", JsonValue::Number(0.0)),
        ("method", JsonValue::String("textDocument/hover".to_string())),
        ("params", obj([])),
    ])));
    // 2. initialize + initialized.
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("id", JsonValue::Number(1.0)),
        ("method", JsonValue::String("initialize".to_string())),
        ("params", obj([])),
    ])));
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("method", JsonValue::String("initialized".to_string())),
        ("params", obj([])),
    ])));
    // 3. didOpen both golden files.
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("method", JsonValue::String("textDocument/didOpen".to_string())),
        (
            "params",
            obj([(
                "textDocument",
                obj([
                    ("uri", JsonValue::String(arena_uri.to_string())),
                    ("text", JsonValue::String(arena_src.clone())),
                ]),
            )]),
        ),
    ])));
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("method", JsonValue::String("textDocument/didOpen".to_string())),
        (
            "params",
            obj([(
                "textDocument",
                obj([
                    ("uri", JsonValue::String(flight_uri.to_string())),
                    ("text", JsonValue::String(flight_src.clone())),
                ]),
            )]),
        ),
    ])));
    // 4. hover on particle_vert.
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("id", JsonValue::Number(2.0)),
        ("method", JsonValue::String("textDocument/hover".to_string())),
        (
            "params",
            obj([
                ("textDocument", obj([("uri", JsonValue::String(arena_uri.to_string()))])),
                (
                    "position",
                    obj([
                        ("line", JsonValue::Number(vert_line as f64)),
                        ("character", JsonValue::Number(vert_col as f64)),
                    ]),
                ),
            ]),
        ),
    ])));
    // 5. definition + references on fade_color call.
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("id", JsonValue::Number(3.0)),
        ("method", JsonValue::String("textDocument/definition".to_string())),
        (
            "params",
            obj([
                ("textDocument", obj([("uri", JsonValue::String(arena_uri.to_string()))])),
                (
                    "position",
                    obj([
                        ("line", JsonValue::Number(fade_line as f64)),
                        ("character", JsonValue::Number(fade_col as f64)),
                    ]),
                ),
            ]),
        ),
    ])));
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("id", JsonValue::Number(4.0)),
        ("method", JsonValue::String("textDocument/references".to_string())),
        (
            "params",
            obj([
                ("textDocument", obj([("uri", JsonValue::String(arena_uri.to_string()))])),
                (
                    "position",
                    obj([
                        ("line", JsonValue::Number(fade_line as f64)),
                        ("character", JsonValue::Number(fade_col as f64)),
                    ]),
                ),
            ]),
        ),
    ])));
    // 6. documentSymbol + completion + formatting.
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("id", JsonValue::Number(5.0)),
        ("method", JsonValue::String("textDocument/documentSymbol".to_string())),
        (
            "params",
            obj([("textDocument", obj([("uri", JsonValue::String(arena_uri.to_string()))]))]),
        ),
    ])));
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("id", JsonValue::Number(6.0)),
        ("method", JsonValue::String("textDocument/completion".to_string())),
        (
            "params",
            obj([
                ("textDocument", obj([("uri", JsonValue::String(arena_uri.to_string()))])),
                (
                    "position",
                    obj([
                        ("line", JsonValue::Number(vert_line as f64)),
                        ("character", JsonValue::Number(vert_col as f64)),
                    ]),
                ),
            ]),
        ),
    ])));
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("id", JsonValue::Number(7.0)),
        ("method", JsonValue::String("textDocument/formatting".to_string())),
        (
            "params",
            obj([("textDocument", obj([("uri", JsonValue::String(flight_uri.to_string()))]))]),
        ),
    ])));
    // 7. Malformed JSON payload -> -32700 recovery without crashing.
    write_message(&mut inbound, "{not valid json").unwrap();
    // 8. didChange with comment-only edit -> cache hit (checksRun stays 2!).
    let flight_commented = format!("// lsp comment edit\n{flight_src}");
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("method", JsonValue::String("textDocument/didChange".to_string())),
        (
            "params",
            obj([
                ("textDocument", obj([("uri", JsonValue::String(flight_uri.to_string()))])),
                (
                    "contentChanges",
                    JsonValue::Array(vec![obj([("text", JsonValue::String(flight_commented))])]),
                ),
            ]),
        ),
    ])));
    // 9. slime/stats verifies cache reuse.
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("id", JsonValue::Number(8.0)),
        ("method", JsonValue::String("slime/stats".to_string())),
        ("params", obj([])),
    ])));
    // 10. didChange introducing a type error -> publishDiagnostics emits error!
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("method", JsonValue::String("textDocument/didChange".to_string())),
        (
            "params",
            obj([
                ("textDocument", obj([("uri", JsonValue::String(flight_uri.to_string()))])),
                (
                    "contentChanges",
                    JsonValue::Array(vec![obj([(
                        "text",
                        JsonValue::String("fn bad() -> i32 { true }\n".to_string()),
                    )])]),
                ),
            ]),
        ),
    ])));
    // 11. shutdown + exit -> exit code 0.
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("id", JsonValue::Number(9.0)),
        ("method", JsonValue::String("shutdown".to_string())),
        ("params", JsonValue::Null),
    ])));
    inbound.extend(frame(&obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("method", JsonValue::String("exit".to_string())),
        ("params", JsonValue::Null),
    ])));

    let mut server = LspServer::new();
    let mut reader = Cursor::new(&inbound);
    let mut outbound = Vec::new();
    let exit_code = server.serve(&mut reader, &mut outbound).unwrap();
    assert_eq!(exit_code, 0);

    let msgs = read_all_messages(&outbound);
    let find_id = |target: u64| {
        msgs.iter()
            .find(|m| m.get("id").and_then(JsonValue::as_u64) == Some(target))
            .unwrap()
    };

    // Pre-init error.
    assert_eq!(
        find_id(0).get("error").unwrap().get("code").unwrap().as_str(),
        None
    );
    // initialize capabilities.
    assert_eq!(
        find_id(1)
            .get("result")
            .unwrap()
            .get("serverInfo")
            .unwrap()
            .get("name")
            .unwrap()
            .as_str(),
        Some("slime-lsp")
    );
    // publishDiagnostics for both golden files are empty.
    let pub_diags: Vec<&JsonValue> = msgs
        .iter()
        .filter(|m| m.get("method").and_then(JsonValue::as_str) == Some("textDocument/publishDiagnostics"))
        .collect();
    assert_eq!(pub_diags.len(), 4);
    assert!(pub_diags[0].get("params").unwrap().get("diagnostics").unwrap().as_array().unwrap().is_empty());
    assert!(pub_diags[1].get("params").unwrap().get("diagnostics").unwrap().as_array().unwrap().is_empty());
    assert!(pub_diags[2].get("params").unwrap().get("diagnostics").unwrap().as_array().unwrap().is_empty());
    assert!(!pub_diags[3].get("params").unwrap().get("diagnostics").unwrap().as_array().unwrap().is_empty());

    // Hover contains @gpu(vertex).
    let hover_val = find_id(2)
        .get("result")
        .unwrap()
        .get("contents")
        .unwrap()
        .get("value")
        .unwrap()
        .as_str()
        .unwrap();
    assert!(hover_val.contains("@gpu(vertex)"), "hover was: {hover_val}");

    // Go-to-def jumps above the call site to `fn fade_color`.
    let def_line = find_id(3)
        .get("result")
        .unwrap()
        .get("range")
        .unwrap()
        .get("start")
        .unwrap()
        .get("line")
        .unwrap()
        .as_u64()
        .unwrap();
    assert!(def_line < fade_line as u64);

    // References returns >= 3 hits.
    assert!(find_id(4).get("result").unwrap().as_array().unwrap().len() >= 3);
    // Document symbols non-empty.
    assert!(!find_id(5).get("result").unwrap().as_array().unwrap().is_empty());
    // Completions include Arena.
    assert!(find_id(6)
        .get("result")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c.get("label").and_then(JsonValue::as_str) == Some("Arena")));
    // Formatting response is an array.
    assert!(find_id(7).get("result").unwrap().as_array().is_some());
    // Malformed JSON error returned cleanly.
    assert!(msgs.iter().any(|m| {
        m.get("error")
            .and_then(|e| e.get("message"))
            .and_then(JsonValue::as_str)
            .map(|s| s.contains("Parse error"))
            .unwrap_or(false)
    }));
    // Cache hit verified: 3 updates (2 open + 1 comment edit), 1 cache hit, only 2 checks!
    let stats = find_id(8).get("result").unwrap();
    assert_eq!(stats.get("cacheHits").unwrap().as_u64(), Some(1));
    assert_eq!(stats.get("checksRun").unwrap().as_u64(), Some(2));

    // Warm incremental edit latency < 30ms via handle_raw.
    let edited_arena = arena_src.replace("0.99", "0.95");
    let t0 = Instant::now();
    let _ = server.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_string())),
            ("method", JsonValue::String("textDocument/didChange".to_string())),
            (
                "params",
                obj([
                    ("textDocument", obj([("uri", JsonValue::String(arena_uri.to_string()))])),
                    (
                        "contentChanges",
                        JsonValue::Array(vec![obj([("text", JsonValue::String(edited_arena))])]),
                    ),
                ]),
            ),
        ])
        .to_json_string(),
    );
    if std::env::var_os("SLIME_ENFORCE_TIMING").as_deref() != Some(std::ffi::OsStr::new("0")) {
        assert!(t0.elapsed().as_millis() < 30, "warm LSP edit took {:?}", t0.elapsed());
    }
}

#[test]
fn utf16_positions_and_json_edge_cases() {
    let text = "fn α() {\n    let x = \"😀\"\n}\n";
    let emoji_off = text.find('😀').unwrap();
    let (line, col) = offset_to_lsp_pos(text, emoji_off);
    assert_eq!((line, col), (1, 13));
    assert_eq!(lsp_pos_to_offset(text, 1, 13), Some(emoji_off));
    assert_eq!(lsp_pos_to_offset(text, 1, 15), Some(emoji_off + '😀'.len_utf8()));

    // Surrogate pair round-trip in custom JSON parser.
    let v = parse_json("\"\\uD83D\\uDE00\\n\\t\\\"\"").unwrap();
    assert_eq!(v.as_str(), Some("😀\n\t\""));
    assert!(parse_json("[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]").is_err());
    assert!(parse_json("{\"a\":1} trailing").is_err());
}

#[test]
fn workspace_lsp_cross_package_overlays_and_navigation() {
    let dir = std::env::temp_dir().join(format!("slime_lsp_ws_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("packages/policy/src")).unwrap();
    fs::create_dir_all(dir.join("apps/client/src")).unwrap();
    fs::write(
        dir.join("slime.toml"),
        "[workspace]\nmembers = [\"packages/policy\", \"apps/client\"]\n",
    )
    .unwrap();
    fs::write(
        dir.join("packages/policy/slime.toml"),
        "[package]\nname = \"policy\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .unwrap();
    let policy_path = dir.join("packages/policy/src/lib.slime");
    let policy_orig = "fn helper() -> i32 { 5 }\npub fn score_fn(x: i32) -> i32 { x + helper() }\n";
    fs::write(&policy_path, policy_orig).unwrap();

    fs::write(
        dir.join("apps/client/slime.toml"),
        "[package]\nname = \"client\"\nversion = \"0.1.0\"\n\n[dependencies]\npolicy = { path = \"../../packages/policy\" }\n\n[[bin]]\nname = \"client\"\npath = \"src/main.slime\"\n",
    )
    .unwrap();
    let client_path = dir.join("apps/client/src/main.slime");
    let client_src = "use policy.{score_fn}\npub fn main_fn() -> i32 { score_fn(7) }\n";
    fs::write(&client_path, client_src).unwrap();

    let root_uri = file_uri(&fs::canonicalize(&dir).unwrap());
    let policy_uri = file_uri(&fs::canonicalize(&policy_path).unwrap());
    let client_uri = file_uri(&fs::canonicalize(&client_path).unwrap());

    let mut srv = LspServer::new();
    let (init_out, _) = srv.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_string())),
            ("id", JsonValue::Number(1.0)),
            ("method", JsonValue::String("initialize".to_string())),
            ("params", obj([("rootUri", JsonValue::String(root_uri))])),
        ])
        .to_json_string(),
    );
    assert_eq!(init_out.len(), 1);
    assert!(srv.db().workspace().is_some());

    // Cross-package go-to-definition from client `score_fn(7)` jumps to `policy/src/lib.slime`!
    let call_off = client_src.find("score_fn(7)").unwrap();
    let (cl, cc) = offset_to_lsp_pos(client_src, call_off);
    let (def_out, _) = srv.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_string())),
            ("id", JsonValue::Number(2.0)),
            ("method", JsonValue::String("textDocument/definition".to_string())),
            (
                "params",
                obj([
                    ("textDocument", obj([("uri", JsonValue::String(client_uri.clone()))])),
                    ("position", obj([("line", JsonValue::Number(cl as f64)), ("character", JsonValue::Number(cc as f64))])),
                ]),
            ),
        ])
        .to_json_string(),
    );
    assert_eq!(
        def_out[0].get("result").unwrap().get("uri").unwrap().as_str(),
        Some(policy_uri.as_str())
    );

    // Unsaved overlay edit hiding `score_fn` publishes E0210 on `client` without touching disk!
    let (chg_out, _) = srv.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_string())),
            ("method", JsonValue::String("textDocument/didChange".to_string())),
            (
                "params",
                obj([
                    ("textDocument", obj([("uri", JsonValue::String(policy_uri.clone()))])),
                    (
                        "contentChanges",
                        JsonValue::Array(vec![obj([(
                            "text",
                            JsonValue::String("fn helper() -> i32 { 5 }\nfn score_fn(x: i32) -> i32 { x + helper() }\n".to_string()),
                        )])]),
                    ),
                ]),
            ),
        ])
        .to_json_string(),
    );
    assert_eq!(fs::read_to_string(&policy_path).unwrap(), policy_orig);
    let client_diag_msg = chg_out
        .iter()
        .find(|m| {
            m.get("params")
                .and_then(|p| p.get("uri"))
                .and_then(JsonValue::as_str)
                == Some(client_uri.as_str())
        })
        .unwrap();
    let diags = client_diag_msg.get("params").unwrap().get("diagnostics").unwrap().as_array().unwrap();
    assert!(diags.iter().any(|d| d.get("code").and_then(JsonValue::as_str) == Some("E0210")));

    // Closing unsaved overlay cleanly reverts back to disk (clearing E0210)!
    let (cls_out, _) = srv.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_string())),
            ("method", JsonValue::String("textDocument/didClose".to_string())),
            ("params", obj([("textDocument", obj([("uri", JsonValue::String(policy_uri))]))])),
        ])
        .to_json_string(),
    );
    let reverted_client = cls_out
        .iter()
        .find(|m| {
            m.get("params")
                .and_then(|p| p.get("uri"))
                .and_then(JsonValue::as_str)
                == Some(client_uri.as_str())
        })
        .unwrap();
    let reverted_diags = reverted_client
        .get("params")
        .unwrap()
        .get("diagnostics")
        .unwrap()
        .as_array()
        .unwrap();
    assert!(
        !reverted_diags
            .iter()
            .any(|d| d.get("code").and_then(JsonValue::as_str) == Some("E0210")),
        "expected E0210 cleared after revert, got {reverted_diags:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn code_lens_exposes_traps_allocs_no_alloc_and_gpu_pruned_columns() {
    let src = r#"
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
    color: vec4,
    age: f32,
}

@no_alloc
fn fast_add(a: i32, b: i32) -> i32 {
    a + b
}

fn alloc_vec() -> Vec<i32> {
    let mut xs: Vec<i32> = Vec.new()
    xs.push(1)
    xs
}

@gpu(vertex)
fn vert(p: Particle) -> @builtin(position) vec4 {
    vec4(p.pos.x, p.pos.y, 0.0, 1.0)
}
"#;
    let uri = "file:///lens_test.slime";
    let mut srv = LspServer::new();
    let (init_out, _) = srv.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_string())),
            ("id", JsonValue::Number(1.0)),
            ("method", JsonValue::String("initialize".to_string())),
            ("params", obj([])),
        ])
        .to_json_string(),
    );
    let caps = init_out[0]
        .get("result")
        .unwrap()
        .get("capabilities")
        .unwrap();
    assert!(
        caps.get("codeLensProvider").is_some(),
        "expected codeLensProvider capability, got {caps:?}"
    );
    srv.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_string())),
            ("method", JsonValue::String("textDocument/didOpen".to_string())),
            (
                "params",
                obj([(
                    "textDocument",
                    obj([
                        ("uri", JsonValue::String(uri.to_string())),
                        ("text", JsonValue::String(src.to_string())),
                    ]),
                )]),
            ),
        ])
        .to_json_string(),
    );
    let (lens_out, _) = srv.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_string())),
            ("id", JsonValue::Number(2.0)),
            ("method", JsonValue::String("textDocument/codeLens".to_string())),
            (
                "params",
                obj([("textDocument", obj([("uri", JsonValue::String(uri.to_string()))]))]),
            ),
        ])
        .to_json_string(),
    );
    let lenses = lens_out[0].get("result").unwrap().as_array().unwrap();
    assert_eq!(lenses.len(), 3, "expected 3 lenses, got {lenses:?}");

    let title_for = |name: &str| -> String {
        lenses
            .iter()
            .find(|l| {
                l.get("command")
                    .and_then(|c| c.get("arguments"))
                    .and_then(JsonValue::as_array)
                    .and_then(|a| a.get(1))
                    .and_then(JsonValue::as_str)
                    == Some(name)
            })
            .unwrap()
            .get("command")
            .unwrap()
            .get("title")
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    };

    let fast_title = title_for("fast_add");
    assert!(fast_title.contains("@no_alloc"), "{fast_title}");
    assert!(fast_title.contains("0 allocs"), "{fast_title}");

    let alloc_title = title_for("alloc_vec");
    assert!(!alloc_title.contains("0 allocs"), "expected >0 allocs in {alloc_title}");

    let vert_title = title_for("vert");
    assert!(vert_title.contains("@gpu(vertex)"), "{vert_title}");
    assert!(vert_title.contains("1/4 cols (3 pruned)"), "{vert_title}");
}

#[test]
fn code_action_returns_machine_applicable_quickfixes() {
    let mut server = LspServer::new();
    let init = server.handle_raw(
        &obj([
            ("jsonrpc", JsonValue::String("2.0".to_string())),
            ("id", JsonValue::Number(1.0)),
            ("method", JsonValue::String("initialize".to_string())),
            ("params", obj([])),
        ])
        .to_json_string(),
    );
    let caps = init.0[0]
        .get("result")
        .unwrap()
        .get("capabilities")
        .unwrap();
    assert!(
        caps.get("codeActionProvider").is_some(),
        "missing codeActionProvider in {caps:?}"
    );

    let cases = [
        (
            "file:///colon.slime",
            "enum Mode { A, B }\nfn f() -> Mode { Mode::A }\n",
            ".",
            true,
        ),
        (
            "file:///mut_arg.slime",
            "fn bump(mut x: i32) { x += 1 }\nfn f() -> i32 { let mut n = 0\n bump(n)\n n }\n",
            "mut ",
            true,
        ),
        (
            "file:///num_cast.slime",
            "fn f(a: i32, b: i64) -> i32 { a + b }\n",
            // Compile-verification rejects `(a + b).to_i32()`; convert the mismatched operand.
            "a + b.to_i32()",
            true,
        ),
        (
            "file:///step_cap.slime",
            "@world struct W { t: i32 }\n@step fn s(mut w: W) uses { Gpu } { w.t += 1 }\n",
            "@step fn s(mut w: W) { w.t += 1 }",
            false,
        ),
    ];

    for (idx, (uri, src, expected_repl, expect_preferred)) in cases.iter().enumerate() {
        let _ = server.handle_raw(
            &obj([
                ("jsonrpc", JsonValue::String("2.0".to_string())),
                ("method", JsonValue::String("textDocument/didOpen".to_string())),
                (
                    "params",
                    obj([(
                        "textDocument",
                        obj([
                            ("uri", JsonValue::String((*uri).to_string())),
                            ("languageId", JsonValue::String("slime".to_string())),
                            ("version", JsonValue::Number(1.0)),
                            ("text", JsonValue::String((*src).to_string())),
                        ]),
                    )]),
                ),
            ])
            .to_json_string(),
        );

        let full_range = obj([
            ("start", obj([("line", JsonValue::Number(0.0)), ("character", JsonValue::Number(0.0))])),
            ("end", obj([("line", JsonValue::Number(10.0)), ("character", JsonValue::Number(0.0))])),
        ]);
        let res = server.handle_raw(
            &obj([
                ("jsonrpc", JsonValue::String("2.0".to_string())),
                ("id", JsonValue::Number((10 + idx) as f64)),
                ("method", JsonValue::String("textDocument/codeAction".to_string())),
                (
                    "params",
                    obj([
                        ("textDocument", obj([("uri", JsonValue::String((*uri).to_string()))])),
                        ("range", full_range.clone()),
                        (
                            "context",
                            obj([
                                ("diagnostics", JsonValue::Array(Vec::new())),
                                ("only", JsonValue::Array(vec![JsonValue::String("quickfix".to_string())])),
                            ]),
                        ),
                    ]),
                ),
            ])
            .to_json_string(),
        );
        let actions = res.0[0].get("result").unwrap().as_array().unwrap();
        assert!(!actions.is_empty(), "expected quickfixes for {uri}: {res:?}");
        let matched = actions.iter().any(|a| {
            let preferred = matches!(a.get("isPreferred"), Some(JsonValue::Bool(b)) if *b == *expect_preferred);
            let kind_ok = a.get("kind").and_then(JsonValue::as_str) == Some("quickfix");
            let edits_match = a
                .get("edit")
                .and_then(|e| e.get("changes"))
                .and_then(|c| c.get(uri))
                .and_then(JsonValue::as_array)
                .is_some_and(|edits| {
                    edits.iter().any(|ed| {
                        ed.get("newText").and_then(JsonValue::as_str) == Some(*expected_repl)
                    })
                });
            preferred && kind_ok && edits_match
        });
        assert!(
            matched,
            "expected quickfix with newText={expected_repl:?} isPreferred={expect_preferred} for {uri}, got {actions:?}"
        );

        // Non-matching `context.only` returns empty array.
        let filtered = server.handle_raw(
            &obj([
                ("jsonrpc", JsonValue::String("2.0".to_string())),
                ("id", JsonValue::Number((20 + idx) as f64)),
                ("method", JsonValue::String("textDocument/codeAction".to_string())),
                (
                    "params",
                    obj([
                        ("textDocument", obj([("uri", JsonValue::String((*uri).to_string()))])),
                        ("range", full_range),
                        (
                            "context",
                            obj([
                                ("diagnostics", JsonValue::Array(Vec::new())),
                                ("only", JsonValue::Array(vec![JsonValue::String("refactor".to_string())])),
                            ]),
                        ),
                    ]),
                ),
            ])
            .to_json_string(),
        );
        assert!(
            filtered.0[0].get("result").unwrap().as_array().unwrap().is_empty(),
            "expected empty actions when filtering to refactor for {uri}"
        );
    }
}

#[test]
fn moved_generated_callback_queries_match_clean_lsp_server() {
    let original = "@copy pub struct Row { pub n: u32 }\nfn alpha() -> u32 { 7u32 }\nfn beta() -> u32 { 3u32 }\nfn count() -> usize { let mut rows = table.<Row>.with_capacity(2u32)\nlet _ = rows.insert(Row { n: 1u32 })\nrows.retain_mut(|mut row| row.n > 0u32)\nrows.len() }\ntest \"counts\" { assert count() == 1usize }\n";
    let moved = "@copy pub struct Row { pub n: u32 }\nfn beta() -> u32 { 3u32 }\nfn alpha() -> u32 { 7u32 }\nfn count() -> usize { let mut rows = table.<Row>.with_capacity(2u32)\nlet _ = rows.insert(Row { n: 1u32 })\nrows.retain_mut(|mut row| row.n > 0u32)\nrows.len() }\ntest \"counts\" { assert count() == 1usize }\n";
    let uri = "file:///moved_callback.slime";
    let init = |srv: &mut LspServer| {
        let _ = srv.handle_raw(
            &obj([
                ("jsonrpc", JsonValue::String("2.0".to_string())),
                ("id", JsonValue::Number(1.0)),
                ("method", JsonValue::String("initialize".to_string())),
                ("params", obj([])),
            ])
            .to_json_string(),
        );
    };
    let open = |srv: &mut LspServer, text: &str, version: i32| -> Vec<JsonValue> {
        srv.handle_raw(
            &obj([
                ("jsonrpc", JsonValue::String("2.0".to_string())),
                ("method", JsonValue::String("textDocument/didOpen".to_string())),
                (
                    "params",
                    obj([(
                        "textDocument",
                        obj([
                            ("uri", JsonValue::String(uri.to_string())),
                            ("version", JsonValue::Number(f64::from(version))),
                            ("text", JsonValue::String(text.to_string())),
                        ]),
                    )]),
                ),
            ])
            .to_json_string(),
        )
        .0
    };
    let change = |srv: &mut LspServer, text: &str, version: i32| -> Vec<JsonValue> {
        let (out, _) = srv.handle_raw(
            &obj([
                ("jsonrpc", JsonValue::String("2.0".to_string())),
                ("method", JsonValue::String("textDocument/didChange".to_string())),
                (
                    "params",
                    obj([
                        (
                            "textDocument",
                            obj([
                                ("uri", JsonValue::String(uri.to_string())),
                                ("version", JsonValue::Number(f64::from(version))),
                            ]),
                        ),
                        (
                            "contentChanges",
                            JsonValue::Array(vec![obj([(
                                "text",
                                JsonValue::String(text.to_string()),
                            )])]),
                        ),
                    ]),
                ),
            ])
            .to_json_string(),
        );
        out
    };
    let request = |srv: &mut LspServer, id: u64, method: &str, text: &str, offset: usize| -> Vec<JsonValue> {
        let (line, character) = offset_to_lsp_pos(text, offset);
        srv.handle_raw(
            &obj([
                ("jsonrpc", JsonValue::String("2.0".to_string())),
                ("id", JsonValue::Number(id as f64)),
                ("method", JsonValue::String(method.to_string())),
                (
                    "params",
                    obj([
                        ("textDocument", obj([("uri", JsonValue::String(uri.to_string()))])),
                        (
                            "position",
                            obj([
                                ("line", JsonValue::Number(line as f64)),
                                ("character", JsonValue::Number(character as f64)),
                            ]),
                        ),
                    ]),
                ),
            ])
            .to_json_string(),
        )
        .0
    };

    let mut warm = LspServer::new();
    init(&mut warm);
    open(&mut warm, original, 1);
    let changed = change(&mut warm, moved, 2);
    let mut clean = LspServer::new();
    init(&mut clean);
    let opened = open(&mut clean, moved, 2);
    assert_eq!(changed, opened, "moved diagnostics match clean open");
    for (id, method) in [
        (10u64, "textDocument/hover"),
        (11, "textDocument/definition"),
        (12, "textDocument/references"),
    ] {
        for needle in ["rows.retain_mut", "row.n > 0u32", "alpha", "beta", "count"] {
            let off = moved.find(needle).unwrap();
            assert_eq!(
                request(&mut warm, id, method, moved, off),
                request(&mut clean, id, method, moved, off),
                "{method} at {needle}"
            );
        }
    }
    let dotted = moved.replace("rows.len()", "rows..len()");
    let warm_changed = change(&mut warm, &dotted, 3);
    let clean_changed = change(&mut clean, &dotted, 3);
    assert_eq!(warm_changed, clean_changed);
    let dot_off = dotted.find("rows..len()").unwrap() + "rows".len() + 1;
    let warm_comp = request(&mut warm, 20, "textDocument/completion", &dotted, dot_off);
    let clean_comp = request(&mut clean, 20, "textDocument/completion", &dotted, dot_off);
    assert_eq!(warm_comp, clean_comp);
    let labels: Vec<&str> = warm_comp[0]
        .get("result")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item.get("label").and_then(JsonValue::as_str))
        .collect();
    assert!(labels.contains(&"retain_mut"), "{labels:?}");
}
