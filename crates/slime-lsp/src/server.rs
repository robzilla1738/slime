//! LSP 3.17 JSON-RPC request/notification server backed by [`slime_db::SlimeDb`].

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use slime_db::{CompletionKind, DocumentSymbol, SlimeDb, SymbolKind};
use slime_diagnostics::{Diagnostic, FileId, Severity, SourceFile, Span};
use slime_pkg::TargetKind;

use crate::json::{obj, parse_json, JsonValue};
use crate::transport::{read_message, write_message, TransportError};

type CachedUriEntry = (Option<FileId>, Option<PathBuf>);

/// Stateful LSP 3.17 language server powered directly by [`SlimeDb`].
pub struct LspServer {
    db: SlimeDb,
    open_versions: BTreeMap<String, Option<i32>>,
    // Per-file line offset tables for O(log N) LSP UTF-16 position conversion.
    // Rebuilt lazily only when a document is updated and line conversion is needed.
    line_indexes: std::cell::RefCell<BTreeMap<FileId, SourceFile>>,
    // Cached URI -> (FileId, canonical workspace path) avoiding `fs::canonicalize`
    // syscalls on every keystroke, hover, definition, and diagnostic notification.
    uri_cache: std::cell::RefCell<BTreeMap<String, CachedUriEntry>>,
    // Opt-in for a single-buffer client without filesystem notifications.
    single_buffer: bool,
    target: TargetKind,
    buffer: slime_pkg::BufferSession,
    // Bounded set of request IDs cancelled via `$/cancelRequest`.
    cancelled_ids: BTreeSet<String>,
    cancelled_order: VecDeque<String>,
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
            open_versions: BTreeMap::new(),
            line_indexes: std::cell::RefCell::new(BTreeMap::new()),
            uri_cache: std::cell::RefCell::new(BTreeMap::new()),
            single_buffer: false,
            target: TargetKind::Native,
            buffer: slime_pkg::BufferSession::default(),
            cancelled_ids: BTreeSet::new(),
            cancelled_order: VecDeque::new(),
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

        if method == "$/cancelRequest" {
            if let Some(key) = params.and_then(|p| p.get("id")).and_then(cancel_id_key) {
                if self.cancelled_ids.insert(key.clone()) {
                    self.cancelled_order.push_back(key);
                    if self.cancelled_order.len() > 1024 {
                        if let Some(old) = self.cancelled_order.pop_front() {
                            self.cancelled_ids.remove(&old);
                        }
                    }
                }
            }
            return (Vec::new(), false);
        }

        if let Some(ref req_id) = id {
            if let Some(key) = cancel_id_key(req_id) {
                if self.cancelled_ids.remove(&key) {
                    return (
                        vec![rpc_error(req_id.clone(), -32800, "Request cancelled")],
                        false,
                    );
                }
            }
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
                if self.initialized {
                    return (
                        vec![rpc_error(id.unwrap_or(JsonValue::Null), -32600, "Already initialized")],
                        false,
                    );
                }
                // Pin one target per session. Changing it requires a new
                // workspace so cached definitions cannot cross target graphs.
                self.target = match params.and_then(|p| p.get("initializationOptions"))
                    .and_then(|options| options.get("slimeCompileTarget"))
                {
                    None => TargetKind::Native,
                    Some(JsonValue::String(s)) if s == "native" => TargetKind::Native,
                    Some(JsonValue::String(s)) if s == "web" => TargetKind::Web,
                    Some(_) => {
                        let msg = "slimeCompileTarget must be native or web";
                        return (vec![rpc_error(id.unwrap_or(JsonValue::Null), -32602, msg)], false);
                    }
                };
                self.initialized = true;
                if let Some(root_path) = extract_workspace_root(params) {
                    if params.and_then(|p| p.get("initializationOptions"))
                        .and_then(|o| o.get("slimeSingleBuffer")) == Some(&JsonValue::Bool(true))
                    {
                        self.single_buffer = true;
                    } else if root_path.join("slime.toml").is_file() {
                        let _ = self.db.load_workspace(&root_path, self.target);
                        self.uri_cache.borrow_mut().clear();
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
                                "codeActionProvider",
                                obj([(
                                    "codeActionKinds",
                                    JsonValue::Array(vec![JsonValue::String("quickfix".to_string())]),
                                )]),
                            ),
                            (
                                "codeLensProvider",
                                obj([("resolveProvider", JsonValue::Bool(false))]),
                            ),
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
                    self.open_versions.remove(uri);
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
                    if let Some(fid) = self.file_id_for_uri(uri) {
                        self.line_indexes.borrow_mut().remove(&fid);
                    }
                    self.uri_cache.borrow_mut().remove(uri);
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
                        // didSave has no version. A delayed save must never overwrite
                        // a newer unsaved buffer supplied through didChange.
                        if !self.open_versions.contains_key(uri) {
                            return (self.apply_text_update(uri, text.to_owned(), None), false);
                        }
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
            "textDocument/codeAction" => (self.handle_req(id, params, Self::on_code_action), false),
            "textDocument/codeLens" => (self.handle_req(id, params, Self::on_code_lens), false),
            "slime/inspectLayout" | "slime/explainAllocation" | "slime/explainSize" => {
                let out = id.map(|rid| match self.cost_request(method,params) {
                    Ok(report)=>vec![rpc_ok(rid,report)],
                    Err(e)=>vec![rpc_error(rid,-32602,&e)],
                }).unwrap_or_default();
                (out,false)
            }
            "slime/checkBuffer" if self.single_buffer => {
                let out = id.map(|rid| match self.check_buffer(params) {
                    Ok(result) => vec![rpc_ok(rid, result)],
                    Err(message) => vec![rpc_error(rid, -32602, message)],
                }).unwrap_or_default();
                (out, false)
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

    fn resolve_uri_cached(&self, uri: &str) -> CachedUriEntry {
        if let Some(cached) = self.uri_cache.borrow().get(uri).cloned() {
            if cached.0.is_some() {
                return cached;
            }
        }
        let fid = if let Some(fid) = self.db.file_id(uri) {
            Some(fid)
        } else {
            file_uri_to_path(uri).and_then(|path| {
                let canon = fs::canonicalize(&path).unwrap_or(path);
                self.db.file_id(&canon.to_string_lossy())
            })
        };
        let ws_path = self.db.workspace().and_then(|ws| {
            let path = file_uri_to_path(uri)?;
            let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            ws.path_to_pkg
                .contains_key(canon.to_string_lossy().as_ref())
                .then_some(canon)
        });
        let entry = (fid, ws_path);
        if fid.is_some() || entry.1.is_some() {
            self.uri_cache.borrow_mut().insert(uri.to_owned(), entry.clone());
        }
        entry
    }

    pub(crate) fn file_id_for_uri(&self, uri: &str) -> Option<slime_diagnostics::FileId> {
        self.resolve_uri_cached(uri).0
    }

    fn workspace_path_for_uri(&self, uri: &str) -> Option<PathBuf> {
        self.resolve_uri_cached(uri).1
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

    fn apply_text_update(&mut self, uri: &str, text: String, index: Option<SourceFile>) -> Vec<JsonValue> {
        let update_index = |indexes: &mut BTreeMap<FileId, SourceFile>, fid| {
            if let Some(file) = index.filter(|file| file.id() == fid) {
                indexes.insert(fid, file);
            } else {
                indexes.remove(&fid);
            }
        };
        if let Some(path) = self.workspace_path_for_uri(uri) {
            let rep = self.db.update_overlay(&path, text);
            update_index(self.line_indexes.get_mut(), rep.file);
            let mut out = vec![self.publish_diagnostics_for_uri(uri)];
            for dep_name in &rep.invalidated_dependents {
                if let Some(dep_uri) = self.uri_for_package(dep_name) {
                    out.push(self.publish_diagnostics_for_uri(&dep_uri));
                }
            }
            return out;
        }
        // Secondary modules and standalone buffers may live under a package
        // even when the workspace only indexes its entry point.
        let edition = file_uri_to_path(uri)
            .and_then(|path| slime_pkg::Manifest::source_edition(&path).ok())
            .unwrap_or_default();
        let rep = self.db.set_file_with_edition(uri, text, self.target, edition);
        update_index(self.line_indexes.get_mut(), rep.file);
        vec![self.publish_diagnostics_for_uri(uri)]
    }

    fn with_line_index<R>(&self, fid: FileId, src: &str, f: impl FnOnce(&SourceFile) -> R) -> R {
        let mut cache = self.line_indexes.borrow_mut();
        let entry = cache
            .entry(fid)
            .or_insert_with(|| SourceFile::new(fid, "", src));
        f(entry)
    }

    fn offset_pos(&self, fid: FileId, src: &str, offset: usize) -> (usize, usize) {
        self.with_line_index(fid, src, |file| source_offset_to_lsp_pos(file, offset))
    }

    fn lsp_offset(&self, fid: FileId, src: &str, line: usize, col: usize) -> Option<usize> {
        self.with_line_index(fid, src, |file| source_lsp_pos_to_offset(file, line, col))
    }

    fn span_range(&self, fid: FileId, src: &str, span: Span) -> JsonValue {
        self.with_line_index(fid, src, |file| {
            let (sl, sc) = source_offset_to_lsp_pos(file, span.start as usize);
            let (el, ec) = source_offset_to_lsp_pos(file, span.end as usize);
            obj([("start", pos_json(sl, sc)), ("end", pos_json(el, ec))])
        })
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
        let Ok(version) = document_version(td) else { return Vec::new() };
        if self.open_versions.contains_key(uri) {
            return Vec::new();
        }
        self.open_versions.insert(uri.to_owned(), version);
        self.apply_text_update(uri, text.to_owned(), None)
    }

    fn on_did_change(&mut self, params: Option<&JsonValue>) -> Vec<JsonValue> {
        let Some(td) = params.and_then(|p| p.get("textDocument")) else {
            return Vec::new();
        };
        let Some(uri) = td.get("uri").and_then(JsonValue::as_str) else {
            return Vec::new();
        };
        let Ok(version) = document_version(td) else { return Vec::new() };
        match self.open_versions.get(uri) {
            Some(Some(old)) if version <= Some(*old) => return Vec::new(),
            None if version.is_some() => return Vec::new(),
            _ => {}
        }
        let Some(changes) = params
            .and_then(|p| p.get("contentChanges"))
            .and_then(JsonValue::as_array)
            .filter(|list| !list.is_empty())
        else {
            return Vec::new();
        };

        // Stage range edits on the cached index. If a later range fails, the
        // database and version remain unchanged and the old index is rebuilt lazily.
        let fid = self.file_id_for_uri(uri).unwrap_or(FileId::DUMMY);
        let mut staged = None;
        let mut replacement = None;
        for change in changes {
            let Some(part) = change.get("text").and_then(JsonValue::as_str) else {
                return Vec::new();
            };
            let Some(range) = change.get("range") else {
                staged = None;
                replacement = Some(part);
                continue;
            };
            let file = staged.get_or_insert_with(|| {
                if let Some(full) = replacement.take() {
                    return SourceFile::new(fid, "", full);
                }
                self.line_indexes.get_mut().remove(&fid).unwrap_or_else(|| {
                    SourceFile::new(fid, "", self.db.source(fid).unwrap_or_default())
                })
            });
            let offset = |key| {
                let (line, col) = extract_pos(range.get(key))?;
                source_lsp_pos_to_offset(file, line, col)
            };
            let (Some(start), Some(end)) = (offset("start"), offset("end")) else {
                return Vec::new();
            };
            if file.replace_range(start..end, part).is_none() {
                return Vec::new();
            }
        }
        let text = replacement.or_else(|| staged.as_ref().map(SourceFile::source))
            .expect("nonempty document changes").to_owned();
        if let Some(current) = self.open_versions.get_mut(uri) {
            *current = version;
        }
        self.apply_text_update(uri, text, staged)
    }

    fn on_hover(&self, params: &JsonValue) -> Result<JsonValue, &'static str> {
        let (uri, line, col) = extract_text_pos(params)?;
        let Some(fid) = self.file_id_for_uri(uri) else {
            return Ok(JsonValue::Null);
        };
        let Some(src) = self.db.source(fid) else {
            return Ok(JsonValue::Null);
        };
        let Some(off) = self.lsp_offset(fid, src, line, col) else {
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
            ("range", self.span_range(h.span.file, range_src, h.span)),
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
        let Some(off) = self.lsp_offset(fid, src, line, col) else {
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
            ("range", self.span_range(loc.file, target_src, loc.span)),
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
        let Some(off) = self.lsp_offset(fid, src, line, col) else {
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
                    ("range", self.span_range(loc.file, target_src, loc.span)),
                ])
            })
            .collect();
        Ok(JsonValue::Array(items))
    }

    // Each request is an independent snapshot. It must never change the
    // source or version of an open, incrementally synchronized LSP document.
    fn check_buffer(&mut self, params: Option<&JsonValue>) -> Result<JsonValue, &'static str> {
        let td = params.and_then(|p| p.get("textDocument")).ok_or("missing textDocument")?;
        let uri = td.get("uri").and_then(JsonValue::as_str).ok_or("missing uri")?;
        let path = file_uri_to_path(uri).ok_or("expected a file URI")?;
        let text = td.get("text").and_then(JsonValue::as_str).ok_or("missing text")?;
        let version = document_version(td).ok().flatten().ok_or("invalid version")?;
        let render = match params.and_then(|p| p.get("symbolFormat")) {
            None => sym_to_json,
            Some(JsonValue::String(format)) if format == "lines" => symbol_line,
            Some(_) => return Err("invalid symbolFormat"),
        };
        let report = self.buffer.check(&path, text, self.target);
        let outline = report.as_ref().and_then(|r| r.outline.as_ref());
        let reused = outline.is_some_and(|o| o.reused);
        let (diagnostics, symbols) = if let Some(outline) = outline {
            let symbols = slime_db::FileIndex::buffer_symbols(outline);
            (report.expect("package outline").diagnostics, symbols)
        } else {
            // Loose files and recovered syntax still need a local outline.
            let mut db = SlimeDb::new();
            let edition = slime_pkg::Manifest::source_edition(&path).unwrap_or_default();
            let file = db.set_file_with_edition(uri, text, self.target, edition).file;
            let diagnostics = report.map_or_else(|| db.diagnostics(file), |r| r.diagnostics);
            (diagnostics, db.document_symbols(file))
        };
        let source = SourceFile::new(FileId(0), uri, text);
        Ok(obj([
            ("uri", JsonValue::String(uri.to_owned())),
            ("version", JsonValue::Number(f64::from(version))),
            ("reused", JsonValue::Bool(reused)),
            ("diagnostics", JsonValue::Array(diagnostics.iter().map(|d| diag_to_lsp(&source, d)).collect())),
            ("symbols", JsonValue::Array(symbols.iter().map(|s| render(&source, s)).collect())),
        ]))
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
            self.with_line_index(fid, src, |file| {
                syms.iter().map(|s| sym_to_json(file, s)).collect()
            }),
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
        let Some(off) = self.lsp_offset(fid, src, line, col) else {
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

    fn on_code_action(&self, params: &JsonValue) -> Result<JsonValue, &'static str> {
        let uri = params
            .get("textDocument")
            .and_then(|td| td.get("uri"))
            .and_then(JsonValue::as_str)
            .ok_or("missing textDocument.uri")?;
        let Some(range) = params.get("range") else {
            return Err("missing range");
        };
        let (Some((sl, sc)), Some((el, ec))) =
            (extract_pos(range.get("start")), extract_pos(range.get("end")))
        else {
            return Err("missing range start/end");
        };
        if let Some(only) = params
            .get("context")
            .and_then(|c| c.get("only"))
            .and_then(JsonValue::as_array)
        {
            let wants_quickfix = only.iter().any(|k| {
                k.as_str()
                    .is_some_and(|s| s == "quickfix" || s.starts_with("quickfix.") || s.is_empty())
            });
            if !only.is_empty() && !wants_quickfix {
                return Ok(JsonValue::Array(Vec::new()));
            }
        }
        let Some(fid) = self.file_id_for_uri(uri) else {
            return Ok(JsonValue::Array(Vec::new()));
        };
        let Some(src) = self.db.source(fid) else {
            return Ok(JsonValue::Array(Vec::new()));
        };
        let req_start = self.lsp_offset(fid, src, sl, sc).unwrap_or(0);
        let req_end = self
            .lsp_offset(fid, src, el, ec)
            .unwrap_or(src.len())
            .max(req_start);
        let mut all = self.db.diagnostics(fid);
        all.extend(self.db.cross_pkg_diagnostics_for_file(fid));
        let mut actions = Vec::new();
        for diag in &all {
            if diag.suggestions.is_empty() {
                continue;
            }
            let overlaps = |sp: Span| {
                let s = sp.start as usize;
                let e = sp.end as usize;
                if s == e {
                    s >= req_start && s <= req_end
                } else {
                    s <= req_end && e >= req_start
                }
            };
            let diag_hits = diag.primary_span().is_some_and(overlaps)
                || diag.suggestions.iter().any(|s| overlaps(s.span));
            if !diag_hits {
                continue;
            }
            let lsp_diag = self.with_line_index(fid, src, |file| diag_to_lsp(file, diag));
            for sugg in &diag.suggestions {
                let target_fid = if sugg.span.file.is_dummy() {
                    fid
                } else {
                    sugg.span.file
                };
                let target_uri = self
                    .db
                    .file_path(target_fid)
                    .map(|p| self.uri_for_db_path(p, uri))
                    .unwrap_or_else(|| uri.to_string());
                let target_src = self.db.source(target_fid).unwrap_or(src);
                let text_edit = obj([
                    ("range", self.span_range(target_fid, target_src, sugg.span)),
                    ("newText", JsonValue::String(sugg.replacement.clone())),
                ]);
                let changes = obj([(target_uri.as_str(), JsonValue::Array(vec![text_edit]))]);
                actions.push(obj([
                    ("title", JsonValue::String(sugg.message.clone())),
                    ("kind", JsonValue::String("quickfix".to_string())),
                    ("isPreferred", JsonValue::Bool(sugg.is_safe())),
                    ("diagnostics", JsonValue::Array(vec![lsp_diag.clone()])),
                    ("edit", obj([("changes", changes)])),
                ]));
            }
        }
        Ok(JsonValue::Array(actions))
    }

    fn on_code_lens(&self, params: &JsonValue) -> Result<JsonValue, &'static str> {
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
        let lenses = self.db.code_lenses(fid);
        let items: Vec<JsonValue> = lenses
            .into_iter()
            .map(|lens| {
                let (line, col) = self.offset_pos(fid, src, lens.span.start as usize);
                let range = obj([
                    ("start", pos_json(line, col)),
                    ("end", pos_json(line, col)),
                ]);
                let cmd = obj([
                    ("title", JsonValue::String(lens.title)),
                    ("command", JsonValue::String("slime.explainCodegen".to_string())),
                    (
                        "arguments",
                        JsonValue::Array(vec![
                            JsonValue::String(uri.to_string()),
                            JsonValue::String(lens.fn_name),
                        ]),
                    ),
                ]);
                obj([("range", range), ("command", cmd)])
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
        let end = self.offset_pos(fid, src, src.len());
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
            let package = file_uri_to_path(uri)
                .filter(|_| self.single_buffer)
                .and_then(|path| slime_pkg::check_buffer(&path, src, self.target));
            let all = package.unwrap_or_else(|| {
                let mut local = self.db.diagnostics(fid);
                // In particular, a valid imported name can look unbound
                // in isolation. Recheck the live graph before publishing it.
                if local.iter().any(slime_diagnostics::Diagnostic::is_error) {
                    if let Some(linked) = self.db.linked_entry(fid) {
                        return linked.diagnostics;
                    }
                }
                local.extend(self.db.cross_pkg_diagnostics_for_file(fid));
                local
            });
            if all.is_empty() {
                Vec::new()
            } else {
                self.with_line_index(fid, src, |file| {
                    all.into_iter().map(|d| diag_to_lsp(file, &d)).collect()
                })
            }
        } else {
            Vec::new()
        };
        let mut params = BTreeMap::from([
            ("uri".to_owned(), JsonValue::String(uri.to_owned())),
            ("diagnostics".to_owned(), JsonValue::Array(diags)),
        ]);
        if let Some(Some(version)) = self.open_versions.get(uri) {
            params.insert("version".to_owned(), JsonValue::Number(f64::from(*version)));
        }
        obj([
            ("jsonrpc", JsonValue::String("2.0".to_owned())),
            ("method", JsonValue::String("textDocument/publishDiagnostics".to_owned())),
            ("params", JsonValue::Object(params)),
        ])
    }
}

fn document_version(td: &JsonValue) -> Result<Option<i32>, ()> {
    match td.get("version") {
        None => Ok(None),
        Some(JsonValue::Number(n)) if f64::from(*n as i32) == *n => Ok(Some(*n as i32)),
        _ => Err(()),
    }
}

fn cancel_id_key(id: &JsonValue) -> Option<String> {
    match id {
        JsonValue::Number(n) => Some(format!("n:{n}")),
        JsonValue::String(s) => Some(format!("s:{s}")),
        _ => None,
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

fn span_to_lsp_range(file: &SourceFile, span: Span) -> JsonValue {
    let (sl, sc) = source_offset_to_lsp_pos(file, span.start as usize);
    let (el, ec) = source_offset_to_lsp_pos(file, span.end as usize);
    obj([("start", pos_json(sl, sc)), ("end", pos_json(el, ec))])
}

fn symbol_kind(kind: SymbolKind) -> JsonValue {
    let id = match kind {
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
    JsonValue::Number(f64::from(id))
}

// The editor shows only top-level declarations. Compute the same zero-based
// selection line without building a recursive tree of UTF-16 ranges.
fn symbol_line(file: &SourceFile, s: &DocumentSymbol) -> JsonValue {
    let line = file.line_col(s.selection_span.start).line.saturating_sub(1);
    JsonValue::Array(vec![
        JsonValue::String(s.name.clone()),
        symbol_kind(s.kind),
        JsonValue::Number(line as f64),
    ])
}

fn sym_to_json(file: &SourceFile, s: &DocumentSymbol) -> JsonValue {
    let children: Vec<JsonValue> = s.children.iter().map(|c| sym_to_json(file, c)).collect();
    let range = span_to_lsp_range(file, s.span);
    let sel_range = span_to_lsp_range(file, s.selection_span);
    obj([
        ("name", JsonValue::String(s.name.clone())),
        ("kind", symbol_kind(s.kind)),
        ("range", range),
        ("selectionRange", sel_range),
        ("children", JsonValue::Array(children)),
    ])
}

fn diag_to_lsp(file: &SourceFile, d: &Diagnostic) -> JsonValue {
    let span = d
        .labels
        .first()
        .map(|l| l.span)
        .unwrap_or(Span::DUMMY);
    let range = if span.file.is_dummy() {
        obj([("start", pos_json(0, 0)), ("end", pos_json(0, 0))])
    } else {
        span_to_lsp_range(file, span)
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

fn source_offset_to_lsp_pos(file: &SourceFile, byte_offset: usize) -> (usize, usize) {
    let clamped = byte_offset.min(file.source().len());
    let lc = file.line_col(clamped as u32);
    let line_start = file.line_byte_range(lc.line).map_or(0, |(start, _)| start);
    let end = clamped.min(file.source().len()).max(line_start);
    let prefix = file.source().get(line_start..end).unwrap_or("");
    let col_utf16: usize = prefix
        .chars()
        .filter(|&c| c != '\r')
        .map(char::len_utf16)
        .sum();
    (lc.line.saturating_sub(1), col_utf16)
}

fn source_lsp_pos_to_offset(file: &SourceFile, target_line: usize, target_utf16: usize) -> Option<usize> {
    let (start, _) = file.line_byte_range(target_line.checked_add(1)?)?;
    let mut col = 0;
    for (rel, ch) in file.source()[start..].char_indices() {
        if col == target_utf16 || matches!(ch, '\r' | '\n') {
            return Some(start + rel);
        }
        col += ch.len_utf16();
        if col > target_utf16 {
            return None; // Middle of a UTF-16 surrogate pair.
        }
    }
    Some(file.source().len())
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
    let start = if target_line == 0 {
        0
    } else {
        text.match_indices('\n').nth(target_line - 1)?.0 + 1
    };
    let mut col = 0;
    for (rel, ch) in text[start..].char_indices() {
        if col == target_utf16 || matches!(ch, '\r' | '\n') {
            return Some(start + rel);
        }
        col += ch.len_utf16();
        if col > target_utf16 {
            return None; // Middle of a UTF-16 surrogate pair.
        }
    }
    Some(text.len())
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
