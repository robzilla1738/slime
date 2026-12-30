//! LSP 3.17 JSON-RPC request/notification server backed by [`slime_db::SlimeDb`].

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use slime_db::{CompletionKind, DocumentSymbol, InlayHintKind, SlimeDb, SymbolKind};
use slime_diagnostics::{Diagnostic, FileId, LabelStyle, Severity, SourceFile, Span};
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
                            ("workspaceSymbolProvider", JsonValue::Bool(true)),
                            (
                                "renameProvider",
                                obj([("prepareProvider", JsonValue::Bool(true))]),
                            ),
                            (
                                "signatureHelpProvider",
                                obj([(
                                    "triggerCharacters",
                                    JsonValue::Array(vec![
                                        JsonValue::String("(".to_string()),
                                        JsonValue::String(",".to_string()),
                                    ]),
                                )]),
                            ),
                            ("inlayHintProvider", JsonValue::Bool(true)),
                            ("documentFormattingProvider", JsonValue::Bool(true)),
                            (
                                "codeActionProvider",
                                obj([(
                                    "codeActionKinds",
                                    JsonValue::Array(vec![
                                        JsonValue::String("quickfix".to_string()),
                                        JsonValue::String("refactor".to_string()),
                                    ]),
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
                        if let Some(fid) = self.file_id_for_uri(uri) {
                            self.line_indexes.borrow_mut().remove(&fid);
                        }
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
            "workspace/symbol" => {
                (self.handle_req(id, params, Self::on_workspace_symbol), false)
            }
            "textDocument/prepareRename" => {
                (self.handle_req(id, params, Self::on_prepare_rename), false)
            }
            "textDocument/rename" => {
                let out = id
                    .map(|rid| match params {
                        Some(p) => match self.on_rename(p) {
                            Ok(val) => vec![rpc_ok(rid, val)],
                            Err(msg) => vec![rpc_error(rid, -32602, &msg)],
                        },
                        None => vec![rpc_error(rid, -32602, "Missing params")],
                    })
                    .unwrap_or_default();
                (out, false)
            }
            "textDocument/signatureHelp" => {
                (self.handle_req(id, params, Self::on_signature_help), false)
            }
            "textDocument/inlayHint" => {
                (self.handle_req(id, params, Self::on_inlay_hint), false)
            }
            "textDocument/completion" => (self.handle_req(id, params, Self::on_completion), false),
            "textDocument/formatting" => (self.handle_req(id, params, Self::on_formatting), false),
            "textDocument/codeAction" => (self.handle_req(id, params, Self::on_code_action), false),
            "textDocument/codeLens" => (self.handle_req(id, params, Self::on_code_lens), false),
            "slime/diagnosticsGrouped"
            | "slime/typeAtPoint"
            | "slime/expansionOrigin"
            | "slime/legalNextCalls"
            | "slime/ownerChain"
            | "slime/capabilityPaths"
            | "slime/affectedTests"
            | "slime/snapshot" => {
                let out = id
                    .map(|rid| match self.unified_query(method, params) {
                        Ok(val) => vec![rpc_ok(rid, val)],
                        Err(msg) => vec![rpc_error(rid, -32602, &msg)],
                    })
                    .unwrap_or_default();
                (out, false)
            }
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
        let range_src = self
            .db
            .resolve_source_file(h.span.file)
            .map(SourceFile::source)
            .unwrap_or(src);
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
            .resolve_source_file(loc.file)
            .map(|sf| self.uri_for_db_path(sf.name(), uri))
            .unwrap_or_else(|| uri.to_string());
        let target_src = self
            .db
            .resolve_source_file(loc.file)
            .map(SourceFile::source)
            .unwrap_or(src);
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
        let locs = self.db.references_cross_pkg(fid, off as u32);
        let items: Vec<JsonValue> = locs
            .into_iter()
            .map(|loc| {
                let target_uri = self
                    .db
                    .resolve_source_file(loc.file)
                    .map(|sf| self.uri_for_db_path(sf.name(), uri))
                    .unwrap_or_else(|| uri.to_string());
                let target_src = self
                    .db
                    .resolve_source_file(loc.file)
                    .map(SourceFile::source)
                    .unwrap_or(src);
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
        let next = self.db.legal_next_calls(fid, off as u32);
        let items: Vec<JsonValue> = next
            .calls
            .into_iter()
            .enumerate()
            .map(|(rank, c)| {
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
                let mut detail_parts = Vec::new();
                if let Some(d) = c.detail {
                    detail_parts.push(d);
                }
                if !c.requires_caps.is_empty() {
                    detail_parts.push(format!("uses {{ {} }}", c.requires_caps.join(", ")));
                }
                if let Some(reason) = c.blocked_reason {
                    detail_parts.push(format!("blocked: {reason}"));
                } else if let Some(warn) = c.alloc_warning {
                    detail_parts.push(warn);
                }
                let sort_prefix = if c.callable_now { "0" } else { "1" };
                let mut map = BTreeMap::from([
                    ("label".to_string(), JsonValue::String(c.label)),
                    ("kind".to_string(), JsonValue::Number(kind as f64)),
                    (
                        "sortText".to_string(),
                        JsonValue::String(format!("{sort_prefix}_{rank:05}")),
                    ),
                ]);
                if !detail_parts.is_empty() {
                    map.insert(
                        "detail".to_string(),
                        JsonValue::String(detail_parts.join(" · ")),
                    );
                }
                JsonValue::Object(map)
            })
            .collect();
        Ok(JsonValue::Array(items))
    }

    fn on_workspace_symbol(&self, params: &JsonValue) -> Result<JsonValue, &'static str> {
        let query = params.get("query").and_then(JsonValue::as_str).unwrap_or("");
        let items: Vec<JsonValue> = self
            .db
            .workspace_symbols(query)
            .into_iter()
            .filter_map(|sym| {
                let sf = self.db.resolve_source_file(sym.file)?;
                let uri = self.uri_for_db_path(&sym.path, &sym.path);
                let mut map = BTreeMap::from([
                    ("name".to_string(), JsonValue::String(sym.name)),
                    ("kind".to_string(), symbol_kind(sym.kind)),
                    (
                        "location".to_string(),
                        obj([
                            ("uri", JsonValue::String(uri)),
                            ("range", span_to_lsp_range(sf, sym.span)),
                        ]),
                    ),
                ]);
                if let Some(container) = sym.container_name {
                    map.insert("containerName".to_string(), JsonValue::String(container));
                }
                Some(JsonValue::Object(map))
            })
            .collect();
        Ok(JsonValue::Array(items))
    }

    fn on_prepare_rename(&self, params: &JsonValue) -> Result<JsonValue, &'static str> {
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
        let Some(target) = self.db.prepare_rename(fid, off as u32) else {
            return Ok(JsonValue::Null);
        };
        Ok(obj([
            ("range", self.span_range(fid, src, target.span)),
            ("placeholder", JsonValue::String(target.placeholder)),
        ]))
    }

    fn on_rename(&self, params: &JsonValue) -> Result<JsonValue, String> {
        let (uri, line, col) = extract_text_pos(params).map_err(str::to_owned)?;
        let new_name = params
            .get("newName")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| "missing newName".to_owned())?;
        let fid = self
            .file_id_for_uri(uri)
            .ok_or_else(|| "document is not open".to_owned())?;
        let src = self
            .db
            .source(fid)
            .ok_or_else(|| "document source missing".to_owned())?;
        let off = self
            .lsp_offset(fid, src, line, col)
            .ok_or_else(|| "position outside document".to_owned())?;
        let plan = self.db.plan_rename(fid, off as u32, new_name)?;
        let mut by_uri: BTreeMap<String, Vec<JsonValue>> = BTreeMap::new();
        for edit in plan.edits {
            let target_uri = self.uri_for_db_path(&edit.path, uri);
            let target_src = self
                .db
                .resolve_source_file(edit.file)
                .map(SourceFile::source)
                .unwrap_or(src);
            by_uri.entry(target_uri).or_default().push(obj([
                ("range", self.span_range(edit.file, target_src, edit.span)),
                ("newText", JsonValue::String(edit.new_text)),
            ]));
        }
        let doc_changes: Vec<JsonValue> = by_uri
            .iter()
            .map(|(doc_uri, edits)| {
                let version = self
                    .open_versions
                    .get(doc_uri)
                    .and_then(|v| *v)
                    .map(|v| JsonValue::Number(f64::from(v)))
                    .unwrap_or(JsonValue::Null);
                obj([
                    (
                        "textDocument",
                        obj([
                            ("uri", JsonValue::String(doc_uri.clone())),
                            ("version", version),
                        ]),
                    ),
                    ("edits", JsonValue::Array(edits.clone())),
                ])
            })
            .collect();
        let changes_map = by_uri
            .into_iter()
            .map(|(k, v)| (k, JsonValue::Array(v)))
            .collect();
        Ok(obj([
            ("changes", JsonValue::Object(changes_map)),
            ("documentChanges", JsonValue::Array(doc_changes)),
        ]))
    }

    fn on_signature_help(&self, params: &JsonValue) -> Result<JsonValue, &'static str> {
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
        let Some(sig) = self.db.signature_help(fid, off as u32) else {
            return Ok(JsonValue::Null);
        };
        let parameters: Vec<JsonValue> = sig
            .parameters
            .into_iter()
            .map(|p| obj([("label", JsonValue::String(p.label))]))
            .collect();
        let mut sig_map = BTreeMap::from([
            ("label".to_string(), JsonValue::String(sig.label)),
            ("parameters".to_string(), JsonValue::Array(parameters)),
        ]);
        if !sig.requires_caps.is_empty() {
            sig_map.insert(
                "documentation".to_string(),
                JsonValue::String(format!("uses {{ {} }}", sig.requires_caps.join(", "))),
            );
        }
        Ok(obj([
            ("signatures", JsonValue::Array(vec![JsonValue::Object(sig_map)])),
            ("activeSignature", JsonValue::Number(0.0)),
            ("activeParameter", JsonValue::Number(sig.active_parameter as f64)),
        ]))
    }

    fn on_inlay_hint(&self, params: &JsonValue) -> Result<JsonValue, &'static str> {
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
        let (start, end) = if let Some(range) = params.get("range") {
            let s = extract_pos(range.get("start"))
                .and_then(|(l, c)| self.lsp_offset(fid, src, l, c))
                .unwrap_or(0);
            let e = extract_pos(range.get("end"))
                .and_then(|(l, c)| self.lsp_offset(fid, src, l, c))
                .unwrap_or(src.len());
            (s as u32, e.max(s) as u32)
        } else {
            (0, src.len() as u32)
        };
        let items: Vec<JsonValue> = self
            .db
            .inlay_hints(fid, Span::new(fid, start, end))
            .into_iter()
            .map(|h| {
                let (line, col) = self.offset_pos(fid, src, h.offset as usize);
                let kind = match h.kind {
                    InlayHintKind::Borrow => 2,
                    InlayHintKind::Cost => 1,
                };
                obj([
                    ("position", pos_json(line, col)),
                    ("label", JsonValue::String(h.label)),
                    ("kind", JsonValue::Number(f64::from(kind))),
                    ("paddingRight", JsonValue::Bool(true)),
                ])
            })
            .collect();
        Ok(JsonValue::Array(items))
    }

    fn unified_query(&self, method: &str, params: Option<&JsonValue>) -> Result<JsonValue, String> {
        let p = params.ok_or_else(|| "missing parameters".to_owned())?;
        let uri = p
            .get("textDocument")
            .and_then(|td| td.get("uri"))
            .and_then(JsonValue::as_str)
            .or_else(|| p.get("uri").and_then(JsonValue::as_str))
            .ok_or_else(|| "missing textDocument.uri".to_owned())?;
        let fid = self
            .file_id_for_uri(uri)
            .ok_or_else(|| "document is not open".to_owned())?;
        let src = self
            .db
            .source(fid)
            .ok_or_else(|| "document source missing".to_owned())?;
        let pos_offset = p
            .get("position")
            .and_then(|pos| extract_pos(Some(pos)))
            .and_then(|(l, c)| self.lsp_offset(fid, src, l, c))
            .map(|o| o as u32);
        let offset = pos_offset.or_else(|| p.get("offset").and_then(JsonValue::as_usize).map(|o| o as u32));
        match method {
            "slime/snapshot" => {
                let digest = self.db.snapshot_digest(fid);
                let diags = self.diagnostics_for_uri(uri, fid);
                Ok(obj([
                    ("schema_version", JsonValue::Number(2.0)),
                    ("uri", JsonValue::String(uri.to_owned())),
                    ("snapshot_digest", digest.map_or(JsonValue::Null, JsonValue::String)),
                    ("error_count", JsonValue::Number(diags.iter().filter(|d| d.is_error()).count() as f64)),
                    ("warning_count", JsonValue::Number(diags.iter().filter(|d| d.severity == Severity::Warning).count() as f64)),
                ]))
            }
            "slime/diagnosticsGrouped" => {
                let diags = self.diagnostics_for_uri(uri, fid);
                let digest = self.db.snapshot_digest(fid);
                let mut sm = slime_diagnostics::SourceMap::new();
                for sf in self.db.source_map().files() {
                    if !sf.name().is_empty() {
                        let _ = sm.add_file_with_id(sf.id(), sf.name().to_owned(), sf.source().to_owned());
                    }
                }
                for sf in slime_db::std_source_map().files() {
                    let _ = sm.add_file_with_id(sf.id(), sf.name().to_owned(), sf.source().to_owned());
                }
                let json = slime_diagnostics::render_diagnostics_grouped_json(
                    &diags,
                    &sm,
                    digest.as_deref(),
                    if diags.iter().any(Diagnostic::is_error) {
                        Some("slime fix --plan")
                    } else {
                        Some("ok")
                    },
                );
                parse_json(&json).map_err(|e| e.to_string())
            }
            "slime/typeAtPoint"
            | "slime/expansionOrigin"
            | "slime/legalNextCalls"
            | "slime/ownerChain"
            | "slime/capabilityPaths"
            | "slime/affectedTests" => unified_query_json(&self.db, fid, method, offset),
            _ => Err(format!("unknown slime query `{method}`")),
        }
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
        let all = self.diagnostics_for_uri(uri, fid);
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
            let lsp_diag = self.diag_to_lsp_resolved(uri, fid, src, diag);
            for sugg in &diag.suggestions {
                let target_fid = if sugg.span.file.is_dummy() {
                    fid
                } else {
                    sugg.span.file
                };
                let verified = self.db.verify_fix_compiles(target_fid, sugg);
                // Safe quickfixes offered to editors must compile/reduce errors before advertising as preferred.
                if sugg.is_safe() && !verified {
                    continue;
                }
                let target_uri = self
                    .db
                    .resolve_source_file(target_fid)
                    .map(|sf| self.uri_for_db_path(sf.name(), uri))
                    .unwrap_or_else(|| uri.to_string());
                let target_src = self
                    .db
                    .resolve_source_file(target_fid)
                    .map(SourceFile::source)
                    .unwrap_or(src);
                let text_edit = obj([
                    ("range", self.span_range(target_fid, target_src, sugg.span)),
                    ("newText", JsonValue::String(sugg.replacement.clone())),
                ]);
                let changes = obj([(target_uri.as_str(), JsonValue::Array(vec![text_edit.clone()]))]);
                let version = self
                    .open_versions
                    .get(&target_uri)
                    .and_then(|v| *v)
                    .map(|v| JsonValue::Number(f64::from(v)))
                    .unwrap_or(JsonValue::Null);
                let doc_changes = JsonValue::Array(vec![obj([
                    (
                        "textDocument",
                        obj([
                            ("uri", JsonValue::String(target_uri.clone())),
                            ("version", version),
                        ]),
                    ),
                    ("edits", JsonValue::Array(vec![text_edit])),
                ])]);
                actions.push(obj([
                    ("title", JsonValue::String(sugg.message.clone())),
                    ("kind", JsonValue::String("quickfix".to_string())),
                    ("isPreferred", JsonValue::Bool(sugg.is_safe() && verified)),
                    ("diagnostics", JsonValue::Array(vec![lsp_diag.clone()])),
                    (
                        "edit",
                        obj([
                            ("changes", changes),
                            ("documentChanges", doc_changes),
                        ]),
                    ),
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

    fn diagnostics_for_uri(&self, uri: &str, fid: FileId) -> Vec<Diagnostic> {
        let src = self.db.source(fid).unwrap_or("");
        let package = file_uri_to_path(uri)
            .filter(|_| self.single_buffer)
            .and_then(|path| slime_pkg::check_buffer(&path, src, self.target));
        package.unwrap_or_else(|| {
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
        })
    }

    fn diag_to_lsp_resolved(&self, fallback_uri: &str, fid: FileId, src: &str, d: &Diagnostic) -> JsonValue {
        let span = d.primary_span().unwrap_or(Span::DUMMY);
        let range = if span.file.is_dummy() {
            obj([("start", pos_json(0, 0)), ("end", pos_json(0, 0))])
        } else if span.file == fid {
            self.span_range(fid, src, span)
        } else if let Some(sf) = self.db.resolve_source_file(span.file) {
            span_to_lsp_range(sf, span)
        } else {
            self.span_range(fid, src, span)
        };
        let related: Vec<JsonValue> = d
            .labels
            .iter()
            .filter(|l| l.style == LabelStyle::Secondary && !l.span.file.is_dummy())
            .map(|l| {
                let (loc_uri, loc_range) = if l.span.file == fid {
                    (fallback_uri.to_owned(), self.span_range(fid, src, l.span))
                } else if let Some(sf) = self.db.resolve_source_file(l.span.file) {
                    (self.uri_for_db_path(sf.name(), fallback_uri), span_to_lsp_range(sf, l.span))
                } else {
                    (fallback_uri.to_owned(), self.span_range(fid, src, l.span))
                };
                obj([
                    (
                        "location",
                        obj([
                            ("uri", JsonValue::String(loc_uri)),
                            ("range", loc_range),
                        ]),
                    ),
                    ("message", JsonValue::String(l.message.clone())),
                ])
            })
            .collect();
        let mut map = build_lsp_diag_map(range, d);
        if !related.is_empty() {
            map.insert("relatedInformation".to_owned(), JsonValue::Array(related));
        }
        JsonValue::Object(map)
    }

    fn publish_diagnostics_for_uri(&self, uri: &str) -> JsonValue {
        let diags = if let Some(fid) = self.file_id_for_uri(uri) {
            let src = self.db.source(fid).unwrap_or("");
            let all = self.diagnostics_for_uri(uri, fid);
            if all.is_empty() {
                Vec::new()
            } else {
                all.into_iter()
                    .map(|d| self.diag_to_lsp_resolved(uri, fid, src, &d))
                    .collect()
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

fn build_lsp_diag_map(range: JsonValue, d: &Diagnostic) -> BTreeMap<String, JsonValue> {
    let severity = match d.severity {
        Severity::Error => 1,
        Severity::Warning => 2,
        Severity::Note | Severity::Help => 3,
    };
    let code_str = d
        .code
        .map(|c| JsonValue::String(c.as_str().to_string()))
        .unwrap_or(JsonValue::Null);
    let data = obj([
        ("schema_version", JsonValue::Number(2.0)),
        ("rule", JsonValue::String(d.rule().to_owned())),
        (
            "notes",
            JsonValue::Array(d.notes.iter().cloned().map(JsonValue::String).collect()),
        ),
        (
            "helps",
            JsonValue::Array(d.helps.iter().cloned().map(JsonValue::String).collect()),
        ),
    ]);
    BTreeMap::from([
        ("range".to_owned(), range),
        ("severity".to_owned(), JsonValue::Number(severity as f64)),
        ("code".to_owned(), code_str),
        ("source".to_owned(), JsonValue::String("slime".to_string())),
        ("message".to_owned(), JsonValue::String(d.message.clone())),
        ("data".to_owned(), data),
    ])
}

fn diag_to_lsp(file: &SourceFile, d: &Diagnostic) -> JsonValue {
    let span = d.primary_span().unwrap_or(Span::DUMMY);
    let range = if span.file.is_dummy() {
        obj([("start", pos_json(0, 0)), ("end", pos_json(0, 0))])
    } else {
        span_to_lsp_range(file, span)
    };
    JsonValue::Object(build_lsp_diag_map(range, d))
}

fn source_offset_to_lsp_pos(file: &SourceFile, byte_offset: usize) -> (usize, usize) {
    file.utf16_pos(u32::try_from(byte_offset).unwrap_or(u32::MAX))
}

fn source_lsp_pos_to_offset(file: &SourceFile, target_line: usize, target_utf16: usize) -> Option<usize> {
    file.offset_from_utf16(target_line, target_utf16)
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

/// Shared schema-v2 JSON serializer for unified T06 queries used by LSP, CLI, and MCP.
pub fn unified_query_json(
    db: &SlimeDb,
    fid: FileId,
    kind: &str,
    offset: Option<u32>,
) -> Result<JsonValue, String> {
    let j_opt = |v: Option<String>| v.map_or(JsonValue::Null, JsonValue::String);
    let j_strs = |xs: Vec<String>| JsonValue::Array(xs.into_iter().map(JsonValue::String).collect());
    let digest = db.snapshot_digest(fid);
    match kind {
        "slime/typeAtPoint" | "type-at-point" => {
            let off = offset.ok_or_else(|| "missing position or offset".to_owned())?;
            Ok(match db.type_at_point(fid, off) {
                Some(t) => obj([
                    ("schema_version", JsonValue::Number(2.0)),
                    ("snapshot_digest", j_opt(digest)),
                    ("label", JsonValue::String(t.label)),
                    ("type", JsonValue::String(t.type_str)),
                    ("origin_kind", JsonValue::String(t.origin_kind.to_owned())),
                    ("attrs", j_strs(t.attrs)),
                    ("declared_uses", j_strs(t.declared_uses)),
                    ("inferred_uses", j_strs(t.inferred_uses)),
                    ("is_copy", JsonValue::Bool(t.is_copy)),
                    ("is_linear", JsonValue::Bool(t.is_linear)),
                    ("is_mut", JsonValue::Bool(t.is_mut)),
                ]),
                None => JsonValue::Null,
            })
        }
        "slime/expansionOrigin" | "expansion-origins" => {
            let off = offset.ok_or_else(|| "missing position or offset".to_owned())?;
            Ok(match db.expansion_origins(fid, off) {
                Some(o) => obj([
                    ("schema_version", JsonValue::Number(2.0)),
                    ("snapshot_digest", j_opt(digest)),
                    ("kind", JsonValue::String(o.kind.to_owned())),
                    ("name", JsonValue::String(o.name)),
                    ("origin_path", j_opt(o.origin_path)),
                    ("generic_params", j_strs(o.generic_params)),
                    ("type_args", j_strs(o.type_args)),
                    ("chain", j_strs(o.chain)),
                ]),
                None => JsonValue::Null,
            })
        }
        "slime/legalNextCalls" | "legal-next-calls" => {
            let info = db.legal_next_calls(fid, offset.unwrap_or(0));
            let calls = info
                .calls
                .into_iter()
                .map(|c| {
                    obj([
                        ("label", JsonValue::String(c.label)),
                        ("detail", j_opt(c.detail)),
                        ("callable_now", JsonValue::Bool(c.callable_now)),
                        ("mutates", JsonValue::Bool(c.mutates)),
                        ("consumes", JsonValue::Bool(c.consumes)),
                        ("requires_caps", j_strs(c.requires_caps)),
                        ("missing_caps", j_strs(c.missing_caps)),
                        ("blocked_reason", j_opt(c.blocked_reason)),
                        ("alloc_warning", j_opt(c.alloc_warning)),
                    ])
                })
                .collect();
            Ok(obj([
                ("schema_version", JsonValue::Number(2.0)),
                ("snapshot_digest", j_opt(digest)),
                ("enclosing_fn", j_opt(info.enclosing_fn)),
                ("available_caps", j_strs(info.available_caps)),
                ("is_no_alloc", JsonValue::Bool(info.is_no_alloc)),
                ("is_gpu", JsonValue::Bool(info.is_gpu)),
                ("calls", JsonValue::Array(calls)),
            ]))
        }
        "slime/ownerChain" | "owner-chain" => {
            let off = offset.ok_or_else(|| "missing position or offset".to_owned())?;
            Ok(match db.owner_chain(fid, off) {
                Some(c) => obj([
                    ("schema_version", JsonValue::Number(2.0)),
                    ("snapshot_digest", j_opt(digest)),
                    ("enclosing_fn", j_opt(c.enclosing_fn)),
                    ("symbol", JsonValue::String(c.symbol)),
                    ("mode", JsonValue::String(c.mode)),
                    ("is_mut", JsonValue::Bool(c.is_mut)),
                    ("is_copy", JsonValue::Bool(c.is_copy)),
                    ("is_linear", JsonValue::Bool(c.is_linear)),
                    ("is_world", JsonValue::Bool(c.is_world)),
                    ("from_sources", j_strs(c.from_sources)),
                    ("return_from", j_strs(c.return_from)),
                    ("chain", j_strs(c.chain)),
                ]),
                None => JsonValue::Null,
            })
        }
        "slime/capabilityPaths" | "capability-paths" => {
            let paths = db
                .capability_paths(fid, offset)
                .into_iter()
                .map(|cp| {
                    obj([
                        ("function", JsonValue::String(cp.function)),
                        ("capability", JsonValue::String(cp.capability)),
                        ("declared", JsonValue::Bool(cp.declared)),
                        ("missing", JsonValue::Bool(cp.missing)),
                        ("grant_hint", JsonValue::String(cp.grant_hint.to_owned())),
                        ("path", j_strs(cp.path)),
                    ])
                })
                .collect();
            Ok(obj([
                ("schema_version", JsonValue::Number(2.0)),
                ("snapshot_digest", j_opt(digest)),
                ("paths", JsonValue::Array(paths)),
            ]))
        }
        "slime/affectedTests" | "affected-tests" => {
            let info = db.minimal_rebuild_and_tests(fid, None);
            Ok(obj([
                ("schema_version", JsonValue::Number(2.0)),
                ("snapshot_digest", j_opt(info.snapshot_digest)),
                ("direct_callers", j_strs(info.direct_callers)),
                ("affected_tests", j_strs(info.affected_tests)),
                ("all_tests", j_strs(info.all_tests)),
                ("dependent_packages", j_strs(info.dependent_packages)),
            ]))
        }
        _ => Err(format!("unknown slime query `{kind}`")),
    }
}
