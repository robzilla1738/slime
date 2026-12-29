//! The one-shot editor RPC must preserve full LSP coordinates, even when the
//! browser only displays a symbol's first line.
use slime_lsp::{JsonValue, LspServer};
use std::fs;

fn json_string(value: &str) -> String {
    JsonValue::String(value.to_owned()).to_json_string()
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

fn editor(root: &str) -> LspServer {
    let mut server = LspServer::new();
    let root = json_string(root);
    server.handle_raw(&format!(
        r#"{{"jsonrpc":"2.0","id":0,"method":"initialize","params":{{"rootUri":{root},"initializationOptions":{{"slimeSingleBuffer":true}}}}}}"#
    ));
    server
}

fn request(server: &mut LspServer, uri: &str, text: &str) -> JsonValue {
    let uri = json_string(uri);
    let text = json_string(text);
    let (response, _) = server.handle_raw(&format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"slime/checkBuffer","params":{{"textDocument":{{"uri":{uri},"version":1,"text":{text}}}}}}}"#
    ));
    response[0].get("result").expect("check result").clone()
}

#[test]
fn incremental_reports_preserve_ranges_and_never_publish_a_failed_edit() {
    let dir = std::env::temp_dir().join(format!("slime-buffer-{}", std::process::id()));
    fs::create_dir_all(dir.join("src")).expect("create source directory");
    let dir = dir.canonicalize().expect("resolve fixture path");
    let root = file_uri(&dir);
    let uri = file_uri(&dir.join("src/lib.slime"));
    let source = "fn cost(x: i32) -> i32 { let price = x + 5\n price + 24 }\npub fn quote() -> i32 { cost(10) }\n";
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"shop\"\nedition = \"2026\"\n",
    )
    .expect("write manifest");
    fs::write(dir.join("src/lib.slime"), source).expect("write source");
    let mut live = editor(&root);
    let first = request(&mut live, &uri, source);
    assert_eq!(first.get("diagnostics"), Some(&JsonValue::Array(vec![])));
    assert_eq!(first.get("reused"), Some(&JsonValue::Bool(false)));
    let prefix = "// winter 🥶\n// snow\n";
    for (edit, code) in [
        (format!("{prefix}{source}"), None),
        (format!("{prefix}{}", source.replace("24", "123456")), None),
        (
            format!("{prefix}{}", source.replace("price + 24", "true")),
            Some("E0301"),
        ),
        (source.replace("price + 24", "true"), Some("E0301")),
        (source.to_owned(), None),
    ] {
        let current = request(&mut live, &uri, &edit);
        let fresh = request(&mut editor(&root), &uri, &edit);
        assert_eq!(current.get("symbols"), fresh.get("symbols"), "{edit}");
        assert_eq!(
            current.get("diagnostics"),
            fresh.get("diagnostics"),
            "{edit}"
        );
        assert_eq!(
            current.get("reused"),
            Some(&JsonValue::Bool(true)),
            "{edit}"
        );
        let errors = current
            .get("diagnostics")
            .expect("diagnostics field")
            .as_array()
            .expect("diagnostic list");
        assert_eq!(errors.len(), usize::from(code.is_some()));
        if let Some(code) = code {
            assert_eq!(
                errors[0].get("code").expect("error code").as_str(),
                Some(code)
            );
        }
    }
    for edit in [
        source.replace("price + 24", "absent()"),
        source.replace("price + 24", "price + 24 } fn duplicate() -> bool { 0"),
        source.replace("x: i32", "x: bool"),
        source.replace("price + 24", "/*"),
    ] {
        let current = request(&mut live, &uri, &edit);
        assert_eq!(current, request(&mut editor(&root), &uri, &edit));
        assert_eq!(current.get("reused"), Some(&JsonValue::Bool(false)));
    }
    for (value, expected) in [("7", vec!["E0209"]), ("true", vec!["E0209", "E0301"])] {
        let text = format!("@unrecognized\nfn answer() -> i32 {{ {value} }}");
        let report = request(&mut live, &uri, &text);
        let diagnostics = report
            .get("diagnostics")
            .and_then(JsonValue::as_array)
            .expect("warnings");
        let codes: Vec<_> = diagnostics
            .iter()
            .filter_map(|d| d.get("code")?.as_str())
            .collect();
        assert_eq!(codes, expected);
        assert_eq!(
            diagnostics[0].get("severity"),
            Some(&JsonValue::Number(2.0))
        );
        assert_eq!(report.get("reused"), Some(&JsonValue::Bool(false)));
    }
    assert_eq!(live.db().stats(), (0, 0, 0));
    assert_eq!(
        fs::read_to_string(dir.join("src/lib.slime")).expect("read original source"),
        source
    );
}

#[cfg(unix)]
#[test]
fn directory_alias_checks_overlay_bytes_and_preserves_disk_inputs() {
    use std::os::unix::fs::symlink;
    let dir = std::env::temp_dir().join(format!("slime-buffer-alias-{}", std::process::id()));
    let package = dir.join("shop");
    fs::create_dir_all(package.join("src")).expect("create source directory");
    fs::write(package.join("slime.toml"), "[package]\nname = \"shop\"\n").expect("write manifest");
    let entry = package.join("src/lib.slime");
    fs::write(&entry, [0xff]).expect("invalid saved bytes");
    let alias = dir.join("link");
    if !alias.exists() {
        symlink(&package, &alias).expect("alias package directory");
    }
    let root = file_uri(&alias);
    let uri = file_uri(&alias.join("src/lib.slime"));
    let mut live = editor(&root);
    let source = "pub fn price() -> i32 { 7 }";
    for reused in [false, true] {
        let result = request(&mut live, &uri, source);
        assert_eq!(result.get("diagnostics"), Some(&JsonValue::Array(vec![])));
        assert_eq!(result.get("reused"), Some(&JsonValue::Bool(reused)));
    }
    assert_eq!(fs::read(&entry).expect("original bytes"), [0xff]);
    fs::write(package.join("src/other.slime"), [0xff]).expect("unreadable sibling");
    let report = request(&mut live, &uri, source);
    let errors = report
        .get("diagnostics")
        .and_then(JsonValue::as_array)
        .expect("diagnostics");
    assert_eq!(
        errors[0].get("code").and_then(JsonValue::as_str),
        Some("E0201")
    );
    assert_eq!(report.get("reused"), Some(&JsonValue::Bool(false)));
}

#[test]
fn line_outlines_match_full_selection_ranges_and_preserve_diagnostics() {
    let dir = std::env::temp_dir().join(format!("slime-outline-{}", std::process::id()));
    fs::create_dir_all(dir.join("src")).expect("create source directory");
    let dir = dir.canonicalize().expect("resolve fixture path");
    let root = file_uri(&dir);
    let uri = file_uri(&dir.join("src/lib.slime"));
    let source = "// 🦀\r\nstruct Quote { fee: i32 }\r\npub fn total() -> i32 { 123 }\r\n";
    fs::write(dir.join("slime.toml"), "[package]\nname = \"bill\"\nedition = \"2026\"\n").expect("manifest");
    fs::write(dir.join("src/lib.slime"), source).expect("original");
    let mut live = editor(&root);
    let mut full = editor(&root);
    let uri_json = json_string(&uri);
    for text in [
        source.to_owned(),
        format!("// ☃\n{source}"),
        source.replace("123", "true"),
        source.replace("123 }", ""),
        source.to_owned(),
    ] {
        let reference = request(&mut full, &uri, &text);
        let encoded = JsonValue::String(text.clone()).to_json_string();
        let (response, _) = live.handle_raw(&format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"slime/checkBuffer","params":{{"symbolFormat":"lines","textDocument":{{"uri":{uri_json},"version":1,"text":{encoded}}}}}}}"#
        ));
        let result = response[0].get("result").expect("line outline");
        for key in ["uri", "version", "diagnostics", "reused"] {
            assert_eq!(result.get(key), reference.get(key), "{key}: {text}");
        }
        let symbols = reference.get("symbols").and_then(JsonValue::as_array).expect("symbols");
        if text == source {
            assert_eq!(symbols.len(), 2);
            assert!(!symbols[0].get("children").and_then(JsonValue::as_array).expect("fields").is_empty());
        }
        let expected = symbols.iter().map(|s| {
            let start = s.get("selectionRange").and_then(|r| r.get("start")).expect("selection");
            JsonValue::Array(vec![
                s.get("name").expect("name").clone(),
                s.get("kind").expect("kind").clone(),
                start.get("line").expect("line").clone(),
            ])
        }).collect();
        assert_eq!(result.get("symbols"), Some(&JsonValue::Array(expected)));
    }
    let (invalid, _) = live.handle_raw(&format!(
        r#"{{"jsonrpc":"2.0","id":2,"method":"slime/checkBuffer","params":{{"symbolFormat":0,"textDocument":{{"uri":{uri_json},"version":2,"text":""}}}}}}"#
    ));
    assert_eq!(invalid[0].get("error").and_then(|e| e.get("code")), Some(&JsonValue::Number(-32602.0)));
}
