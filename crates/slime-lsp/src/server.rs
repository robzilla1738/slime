//! LSP 3.17 JSON-RPC request/notification server backed by [`slime_db::SlimeDb`].

use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use slime_db::{CompletionKind, DocumentSymbol, SlimeDb, SymbolKind};
use slime_diagnostics::{Diagnostic, Severity, Span};
use slime_pkg::TargetKind;

use crate::json::{obj, parse_json, JsonValue};
use crate::transport::{read_message, write_message, TransportError};

/// Stateful LSP 3.17 language server powered directly by [`SlimeDb`].
pub struct LspServer {
    db: SlimeDb,
    initialized: bool,
    shutdown_requested: bool,
}

impl Default for LspServer {
    fn default() -> Self {
        Self::new()
    }
}

impl LspServer {
    /// Creates a new [`LspServer`] instance with an empty incremental database.
    pub fn new() -> Self {
        Self {
            db: SlimeDb::new(),
            initialized: false,
            shutdown_requested: false,
        }
    }

    /// Borrows the underlying incremental database (useful for tests/diagnostics).
    pub fn db(&self) -> &SlimeDb {
        &self.db
    }

    /// Serves framed JSON-RPC messages from `reader` to `writer` until EOF or `exit`.
    ///
    /// Returns the process exit code (`0` after graceful `shutdown` + `exit`, `1` otherwise).
    pub fn serve<R: BufRead, W: Write>(
        &mut self,
        reader: &mut R,
        writer: &mut W,
    ) -> Result<i32, TransportError> {
        loop {
            let raw = match read_message(reader) {
                Ok(Some(msg)) => msg,
                Ok(None) => return Ok(if self.shutdown_requested { 0 } else { 1 }),
                Err(e) => {
                    return Err(e);
                }
            };

            let (responses, should_exit) = self.handle_raw(&raw);
            for resp in responses {
                write_message(writer, &resp.to_json_string())?;
            }
            if should_exit {
                return Ok(if self.shutdown_requested { 0 } else { 1 });
            }
        }
    }

    /// Dispatches one raw JSON-RPC text payload and returns outbound messages plus exit flag.
    pub fn handle_raw(&mut self, raw: &str) -> (Vec<JsonValue>, bool) {
        let parsed = match parse_json(raw) {
            Ok(v) => v,
            Err(e) => {
                return (
                    vec![rpc_error(JsonValue::Null, -32700, &format!("Parse error: {e}"))],
                    false,
                );
            }
        };

        let Some(method) = parsed.get("method").and_then(JsonValue::as_str) else {
            let id = parsed.get("id").cloned().unwrap_or(JsonValue::Null);
            return (
                vec![rpc_error(id, -32600, "Invalid Request: missing method")],
                false,
            );
        };
        let id = parsed.get("id").cloned();
        let params = parsed.get("params");

        if method == "exit" {
            return (Vec::new(), true);
        }

        if !self.initialized && method != "initialize" {
            if let Some(req_id) = id {
                return (
                    vec![rpc_error(req_id, -32002, "Server not initialized")],
                    false,
                );
            }
            return (Vec::new(), false);
        }

        match method {
            "initialize" => {
                self.initialized = true;
                if let Some(root_path) = extract_workspace_root(params) {
                    if root_path.join("slime.toml").is_file() {
                        let _ = self.db.load_workspace(&root_path, TargetKind::Native);
                    }
                }
                let result = obj([
                    (
                        "serverInfo",
                        obj([
                            ("name", JsonValue::String("slime-lsp".to_string())),
                            ("version", JsonValue::String(env!("CARGO_PKG_VERSION").to_string())),
                        ]),
                    ),
                    (
                        "capabilities",
                        obj([
                            ("textDocumentSync", JsonValue::Number(2.0)),
                            ("hoverProvider", JsonValue::Bool(true)),
                            ("definitionProvider", JsonValue::Bool(true)),
                            ("referencesProvider", JsonValue::Bool(true)),
                            ("documentSymbolProvider", JsonValue::Bool(true)),
                            ("documentFormattingProvider", JsonValue::Bool(true)),
                            (
                                "completionProvider",
                                obj([(
                                    "triggerCharacters",
                                    JsonValue::Array(vec![JsonValue::String(".".to_string())]),
                                )]),
                            ),
                        ]),
                    ),
                ]);
                let out = id.map(|rid| vec![rpc_ok(rid, result)]).unwrap_or_default();
                (out, false)
            }
            "initialized" => (Vec::new(), false),
            "shutdown" => {
                self.shutdown_requested = true;
                let out = id
                    .map(|rid| vec![rpc_ok(rid, JsonValue::Null)])
                    .unwrap_or_default();
                (out, false)
            }
            "textDocument/didOpen" => (self.on_did_open(params), false),
            "textDocument/didChange" => (self.on_did_change(params), false),
            "textDocument/didClose" => {
                if let Some(uri) = params
                    .and_then(|p| p.get("textDocument"))
                    .and_then(|td| td.get("uri"))
                    .and_then(JsonValue::as_str)
                {
                    if let Some(path) = self.workspace_path_for_uri(uri) {
                        if let Ok(rep) = self.db.revert_overlay(&path) {
                            let mut out = vec![self.publish_diagnostics_for_uri(uri)];
                            for dep_name in &rep.invalidated_dependents {
                                if let Some(dep_uri) = self.uri_for_package(dep_name) {
                                    out.push(self.publish_diagnostics_for_uri(&dep_uri));
                                }
                            }
                            return (out, false);
                        }
                    }
                    let _ = self.db.remove_file(uri);
                    return (
                        vec![obj([
                            ("jsonrpc", JsonValue::String("2.0".to_string())),
                            (
                                "method",
                                JsonValue::String("textDocument/publishDiagnostics".to_string()),
                            ),
                            (
                                "params",
                                obj([
                                    ("uri", JsonValue::String(uri.to_string())),
                                    ("diagnostics", JsonValue::Array(Vec::new())),
                                ]),
                            ),
                        ])],
                        false,
                    );
                }
                (Vec::new(), false)
            }
            "textDocument/didSave" => {
                if let Some(uri) = params
                    .and_then(|p| p.get("textDocument"))
                    .and_then(|td| td.get("uri"))
                    .and_then(JsonValue::as_str)
                {
                    if let Some(text) = params.and_then(|p| p.get("text")).and_then(JsonValue::as_str)
                    {
                        return (self.apply_text_update(uri, text), false);
                    }
                    return (vec![self.publish_diagnostics_for_uri(uri)], false);
                }
                (Vec::new(), false)
            }
            "textDocument/hover" => (self.handle_req(id, params, Self::on_hover), false),
            "textDocument/definition" => (self.handle_req(id, params, Self::on_definition), false),
            "textDocument/references" => (self.handle_req(id, params, Self::on_references), false),
            "textDocument/documentSymbol" => {
                (self.handle_req(id, params, Self::on_doc_symbols), false)
            }
            "textDocument/completion" => (self.handle_req(id, params, Self::on_completion), false),
            "textDocument/formatting" => (self.handle_req(id, params, Self::on_formatting), false),
            "slime/inspectLayout" | "slime/explainAllocation" | "slime/explainSize" => {
                let out = id.map(|rid| match self.cost_request(method,params) {
                    Ok(report)=>vec![rpc_ok(rid,report)],
                    Err(e)=>vec![rpc_error(rid,-32602,&e)],
                }).unwrap_or_default();
                (out,false)
            }
            "slime/stats" => {
                let (updates, hits, checks) = self.db.stats();
                let res = obj([
                    ("updates", JsonValue::Number(updates as f64)),
                    ("cacheHits", JsonValue::Number(hits as f64)),
                    ("checksRun", JsonValue::Number(checks as f64)),
                ]);
                let out = id.map(|rid| vec![rpc_ok(rid, res)]).unwrap_or_default();
                (out, false)
            }
            _ => {
                let out = id
                    .map(|rid| {
                        vec![rpc_error(
                            rid,
                            -32601,
                            &format!("Method not found: {method}"),
                        )]
                    })
                    .unwrap_or_default();
                (out, false)
            }
        }
    }

    fn handle_req<F>(
        &self,
        id: Option<JsonValue>,
        params: Option<&JsonValue>,
        handler: F,
    ) -> Vec<JsonValue>
    where
        F: FnOnce(&Self, &JsonValue) -> Result<JsonValue, &'static str>,
    {
        let Some(req_id) = id else {
            return Vec::new();
        };
        let Some(p) = params else {
            return vec![rpc_error(req_id, -32602, "Missing params")];
        };
        match handler(self, p) {
            Ok(val) => vec![rpc_ok(req_id, val)],
            Err(msg) => vec![rpc_error(req_id, -32602, msg)],
        }
    }

    pub(crate) fn file_id_for_uri(&self, uri: &str) -> Option<slime_diagnostics::FileId> {
        if let Some(fid) = self.db.file_id(uri) {
            return Some(fid);
        }
        let path = file_uri_to_path(uri)?;
        let canon = fs::canonicalize(&path).unwrap_or(path);
        self.db.file_id(&canon.to_string_lossy())
    }

    fn workspace_path_for_uri(&self, uri: &str) -> Option<PathBuf> {
        let ws = self.db.workspace()?;
        let path = file_uri_to_path(uri)?;
        let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let key = canon.to_string_lossy();
        if ws.path_to_pkg.contains_key(key.as_ref()) {
            Some(canon)
        } else {
            None
        }
    }

    fn uri_for_package(&self, pkg_name: &str) -> Option<String> {
        let ws = self.db.workspace()?;
        let pkg = ws.packages.get(pkg_name)?;
        let canon = fs::canonicalize(&pkg.entry_file).unwrap_or_else(|_| pkg.entry_file.clone());
        Some(path_to_file_uri(&canon))
    }

    fn uri_for_db_path(&self, db_path: &str, fallback: &str) -> String {
        if db_path.starts_with("file://") {
            db_path.to_string()
        } else if Path::new(db_path).is_absolute() {
            path_to_file_uri(Path::new(db_path))
        } else {
            fallback.to_string()
        }
    }

    fn apply_text_update(&mut self, uri: &str, text: &str) -> Vec<JsonValue> {
        if let Some(path) = self.workspace_path_for_uri(uri) {
            let rep = self.db.update_overlay(&path, text);
            let mut out = vec![self.publish_diagnostics_for_uri(uri)];
            for dep_name in &rep.invalidated_dependents {
                if let Some(dep_uri) = self.uri_for_package(dep_name) {
                    out.push(self.publish_diagnostics_for_uri(&dep_uri));
                }
            }
            return out;
        }
        let _ = self.db.set_file(uri, text);
        vec![self.publish_diagnostics_for_uri(uri)]
    }

    fn on_did_open(&mut self, params: Option<&JsonValue>) -> Vec<JsonValue> {
        let Some(td) = params.and_then(|p| p.get("textDocument")) else {
            return Vec::new();
        };
        let Some(uri) = td.get("uri").and_then(JsonValue::as_str) else {
            return Vec::new();
        };
        let Some(text) = td.get("text").and_then(JsonValue::as_str) else {
            return Vec::new();
        };
        self.apply_text_update(uri, text)
    }

    fn on_did_change(&mut self, params: Option<&JsonValue>) -> Vec<JsonValue> {
        let Some(uri) = params
            .and_then(|p| p.get("textDocument"))
            .and_then(|td| td.get("uri"))
            .and_then(JsonValue::as_str)
        else {
            return Vec::new();
        };
        let Some(changes) = params
            .and_then(|p| p.get("contentChanges"))
            .and_then(JsonValue::as_array)
        else {
            return Vec::new();
        };
        let mut text = self
            .file_id_for_uri(uri)
            .and_then(|fid| self.db.source(fid))
            .unwrap_or("")
            .to_string();

        for ch in changes {
            let Some(new_part) = ch.get("text").and_then(JsonValue::as_str) else {
                continue;
            };
            if let Some(range) = ch.get("range") {
                if let (Some(s), Some(e)) = (
                    extract_pos(range.get("start")).and_then(|(l, c)| lsp_pos_to_offset(&text, l, c)),
                    extract_pos(range.get("end")).and_then(|(l, c)| lsp_pos_to_offset(&text, l, c)),
                ) {
                    let (lo, hi) = if s <= e { (s, e) } else { (e, s) };
                    text.replace_range(lo..hi, new_part);
                    continue;
                }
            }
            text = new_part.to_string();
        }
        self.apply_text_update(uri, &text)
    }

    fn on_hover(&self, params: &JsonValue) -> Result<JsonValue, &'static str> {
        let (uri, line, col) = extract_text_pos(params)?;
        let Some(fid) = self.file_id_for_uri(uri) else {
            return Ok(JsonValue::Null);
        };
        let Some(src) = self.db.source(fid) else {
            return Ok(JsonValue::Null);
        };
        let Some(off) = lsp_pos_to_offset(src, line, col) else {
            return Ok(JsonValue::Null);
        };
        let Some(h) = self.db.hover_cross_pkg(fid, off as u32) else {
            return Ok(JsonValue::Null);
        };
        let range_src = self.db.source(h.span.file).unwrap_or(src);
        Ok(obj([
            (
                "contents",
                obj([
                    ("kind", JsonValue::String("markdown".to_string())),
                    ("value", JsonValue::String(h.markdown)),
                ]),
            ),
            ("range", span_to_lsp_range(range_src, h.span)),
        ]))
    }

    fn on_definition(&self, params: &JsonValue) -> Result<JsonValue, &'static str> {
        let (uri, line, col) = extract_text_pos(params)?;
        let Some(fid) = self.file_id_for_uri(uri) else {
            return Ok(JsonValue::Null);
        };
        let Some(src) = self.db.source(fid) else {
            return Ok(JsonValue::Null);
        };
        let Some(off) = lsp_pos_to_offset(src, line, col) else {
            return Ok(JsonValue::Null);
        };
        let Some(loc) = self.db.goto_definition_cross_pkg(fid, off as u32) else {
            return Ok(JsonValue::Null);
        };
        let target_uri = self
            .db
            .file_path(loc.file)
            .map(|p| self.uri_for_db_path(p, uri))
            .unwrap_or_else(|| uri.to_string());
        let target_src = self.db.source(loc.file).unwrap_or(src);
        Ok(obj([
            ("uri", JsonValue::String(target_uri)),
            ("range", span_to_lsp_range(target_src, loc.span)),
        ]))
    }

    fn on_references(&self, params: &JsonValue) -> Result<JsonValue, &'static str> {
        let (uri, line, col) = extract_text_pos(params)?;
        let Some(fid) = self.file_id_for_uri(uri) else {
            return Ok(JsonValue::Array(Vec::new()));
        };
        let Some(src) = self.db.source(fid) else {
            return Ok(JsonValue::Array(Vec::new()));
        };
        let Some(off) = lsp_pos_to_offset(src, line, col) else {
            return Ok(JsonValue::Array(Vec::new()));
        };
        let locs = self.db.references(fid, off as u32);
        let items: Vec<JsonValue> = locs
            .into_iter()
            .map(|loc| {
                let target_uri = self
                    .db
                    .file_path(loc.file)
                    .map(|p| self.uri_for_db_path(p, uri))
                    .unwrap_or_else(|| uri.to_string());
                let target_src = self.db.source(loc.file).unwrap_or(src);
                obj([
                    ("uri", JsonValue::String(target_uri)),
                    ("range", span_to_lsp_range(target_src, loc.span)),
                ])
            })
            .collect();
        Ok(JsonValue::Array(items))
    }

    fn on_doc_symbols(&self, params: &JsonValue) -> Result<JsonValue, &'static str> {
        let uri = params
            .get("textDocument")
            .and_then(|td| td.get("uri"))
            .and_then(JsonValue::as_str)
            .ok_or("missing textDocument.uri")?;
        let Some(fid) = self.file_id_for_uri(uri) else {
            return Ok(JsonValue::Array(Vec::new()));
        };
        let Some(src) = self.db.source(fid) else {
            return Ok(JsonValue::Array(Vec::new()));
        };
        let syms = self.db.document_symbols(fid);
        Ok(JsonValue::Array(
            syms.iter().map(|s| sym_to_json(src, s)).collect(),
        ))
    }

    fn on_completion(&self, params: &JsonValue) -> Result<JsonValue, &'static str> {
        let (uri, line, col) = extract_text_pos(params)?;
        let Some(fid) = self.file_id_for_uri(uri) else {
            return Ok(JsonValue::Array(Vec::new()));
        };
        let Some(src) = self.db.source(fid) else {
            return Ok(JsonValue::Array(Vec::new()));
        };
        let Some(off) = lsp_pos_to_offset(src, line, col) else {
            return Ok(JsonValue::Array(Vec::new()));
        };
        let items: Vec<JsonValue> = self
            .db
            .completions_cross_pkg(fid, off as u32)
            .into_iter()
            .map(|c| {
                let kind = match c.kind {
                    CompletionKind::Method => 2,
                    CompletionKind::Function => 3,
                    CompletionKind::Field => 5,
                    CompletionKind::Variable => 6,
                    CompletionKind::Module => 9,
                    CompletionKind::Variant => 20,
                    CompletionKind::Constant => 21,
                    CompletionKind::Type => 22,
                    CompletionKind::Keyword => 14,
                };
                if let Some(detail) = c.detail {
                    obj([
                        ("label", JsonValue::String(c.label)),
                        ("kind", JsonValue::Number(kind as f64)),
                        ("detail", JsonValue::String(detail)),
                    ])
                } else {
                    obj([
                        ("label", JsonValue::String(c.label)),
                        ("kind", JsonValue::Number(kind as f64)),
                    ])
                }
            })
            .collect();
        Ok(JsonValue::Array(items))
    }

    fn on_formatting(&self, params: &JsonValue) -> Result<JsonValue, &'static str> {
        let uri = params
            .get("textDocument")
            .and_then(|td| td.get("uri"))
            .and_then(JsonValue::as_str)
            .ok_or("missing textDocument.uri")?;
        let Some(fid) = self.file_id_for_uri(uri) else {
            return Ok(JsonValue::Array(Vec::new()));
        };
        let Some(src) = self.db.source(fid) else {
            return Ok(JsonValue::Array(Vec::new()));
        };
        let Some(formatted) = self.db.format_file(fid) else {
            return Ok(JsonValue::Array(Vec::new()));
        };
        if formatted == src {
            return Ok(JsonValue::Array(Vec::new()));
        }
        let end = offset_to_lsp_pos(src, src.len());
        Ok(JsonValue::Array(vec![obj([
            (
                "range",
                obj([
                    ("start", pos_json(0, 0)),
                    ("end", pos_json(end.0, end.1)),
                ]),
            ),
            ("newText", JsonValue::String(formatted)),
        ])]))
    }

    fn publish_diagnostics_for_uri(&self, uri: &str) -> JsonValue {
        let diags = if let Some(fid) = self.file_id_for_uri(uri) {
            let src = self.db.source(fid).unwrap_or("");
            let mut all = self.db.diagnostics(fid);
            all.extend(self.db.cross_pkg_diagnostics_for_file(fid));
            all.into_iter().map(|d| diag_to_lsp(src, &d)).collect()
        } else {
            Vec::new()
        };
        obj([
            ("jsonrpc", JsonValue::String("2.0".to_string())),
            (
                "method",
                JsonValue::String("textDocument/publishDiagnostics".to_string()),
            ),
            (
                "params",
                obj([
                    ("uri", JsonValue::String(uri.to_string())),
                    ("diagnostics", JsonValue::Array(diags)),
                ]),
            ),
        ])
    }
}

fn rpc_ok(id: JsonValue, result: JsonValue) -> JsonValue {
    obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("id", id),
        ("result", result),
    ])
}

fn rpc_error(id: JsonValue, code: i32, message: &str) -> JsonValue {
    obj([
        ("jsonrpc", JsonValue::String("2.0".to_string())),
        ("id", id),
        (
            "error",
            obj([
                ("code", JsonValue::Number(code as f64)),
                ("message", JsonValue::String(message.to_string())),
            ]),
        ),
    ])
}

pub(crate) fn extract_pos(val: Option<&JsonValue>) -> Option<(usize, usize)> {
    let v = val?;
    let line = v.get("line")?.as_usize()?;
    let ch = v.get("character")?.as_usize()?;
    Some((line, ch))
}

fn extract_text_pos(params: &JsonValue) -> Result<(&str, usize, usize), &'static str> {
    let uri = params
        .get("textDocument")
        .and_then(|td| td.get("uri"))
        .and_then(JsonValue::as_str)
        .ok_or("missing textDocument.uri")?;
    let (line, col) = extract_pos(params.get("position")).ok_or("missing position")?;
    Ok((uri, line, col))
}

fn pos_json(line: usize, ch: usize) -> JsonValue {
    obj([
        ("line", JsonValue::Number(line as f64)),
        ("character", JsonValue::Number(ch as f64)),
    ])
}

fn span_to_lsp_range(src: &str, span: Span) -> JsonValue {
    let (sl, sc) = offset_to_lsp_pos(src, span.start as usize);
    let (el, ec) = offset_to_lsp_pos(src, span.end as usize);
    obj([("start", pos_json(sl, sc)), ("end", pos_json(el, ec))])
}

fn sym_to_json(src: &str, s: &DocumentSymbol) -> JsonValue {
    let kind = match s.kind {
        SymbolKind::Module => 2,
        SymbolKind::Method => 6,
        SymbolKind::Field => 8,
        SymbolKind::Enum => 10,
        SymbolKind::Trait => 11,
        SymbolKind::Function | SymbolKind::Test => 12,
        SymbolKind::Variable => 13,
        SymbolKind::Constant => 14,
        SymbolKind::Variant => 22,
        SymbolKind::Struct | SymbolKind::TypeAlias | SymbolKind::Capability => 23,
    };
    let children: Vec<JsonValue> = s.children.iter().map(|c| sym_to_json(src, c)).collect();
    let range = span_to_lsp_range(src, s.span);
    let sel_range = span_to_lsp_range(src, s.selection_span);
    obj([
        ("name", JsonValue::String(s.name.clone())),
        ("kind", JsonValue::Number(kind as f64)),
        ("range", range),
        ("selectionRange", sel_range),
        ("children", JsonValue::Array(children)),
    ])
}

fn diag_to_lsp(src: &str, d: &Diagnostic) -> JsonValue {
    let span = d
        .labels
        .first()
        .map(|l| l.span)
        .unwrap_or(Span::DUMMY);
    let range = if span.file.is_dummy() {
        obj([("start", pos_json(0, 0)), ("end", pos_json(0, 0))])
    } else {
        span_to_lsp_range(src, span)
    };
    let severity = match d.severity {
        Severity::Error => 1,
        Severity::Warning => 2,
        Severity::Note | Severity::Help => 3,
    };
    let code_str = d
        .code
        .map(|c| JsonValue::String(c.as_str().to_string()))
        .unwrap_or(JsonValue::Null);
    obj([
        ("range", range),
        ("severity", JsonValue::Number(severity as f64)),
        ("code", code_str),
        ("source", JsonValue::String("slime".to_string())),
        ("message", JsonValue::String(d.message.clone())),
    ])
}

/// Converts a UTF-8 byte offset into a 0-based `(line, utf16_col)` LSP position.
pub fn offset_to_lsp_pos(text: &str, byte_offset: usize) -> (usize, usize) {
    let clamped = byte_offset.min(text.len());
    let mut line = 0usize;
    let mut col_utf16 = 0usize;
    let mut idx = 0usize;
    for ch in text.chars() {
        if idx >= clamped {
            break;
        }
        if ch == '\n' {
            line += 1;
            col_utf16 = 0;
        } else if ch != '\r' {
            col_utf16 += ch.len_utf16();
        }
        idx += ch.len_utf8();
    }
    (line, col_utf16)
}

/// Converts a 0-based `(line, utf16_col)` LSP position into a UTF-8 byte offset.
pub fn lsp_pos_to_offset(text: &str, target_line: usize, target_utf16: usize) -> Option<usize> {
    let mut cur_line = 0usize;
    let mut line_start = 0usize;
    for (idx, ch) in text.char_indices() {
        if cur_line == target_line {
            let mut col = 0usize;
            for (rel, lch) in text[line_start..].char_indices() {
                if lch == '\n' || lch == '\r' || col >= target_utf16 {
                    return Some(line_start + rel);
                }
                col += lch.len_utf16();
            }
            return Some(text.len());
        }
        if ch == '\n' {
            cur_line += 1;
            line_start = idx + 1;
        }
    }
    if cur_line == target_line {
        let mut col = 0usize;
        for (rel, lch) in text[line_start..].char_indices() {
            if lch == '\n' || lch == '\r' || col >= target_utf16 {
                return Some(line_start + rel);
            }
            col += lch.len_utf16();
        }
        return Some(text.len());
    }
    None
}

fn extract_workspace_root(params: Option<&JsonValue>) -> Option<PathBuf> {
    let p = params?;
    if let Some(uri) = p.get("rootUri").and_then(JsonValue::as_str) {
        if let Some(path) = file_uri_to_path(uri) {
            return Some(path);
        }
    }
    if let Some(folders) = p.get("workspaceFolders").and_then(JsonValue::as_array) {
        for f in folders {
            if let Some(uri) = f.get("uri").and_then(JsonValue::as_str) {
                if let Some(path) = file_uri_to_path(uri) {
                    return Some(path);
                }
            }
        }
    }
    p.get("rootPath").and_then(JsonValue::as_str).map(PathBuf::from)
}

pub(crate) fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path_str = if rest.starts_with("localhost/") {
        rest.strip_prefix("localhost")?
    } else {
        rest
    };
    let bytes = path_str.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok().map(PathBuf::from)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn path_to_file_uri(path: &Path) -> String {
    let s = path.to_string_lossy();
    let mut out = String::from("file://");
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            let hi = b >> 4;
            let lo = b & 0x0F;
            out.push(if hi < 10 { (b'0' + hi) as char } else { (b'A' + hi - 10) as char });
            out.push(if lo < 10 { (b'0' + lo) as char } else { (b'A' + lo - 10) as char });
        }
    }
    out
}
