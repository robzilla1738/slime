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
type LintHook = Box<dyn Fn(&str) -> Result<JsonValue, String>>;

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
    lint_hook: Option<LintHook>,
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
            lint_hook: None,
            initialized: false,
            shutdown_requested: false,
        }
    }

    /// Installs an optional host callback executing Slime lint rules for `slime/lint`.
    pub fn set_lint_hook(&mut self, hook: impl Fn(&str) -> Result<JsonValue, String> + 'static) {
        self.lint_hook = Some(Box::new(hook));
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
                                        JsonValue::String("refactor.extract".to_string()),
                                        JsonValue::String("refactor.inline".to_string()),
                                        JsonValue::String("refactor.rewrite".to_string()),
                                        JsonValue::String("source.organizeImports".to_string()),
                                    ]),
                                )]),
                            ),
                            (
                                "executeCommandProvider",
                                obj([(
                                    "commands",
                                    JsonValue::Array(
                                        [
                                            "slime.extractFunction",
                                            "slime.inline",
                                            "slime.organizeImports",
                                            "slime.moveModule",
                                            "slime.moveMethod",
                                            "slime.addMatchArms",
                                            "slime.migrateApi",
                                            "slime.explainType",
                                            "slime.testExplorer",
                                            "slime.profileFunction",
                                            "slime.debugSession",
                                        ]
                                        .into_iter()
                                        .map(|s| JsonValue::String(s.to_string()))
                                        .collect(),
                                    ),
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
            "workspace/executeCommand" => {
                let out = id
                    .map(|rid| match self.on_execute_command(params) {
                        Ok(val) => vec![rpc_ok(rid, val)],
                        Err(msg) => vec![rpc_error(rid, -32602, &msg)],
                    })
                    .unwrap_or_default();
                (out, false)
            }
            "slime/diagnosticsGrouped"
            | "slime/typeAtPoint"
            | "slime/explainType"
            | "slime/expansionOrigin"
            | "slime/legalNextCalls"
            | "slime/ownerChain"
            | "slime/capabilityPaths"
            | "slime/affectedTests"
            | "slime/snapshot"
            | "slime/refactorPreview"
            | "slime/applyRefactor"
            | "slime/lint"
            | "slime/testExplorer"
            | "slime/profile"
            | "slime/debugConfig"
            | "slime/inspectKernel" => {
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
            .unwrap_or(slime_syntax::Edition::V05);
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
            let edition = slime_pkg::Manifest::source_edition(&path).unwrap_or(slime_syntax::Edition::V05);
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

    fn doc_change_json(&self, uri: &str, edits: Vec<JsonValue>) -> JsonValue {
        let version = self
            .open_versions
            .get(uri)
            .and_then(|v| *v)
            .map_or(JsonValue::Null, |v| JsonValue::Number(f64::from(v)));
        let td = crate::json::ObjBuilder::new()
            .s("uri", uri)
            .val("version", version)
            .build();
        crate::json::ObjBuilder::new()
            .val("textDocument", td)
            .val("edits", JsonValue::Array(edits))
            .build()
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
                let loc = crate::json::ObjBuilder::new()
                    .str("uri", uri)
                    .val("range", span_to_lsp_range(sf, sym.span))
                    .build();
                let mut b = crate::json::ObjBuilder::new()
                    .str("name", sym.name)
                    .val("kind", symbol_kind(sym.kind))
                    .val("location", loc);
                if let Some(container) = sym.container_name {
                    b = b.str("containerName", container);
                }
                Some(b.build())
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
        Ok(crate::json::ObjBuilder::new()
            .val("range", self.span_range(fid, src, target.span))
            .str("placeholder", target.placeholder)
            .build())
    }

    fn on_rename(&self, params: &JsonValue) -> Result<JsonValue, String> {
        let (uri, line, col) = extract_text_pos(params).map_err(str::to_owned)?;
        if let Some(expected_ver) = params
            .get("expectedVersion")
            .or_else(|| params.get("textDocument").and_then(|td| td.get("version")))
            .and_then(JsonValue::as_u64)
        {
            if let Some(Some(actual_ver)) = self.open_versions.get(uri) {
                if i64::from(*actual_ver) != expected_ver as i64 {
                    return Err(format!(
                        "stale editor version for `{uri}`: expected {expected_ver}, open version is {actual_ver}"
                    ));
                }
            }
        }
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
            by_uri.entry(target_uri).or_default().push(
                crate::json::ObjBuilder::new()
                    .val("range", self.span_range(edit.file, target_src, edit.span))
                    .str("newText", edit.new_text)
                    .build(),
            );
        }
        let doc_changes: Vec<JsonValue> = by_uri
            .iter()
            .map(|(doc_uri, edits)| self.doc_change_json(doc_uri, edits.clone()))
            .collect();
        let changes_map = by_uri
            .into_iter()
            .map(|(k, v)| (k, JsonValue::Array(v)))
            .collect();
        Ok(crate::json::ObjBuilder::new()
            .val("changes", JsonValue::Object(changes_map))
            .val("documentChanges", JsonValue::Array(doc_changes))
            .build())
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
            .map(|p| crate::json::ObjBuilder::new().str("label", p.label).build())
            .collect();
        let mut sig_b = crate::json::ObjBuilder::new()
            .str("label", sig.label)
            .val("parameters", JsonValue::Array(parameters));
        if !sig.requires_caps.is_empty() {
            sig_b = sig_b.str("documentation", format!("uses {{ {} }}", sig.requires_caps.join(", ")));
        }
        Ok(crate::json::ObjBuilder::new()
            .val("signatures", JsonValue::Array(vec![sig_b.build()]))
            .n("activeSignature", 0.0)
            .n("activeParameter", sig.active_parameter as f64)
            .build())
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
                crate::json::ObjBuilder::new()
                    .val("position", pos_json(line, col))
                    .str("label", h.label)
                    .n("kind", f64::from(kind))
                    .b("paddingRight", true)
                    .build()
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
                let sm = self.db.full_source_map();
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
            "slime/explainType" => {
                let off = offset.unwrap_or(0);
                match self.db.explain_inferred_type(fid, off) {
                    Some(ex) => Ok(crate::json::ObjBuilder::new()
                        .n("schema_version", 2.0)
                        .str("label", ex.label)
                        .str("type", ex.type_str)
                        .str("rule", ex.rule)
                        .strs("reasons", ex.reasons)
                        .strs("declared_uses", ex.declared_uses)
                        .strs("inferred_uses", ex.inferred_uses)
                        .str("borrow_mode", ex.borrow_mode)
                        .b("is_copy", ex.is_copy)
                        .b("is_linear", ex.is_linear)
                        .b("is_no_alloc", ex.is_no_alloc)
                        .n("traps", ex.traps as f64)
                        .n("allocs", ex.allocs as f64)
                        .build()),
                    None => Ok(JsonValue::Null),
                }
            }
            "slime/refactorPreview" | "slime/applyRefactor" => {
                if let Some(JsonValue::Object(exp_vers)) = p.get("expectedVersions") {
                    for (doc_uri, v) in exp_vers {
                        if let Some(want) = v.as_u64() {
                            if let Some(Some(actual)) = self.open_versions.get(doc_uri) {
                                if i64::from(*actual) != want as i64 {
                                    return Err(format!(
                                        "stale editor version for `{doc_uri}`: expected {want}, open version is {actual}"
                                    ));
                                }
                            }
                        }
                    }
                }
                let kind = p
                    .get("kind")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| "missing refactor `kind`".to_owned())?;
                let plan = self.build_refactor_plan(fid, src, kind, p, offset)?;
                let apply = method == "slime/applyRefactor";
                if apply {
                    let expected_sha = match p.get("expectedSha256") {
                        Some(JsonValue::Object(m)) => Some(
                            m.iter()
                                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                                .collect::<BTreeMap<_, _>>(),
                        ),
                        _ => None,
                    };
                    slime_db::apply_refactor_plan_checked(&plan, expected_sha.as_ref())?;
                }
                Ok(self.refactor_plan_to_json(uri, fid, src, &plan, apply))
            }
            "slime/lint" => {
                let raw = self.db.file_path(fid).unwrap_or(uri);
                let resolved = file_uri_to_path(raw)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| raw.to_owned());
                if let Some(hook) = &self.lint_hook {
                    hook(&resolved)
                } else {
                    Ok(obj([
                        ("schema_version", JsonValue::Number(1.0)),
                        ("rules_source", JsonValue::String("packages/slime_lints/src/lib.slime".to_owned())),
                        ("findings", JsonValue::Array(Vec::new())),
                    ]))
                }
            }
            "slime/testExplorer" => {
                let tests = self
                    .db
                    .test_explorer(Some(fid))
                    .into_iter()
                    .map(|t| {
                        crate::json::ObjBuilder::new()
                            .str("name", t.name)
                            .str("path", t.path)
                            .n("line", t.line as f64)
                            .strs("needs", t.needs)
                            .b("isProperty", t.is_property)
                            .b("hasReplay", t.has_replay)
                            .build()
                    })
                    .collect();
                Ok(obj([("tests", JsonValue::Array(tests))]))
            }
            "slime/profile" => {
                let fns = self
                    .db
                    .profile_summary(fid)
                    .into_iter()
                    .map(|f| {
                        crate::json::ObjBuilder::new()
                            .str("function", f.fn_name)
                            .n("line", f.line as f64)
                            .n("traps", f.traps as f64)
                            .n("allocs", f.allocs as f64)
                            .b("noAlloc", f.is_no_alloc)
                            .s("growth", f.growth)
                            .n("lineCount", f.line_count as f64)
                            .n("maxNesting", f.max_nesting as f64)
                            .build()
                    })
                    .collect();
                Ok(obj([("functions", JsonValue::Array(fns))]))
            }
            "slime/debugConfig" => Ok(self.resolve_debug_config(fid, uri, p, offset)),
            "slime/inspectKernel" => self.inspect_kernel_json(fid, uri, p, offset),
            "slime/typeAtPoint"
            | "slime/expansionOrigin"
            | "slime/legalNextCalls"
            | "slime/ownerChain"
            | "slime/capabilityPaths"
            | "slime/affectedTests" => unified_query_json(&self.db, fid, method, offset),
            _ => Err(format!("unknown slime query `{method}`")),
        }
    }

    fn resolve_debug_config(
        &self,
        fid: FileId,
        uri: &str,
        params: &JsonValue,
        offset: Option<u32>,
    ) -> JsonValue {
        let raw_path = self.db.file_path(fid).unwrap_or(uri);
        let doc_path = file_uri_to_path(raw_path).unwrap_or_else(|| PathBuf::from(raw_path));
        let manifest_info = slime_pkg::Manifest::for_source(&doc_path).ok().flatten();
        let workspace_root = manifest_info
            .as_ref()
            .map(|(dir, _)| dir.clone())
            .or_else(|| doc_path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        let target = params
            .get("target")
            .and_then(JsonValue::as_str)
            .filter(|t| matches!(*t, "native" | "web"))
            .unwrap_or(match self.target {
                TargetKind::Web => "web",
                TargetKind::Native => "native",
            });
        let doc_canon = doc_path.canonicalize().ok();
        let (package_name, manifest_path, entry_path, entry_kind, target_name) =
            if let Some((pkg_dir, manifest)) = &manifest_info {
                let pkg_name = manifest.package.as_ref().map(|p| p.name.clone());
                let manifest_file = pkg_dir.join("slime.toml");
                let matches_doc = |rel: &Path| {
                    let cand = pkg_dir.join(rel);
                    cand == doc_path
                        || (doc_canon.is_some() && cand.canonicalize().ok() == doc_canon)
                };
                let requested = params.get("entry").and_then(JsonValue::as_str);
                let chosen_bin = requested
                    .and_then(|name| manifest.bins.iter().find(|b| b.name == name))
                    .or_else(|| manifest.bins.iter().find(|b| matches_doc(&b.path)))
                    .or_else(|| manifest.bins.first());
                if let Some(bin) = chosen_bin {
                    (
                        pkg_name,
                        Some(manifest_file),
                        pkg_dir.join(&bin.path),
                        "bin",
                        Some(bin.name.clone()),
                    )
                } else if let Some(lib) = manifest.lib.as_ref().filter(|l| matches_doc(&l.path) || manifest.bins.is_empty()) {
                    (
                        pkg_name,
                        Some(manifest_file),
                        pkg_dir.join(&lib.path),
                        "lib",
                        manifest.package.as_ref().map(|p| p.name.clone()),
                    )
                } else {
                    (
                        pkg_name,
                        Some(manifest_file),
                        doc_path.clone(),
                        "file",
                        doc_path.file_stem().map(|s| s.to_string_lossy().into_owned()),
                    )
                }
            } else {
                (
                    None,
                    None,
                    doc_path.clone(),
                    "file",
                    doc_path.file_stem().map(|s| s.to_string_lossy().into_owned()),
                )
            };

        let bin_stem = target_name
            .clone()
            .or_else(|| package_name.clone())
            .or_else(|| entry_path.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "app".to_owned());
        let exe_name = if cfg!(windows) && target == "native" {
            format!("{bin_stem}.exe")
        } else if target == "web" {
            format!("{bin_stem}.wasm")
        } else {
            bin_stem.clone()
        };
        let candidates = [
            workspace_root.join("dist").join(&exe_name),
            workspace_root.join("target/debug").join(&exe_name),
            workspace_root.join("target/release").join(&exe_name),
            workspace_root.join("build").join(&exe_name),
        ];
        let found_binary = candidates.iter().find(|p| p.is_file()).cloned();
        let binary_exists = found_binary.is_some();
        let binary_path = found_binary.unwrap_or_else(|| candidates[0].clone());

        let requested_fn = params
            .get("fn")
            .or_else(|| params.get("function"))
            .and_then(JsonValue::as_str)
            .map(str::to_owned);
        let requested_kernel = params
            .get("gpuKernel")
            .and_then(JsonValue::as_str)
            .map(str::to_owned);
        let kernel = self
            .db
            .inspect_kernels(fid, requested_kernel.as_deref(), offset)
            .ok()
            .and_then(|list| list.into_iter().next());
        let gpu_kernel = requested_kernel.or_else(|| kernel.as_ref().map(|k| k.name.clone()));
        let workgroups = params
            .get("workgroups")
            .and_then(JsonValue::as_str)
            .map(str::to_owned)
            .or_else(|| {
                kernel
                    .as_ref()
                    .and_then(|k| k.workgroup_size)
                    .map(|[x, y, z]| format!("{x},{y},{z}"))
            });

        let entry_str = entry_path.to_string_lossy().into_owned();
        let mut args = vec![
            JsonValue::String("dap".to_owned()),
            JsonValue::String("--live".to_owned()),
            JsonValue::String(entry_str.clone()),
        ];
        if let Some(ref f) = requested_fn {
            args.push(JsonValue::String("--fn".to_owned()));
            args.push(JsonValue::String(f.clone()));
        }
        if let Some(ref gk) = gpu_kernel {
            args.push(JsonValue::String("--gpu-kernel".to_owned()));
            args.push(JsonValue::String(gk.clone()));
            if let Some(ref wg) = workgroups {
                args.push(JsonValue::String("--workgroups".to_owned()));
                args.push(JsonValue::String(wg.clone()));
            }
        }
        let label = target_name
            .as_deref()
            .map(|n| format!("Debug {n} ({entry_kind}, {target})"))
            .unwrap_or_else(|| format!("Debug {entry_str}"));

        crate::json::ObjBuilder::new()
            .s("type", "slime")
            .s("request", "launch")
            .str("name", label)
            .s("program", "slime")
            .str("cwd", workspace_root.to_string_lossy().into_owned())
            .opt("package", package_name)
            .opt("manifestPath", manifest_path.map(|p| p.to_string_lossy().into_owned()))
            .s("target", target)
            .str("entry", entry_str)
            .s("entryKind", entry_kind)
            .opt("targetName", target_name)
            .str("binaryPath", binary_path.to_string_lossy().into_owned())
            .b("binaryExists", binary_exists)
            .opt("fn", requested_fn)
            .opt("gpuKernel", gpu_kernel)
            .opt("workgroups", workgroups)
            .val("args", JsonValue::Array(args))
            .build()
    }

    fn inspect_kernel_json(
        &self,
        fid: FileId,
        uri: &str,
        params: &JsonValue,
        offset: Option<u32>,
    ) -> Result<JsonValue, String> {
        let filter = params
            .get("kernel")
            .or_else(|| params.get("name"))
            .or_else(|| params.get("function"))
            .and_then(JsonValue::as_str);
        let src = self.db.source(fid).unwrap_or("");
        let target = match self.target {
            TargetKind::Web => "web",
            TargetKind::Native => "native",
        };
        let (kernels, errors) = match self.db.inspect_kernels(fid, filter, offset) {
            Ok(list) => (list, Vec::new()),
            Err(errs) => (Vec::new(), errs),
        };
        let items: Vec<JsonValue> = kernels
            .into_iter()
            .map(|k| {
                let params_json: Vec<JsonValue> = k
                    .params
                    .into_iter()
                    .map(|p| {
                        crate::json::ObjBuilder::new()
                            .str("name", p.name)
                            .str("type", p.ty)
                            .b("mutable", p.mutable)
                            .opt("binding", p.binding)
                            .build()
                    })
                    .collect();
                let bindings_json: Vec<JsonValue> = k
                    .bindings
                    .into_iter()
                    .map(|b| {
                        crate::json::ObjBuilder::new()
                            .str("name", b.name)
                            .n("group", f64::from(b.group))
                            .n("binding", f64::from(b.binding))
                            .str("space", b.space)
                            .str("type", b.ty)
                            .opt("sourceTable", b.source_table)
                            .opt("sourceColumn", b.source_column)
                            .b("overridden", b.overridden)
                            .build()
                    })
                    .collect();
                let structs_json: Vec<JsonValue> = k
                    .structs
                    .into_iter()
                    .map(|s| {
                        let fields_json: Vec<JsonValue> = s
                            .fields
                            .into_iter()
                            .map(|f| {
                                crate::json::ObjBuilder::new()
                                    .str("name", f.name)
                                    .str("type", f.ty)
                                    .opt("binding", f.binding)
                                    .build()
                            })
                            .collect();
                        crate::json::ObjBuilder::new()
                            .str("name", s.name)
                            .b("isCopy", s.is_copy)
                            .val("fields", JsonValue::Array(fields_json))
                            .build()
                    })
                    .collect();
                let soa_json: Vec<JsonValue> = k
                    .soa_columns
                    .into_iter()
                    .map(|c| {
                        crate::json::ObjBuilder::new()
                            .str("tableName", c.table_name)
                            .str("columnName", c.column_name)
                            .str("elemType", c.elem_ty)
                            .val(
                                "vertexLocation",
                                c.vertex_location
                                    .map_or(JsonValue::Null, |v| JsonValue::Number(f64::from(v))),
                            )
                            .b("referenced", c.referenced)
                            .build()
                    })
                    .collect();
                let wg_json = k.workgroup_size.map_or(JsonValue::Null, |[x, y, z]| {
                    JsonValue::Array(vec![
                        JsonValue::Number(f64::from(x)),
                        JsonValue::Number(f64::from(y)),
                        JsonValue::Number(f64::from(z)),
                    ])
                });
                let pw_json = k.pointwise.map_or(JsonValue::Null, |pw| {
                    crate::json::ObjBuilder::new()
                        .n("width", f64::from(pw.width))
                        .strs("inputs", pw.inputs)
                        .str("output", pw.output)
                        .str("count", pw.count)
                        .build()
                });
                let range_json = k
                    .span
                    .map_or(JsonValue::Null, |sp| self.span_range(fid, src, sp));
                crate::json::ObjBuilder::new()
                    .str("name", k.name)
                    .str("stage", k.stage)
                    .str("signature", k.signature)
                    .val("range", range_json)
                    .val("workgroupSize", wg_json)
                    .val("params", JsonValue::Array(params_json))
                    .val(
                        "return",
                        crate::json::ObjBuilder::new()
                            .str("type", k.return_ty)
                            .opt("binding", k.return_binding)
                            .build(),
                    )
                    .val("bindings", JsonValue::Array(bindings_json))
                    .val("structs", JsonValue::Array(structs_json))
                    .val("soaColumns", JsonValue::Array(soa_json))
                    .n("usedColumns", k.used_columns as f64)
                    .n("prunedColumns", k.pruned_columns as f64)
                    .val("pointwise", pw_json)
                    .build()
            })
            .collect();
        Ok(crate::json::ObjBuilder::new()
            .n("schema_version", 1.0)
            .s("uri", uri)
            .s("target", target)
            .val("kernels", JsonValue::Array(items))
            .strs("errors", errors)
            .build())
    }

    fn build_refactor_plan(
        &self,
        fid: FileId,
        src: &str,
        kind: &str,
        p: &JsonValue,
        offset: Option<u32>,
    ) -> Result<slime_db::RefactorPlan, String> {
        match kind {
            "organize-imports" => self.db.plan_organize_imports(fid),
            "add-match-arms" => self.db.plan_missing_match_arms(fid, offset.unwrap_or(0)),
            "inline" => self.db.plan_inline(
                fid,
                offset.unwrap_or(0),
                matches!(p.get("removeDef"), Some(JsonValue::Bool(true))),
            ),
            "extract-fn" => {
                let (s, e) = if let Some(range) = p.get("range") {
                    let st = extract_pos(range.get("start"))
                        .and_then(|(l, c)| self.lsp_offset(fid, src, l, c))
                        .ok_or("invalid extract range start")? as u32;
                    let en = extract_pos(range.get("end"))
                        .and_then(|(l, c)| self.lsp_offset(fid, src, l, c))
                        .ok_or("invalid extract range end")? as u32;
                    (st, en)
                } else {
                    (
                        offset.ok_or("extract-fn requires offset or range")?,
                        p.get("endOffset")
                            .and_then(JsonValue::as_u64)
                            .ok_or("extract-fn requires endOffset or range")? as u32,
                    )
                };
                let new_name = p
                    .get("name")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("extracted_fn");
                self.db.plan_extract_function(fid, s, e, new_name)
            }
            "move-module" => {
                let to = p
                    .get("to")
                    .and_then(JsonValue::as_str)
                    .ok_or("move-module requires `to`")?;
                self.db.plan_move_module(fid, to)
            }
            "move-method" => {
                let to = p
                    .get("to")
                    .and_then(JsonValue::as_str)
                    .ok_or("move-method requires `to`")?;
                let target_type = p.get("targetType").and_then(JsonValue::as_str);
                self.db
                    .plan_move_method(fid, offset.unwrap_or(0), to, target_type)
            }
            other => Err(format!("unknown refactor kind `{other}`")),
        }
    }

    fn refactor_plan_to_json(
        &self,
        fallback_uri: &str,
        fallback_fid: FileId,
        fallback_src: &str,
        plan: &slime_db::RefactorPlan,
        applied: bool,
    ) -> JsonValue {
        let mut by_uri: BTreeMap<String, Vec<JsonValue>> = BTreeMap::new();
        for edit in &plan.edits {
            let target_uri = self.uri_for_db_path(&edit.path, fallback_uri);
            let target_src = self
                .db
                .resolve_source_file(edit.file)
                .map(SourceFile::source)
                .unwrap_or(fallback_src);
            by_uri.entry(target_uri).or_default().push(
                crate::json::ObjBuilder::new()
                    .val("range", self.span_range(edit.file, target_src, edit.span))
                    .str("newText", edit.new_text.clone())
                    .build(),
            );
        }
        let _ = fallback_fid;
        let doc_changes: Vec<JsonValue> = by_uri
            .iter()
            .map(|(u, es)| self.doc_change_json(u, es.clone()))
            .collect();
        let changes_map = by_uri
            .into_iter()
            .map(|(k, v)| (k, JsonValue::Array(v)))
            .collect();
        let edit_obj = crate::json::ObjBuilder::new()
            .val("changes", JsonValue::Object(changes_map))
            .val("documentChanges", JsonValue::Array(doc_changes))
            .build();
        let hashes = plan
            .file_sha256
            .iter()
            .map(|(k, v)| (k.clone(), JsonValue::String(v.clone())))
            .collect();
        crate::json::ObjBuilder::new()
            .str("kind", plan.kind.clone())
            .str("summary", plan.summary.clone())
            .b("applied", applied)
            .val("fileSha256", JsonValue::Object(hashes))
            .strs("impactedPackages", plan.impacted_packages.clone())
            .strs("untouchedPackages", plan.untouched_packages.clone())
            .str("previewDiff", plan.preview_diff.clone())
            .val("edit", edit_obj)
            .build()
    }

    fn on_execute_command(&self, params: Option<&JsonValue>) -> Result<JsonValue, String> {
        let p = params.ok_or("missing executeCommand params")?;
        let cmd = p
            .get("command")
            .and_then(JsonValue::as_str)
            .ok_or("missing command")?;
        let args = p.get("arguments").and_then(JsonValue::as_array);
        let first_uri = args
            .and_then(|a| a.first())
            .and_then(JsonValue::as_str)
            .ok_or("command requires document URI as first argument")?;
        let req = crate::json::ObjBuilder::new()
            .s("uri", first_uri)
            .build();
        match cmd {
            "slime.explainType" => self.unified_query("slime/explainType", Some(&req)),
            "slime.testExplorer" => self.unified_query("slime/testExplorer", Some(&req)),
            "slime.profileFunction" => self.unified_query("slime/profile", Some(&req)),
            "slime.debugSession" => self.unified_query("slime/debugConfig", Some(&req)),
            "slime.organizeImports" => {
                let mut m = BTreeMap::from([
                    ("uri".to_owned(), JsonValue::String(first_uri.to_owned())),
                    ("kind".to_owned(), JsonValue::String("organize-imports".to_owned())),
                ]);
                let _ = &mut m;
                self.unified_query("slime/refactorPreview", Some(&JsonValue::Object(m)))
            }
            "slime.addMatchArms" | "slime.inline" | "slime.extractFunction" | "slime.moveModule" | "slime.moveMethod" => {
                let kind = match cmd {
                    "slime.addMatchArms" => "add-match-arms",
                    "slime.inline" => "inline",
                    "slime.extractFunction" => "extract-fn",
                    "slime.moveModule" => "move-module",
                    _ => "move-method",
                };
                let mut m = BTreeMap::from([
                    ("uri".to_owned(), JsonValue::String(first_uri.to_owned())),
                    ("kind".to_owned(), JsonValue::String(kind.to_owned())),
                ]);
                if let Some(pos) = args.and_then(|a| a.get(1)) {
                    m.insert("position".to_owned(), pos.clone());
                }
                if let Some(extra) = args.and_then(|a| a.get(2)).and_then(JsonValue::as_str) {
                    if kind == "extract-fn" {
                        m.insert("name".to_owned(), JsonValue::String(extra.to_owned()));
                    } else {
                        m.insert("to".to_owned(), JsonValue::String(extra.to_owned()));
                    }
                }
                self.unified_query("slime/refactorPreview", Some(&JsonValue::Object(m)))
            }
            other => Err(format!("unknown command `{other}`")),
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
        let (wants_quickfix, wants_refactor) = if let Some(only) = params
            .get("context")
            .and_then(|c| c.get("only"))
            .and_then(JsonValue::as_array)
        {
            if only.is_empty() {
                (true, true)
            } else {
                let qf = only.iter().any(|k| {
                    k.as_str()
                        .is_some_and(|s| s == "quickfix" || s.starts_with("quickfix.") || s.is_empty())
                });
                let rf = only.iter().any(|k| {
                    k.as_str().is_some_and(|s| {
                        s == "refactor"
                            || s.starts_with("refactor.")
                            || s == "source"
                            || s.starts_with("source.")
                    })
                });
                if !qf && !rf {
                    return Ok(JsonValue::Array(Vec::new()));
                }
                (qf, rf)
            }
        } else {
            (true, true)
        };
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
        for diag in all.iter().filter(|_| wants_quickfix) {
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
                let is_operand_cast = sugg.message.starts_with("convert right operand to `")
                    || sugg.message.starts_with("convert left operand to `");
                // Safe quickfixes and binary-op numeric casts must compile cleanly before offer.
                if (sugg.is_safe() || is_operand_cast) && !verified {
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
                let changes = crate::json::ObjBuilder::new()
                    .val(&target_uri, JsonValue::Array(vec![text_edit.clone()]))
                    .build();
                let doc_changes = JsonValue::Array(vec![self.doc_change_json(&target_uri, vec![text_edit])]);
                let edit = crate::json::ObjBuilder::new()
                    .val("changes", changes)
                    .val("documentChanges", doc_changes)
                    .build();
                actions.push(
                    crate::json::ObjBuilder::new()
                        .str("title", sugg.message.clone())
                        .s("kind", "quickfix")
                        .b("isPreferred", (sugg.is_safe() || is_operand_cast) && verified)
                        .val("diagnostics", JsonValue::Array(vec![lsp_diag.clone()]))
                        .val("edit", edit)
                        .build(),
                );
            }
        }
        if wants_refactor {
            if let Ok(plan) = self.db.plan_organize_imports(fid) {
                if !plan.edits.is_empty() {
                    let preview = self.refactor_plan_to_json(uri, fid, src, &plan, false);
                    if let Some(edit) = preview.get("edit").cloned() {
                        actions.push(
                            crate::json::ObjBuilder::new()
                                .s("title", "Organize imports")
                                .s("kind", "source.organizeImports")
                                .val("edit", edit)
                                .build(),
                        );
                    }
                }
            }
            if let Ok(plan) = self.db.plan_missing_match_arms(fid, req_start as u32) {
                if !plan.edits.is_empty() {
                    let preview = self.refactor_plan_to_json(uri, fid, src, &plan, false);
                    if let Some(edit) = preview.get("edit").cloned() {
                        actions.push(
                            crate::json::ObjBuilder::new()
                                .str("title", plan.summary)
                                .s("kind", "refactor.rewrite")
                                .val("edit", edit)
                                .build(),
                        );
                    }
                }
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

/// Percent-encodes a filesystem path as a `file://` URI.
pub fn path_to_file_uri(path: &Path) -> String {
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
#[inline(never)]
pub fn unified_query_json(
    db: &SlimeDb,
    fid: FileId,
    kind: &str,
    offset: Option<u32>,
) -> Result<JsonValue, String> {
    use crate::json::ObjBuilder;
    let base = || {
        ObjBuilder::new()
            .n("schema_version", 2.0)
            .opt("snapshot_digest", db.snapshot_digest(fid))
    };
    match kind {
        "slime/typeAtPoint" | "type-at-point" => {
            let off = offset.ok_or_else(|| "missing position or offset".to_owned())?;
            Ok(match db.type_at_point(fid, off) {
                Some(t) => base()
                    .str("label", t.label)
                    .str("type", t.type_str)
                    .s("origin_kind", t.origin_kind)
                    .strs("attrs", t.attrs)
                    .strs("declared_uses", t.declared_uses)
                    .strs("inferred_uses", t.inferred_uses)
                    .b("is_copy", t.is_copy)
                    .b("is_linear", t.is_linear)
                    .b("is_mut", t.is_mut)
                    .build(),
                None => JsonValue::Null,
            })
        }
        "slime/expansionOrigin" | "expansion-origins" => {
            let off = offset.ok_or_else(|| "missing position or offset".to_owned())?;
            Ok(match db.expansion_origins(fid, off) {
                Some(o) => base()
                    .s("kind", o.kind)
                    .str("name", o.name)
                    .opt("origin_path", o.origin_path)
                    .strs("generic_params", o.generic_params)
                    .strs("type_args", o.type_args)
                    .strs("chain", o.chain)
                    .build(),
                None => JsonValue::Null,
            })
        }
        "slime/legalNextCalls" | "legal-next-calls" => {
            let info = db.legal_next_calls(fid, offset.unwrap_or(0));
            let calls = info
                .calls
                .into_iter()
                .map(|c| {
                    ObjBuilder::new()
                        .str("label", c.label)
                        .opt("detail", c.detail)
                        .b("callable_now", c.callable_now)
                        .b("mutates", c.mutates)
                        .b("consumes", c.consumes)
                        .strs("requires_caps", c.requires_caps)
                        .strs("missing_caps", c.missing_caps)
                        .opt("blocked_reason", c.blocked_reason)
                        .opt("alloc_warning", c.alloc_warning)
                        .build()
                })
                .collect();
            Ok(base()
                .opt("enclosing_fn", info.enclosing_fn)
                .strs("available_caps", info.available_caps)
                .b("is_no_alloc", info.is_no_alloc)
                .b("is_gpu", info.is_gpu)
                .val("calls", JsonValue::Array(calls))
                .build())
        }
        "slime/ownerChain" | "owner-chain" => {
            let off = offset.ok_or_else(|| "missing position or offset".to_owned())?;
            Ok(match db.owner_chain(fid, off) {
                Some(c) => base()
                    .opt("enclosing_fn", c.enclosing_fn)
                    .str("symbol", c.symbol)
                    .str("mode", c.mode)
                    .b("is_mut", c.is_mut)
                    .b("is_copy", c.is_copy)
                    .b("is_linear", c.is_linear)
                    .b("is_world", c.is_world)
                    .strs("from_sources", c.from_sources)
                    .strs("return_from", c.return_from)
                    .strs("chain", c.chain)
                    .build(),
                None => JsonValue::Null,
            })
        }
        "slime/capabilityPaths" | "capability-paths" => {
            let paths = db
                .capability_paths(fid, offset)
                .into_iter()
                .map(|cp| {
                    ObjBuilder::new()
                        .str("function", cp.function)
                        .str("capability", cp.capability)
                        .b("declared", cp.declared)
                        .b("missing", cp.missing)
                        .s("grant_hint", cp.grant_hint)
                        .strs("path", cp.path)
                        .build()
                })
                .collect();
            Ok(base().val("paths", JsonValue::Array(paths)).build())
        }
        "slime/affectedTests" | "affected-tests" => {
            let info = db.minimal_rebuild_and_tests_at(fid, offset);
            Ok(ObjBuilder::new()
                .n("schema_version", 2.0)
                .opt("snapshot_digest", info.snapshot_digest)
                .strs("direct_callers", info.direct_callers)
                .strs("affected_tests", info.affected_tests)
                .strs("all_tests", info.all_tests)
                .strs("dependent_packages", info.dependent_packages)
                .build())
        }
        _ => Err(format!("unknown slime query `{kind}`")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse_json;

    #[test]
    fn windows_paths_with_escapes_round_trip_through_initialize() {
        let win_path = "C:\\work\\runner\r\n\t\x01\\u0041\\\"quote\"\\\\slime\\a.slime";
        let uri_encoded = path_to_file_uri(Path::new(win_path));
        let raw_uri = format!("file://{win_path}");

        for (label, params) in [
            ("encoded rootUri", obj([("rootUri", JsonValue::String(uri_encoded))])),
            ("raw rootUri", obj([("rootUri", JsonValue::String(raw_uri))])),
            ("rootPath", obj([("rootPath", JsonValue::String(win_path.to_owned()))])),
        ] {
            let init_msg = obj([
                ("jsonrpc", JsonValue::String("2.0".to_owned())),
                ("id", JsonValue::Number(1.0)),
                ("method", JsonValue::String("initialize".to_owned())),
                ("params", params),
            ])
            .to_json_string();

            let parsed = parse_json(&init_msg).unwrap_or_else(|e| panic!("{label} parse failed: {e}"));
            let extracted = extract_workspace_root(parsed.get("params"));
            assert_eq!(extracted.as_deref(), Some(Path::new(win_path)), "{label} root mismatch");

            let mut server = LspServer::new();
            let (resps, exit) = server.handle_raw(&init_msg);
            assert!(!exit, "{label} exited unexpectedly");
            assert_eq!(resps.len(), 1, "{label} response count");
            assert!(
                resps[0].get("result").is_some(),
                "{label} initialize returned error: {:?}",
                resps[0]
            );
        }
    }
}
