//! Offline isolated replay, backward stepping (rewind), Proof Contract verifier,
//! dependency-preserving history minimization, and readable Slime test emission
//! for v0.0.7 `SLMRUN02` request recordings.
//!
//! Guarantees:
//! - ZERO live OS/FS/network I/O during replay/prove/rewind.
//! - Expected writes and expected responses are NEVER fed back to the candidate.
//! - Any missing input, redaction gap, unknown schema, unsupported effect,
//!   unrecorded schedule dependency, or torn unresolvable commit produces
//!   `inconclusive` (exit 4), naming the exact gap.
//! - Behavioral divergence without an expected contract produces
//!   `diff_for_review` (exit 2), never inferring a repair.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use slime_mir::TrapCode;
use slime_vm::{CapabilityProvider, Value};

use crate::mini_json::Json;
use crate::policy::{parse_toml_bool, parse_toml_str, parse_toml_str_list, parse_toml_usize};
use crate::request_run::{
    DbCell, RequestArchive, RequestEvent, SpanRef, StagedWrite, TablePrestate,
};
use crate::slimerun::{LogicalHandle, RunEventKind};

/// Unified exit codes matching Roadmap E & F.
pub const EXIT_PASS: i32 = 0;
pub const EXIT_FAIL: i32 = 1;
pub const EXIT_DIFF_FOR_REVIEW: i32 = 2;
pub const EXIT_INCONCLUSIVE: i32 = 4;

/// Isolated in-memory relational database reconstructed purely from `TxPrestate` rows/versions.
/// Supports atomic transactions, PK uniqueness, simulated reopen, and independent state inspection.
#[derive(Clone, Debug, PartialEq)]
pub struct MemDb {
    pub tables: BTreeMap<String, TablePrestate>,
    active_tx: Option<Vec<StagedWrite>>,
    pub commits: Vec<Vec<StagedWrite>>,
    pub rollbacks: usize,
}

impl MemDb {
    pub fn from_prestate(tables: Vec<TablePrestate>) -> Self {
        let mut map = BTreeMap::new();
        for t in tables {
            map.insert(t.table.clone(), t);
        }
        Self {
            tables: map,
            active_tx: None,
            commits: Vec::new(),
            rollbacks: 0,
        }
    }

    pub fn begin_tx(&mut self) -> Result<(), String> {
        if self.active_tx.is_some() {
            return Err("TxAlreadyClosed: transaction already active".to_owned());
        }
        self.active_tx = Some(Vec::new());
        Ok(())
    }

    pub fn stage(&mut self, write: StagedWrite) -> Result<(), String> {
        if let Some(buf) = &mut self.active_tx {
            buf.push(write);
            Ok(())
        } else {
            self.apply_write(&write)?;
            self.commits.push(vec![write]);
            Ok(())
        }
    }

    pub fn commit(&mut self) -> Result<Vec<StagedWrite>, String> {
        let writes = self
            .active_tx
            .take()
            .ok_or_else(|| "TxAlreadyClosed: no active transaction".to_owned())?;
        let snapshot = self.tables.clone();
        for w in &writes {
            if let Err(e) = self.apply_write(w) {
                self.tables = snapshot;
                self.rollbacks += 1;
                return Err(e);
            }
        }
        self.commits.push(writes.clone());
        Ok(writes)
    }

    pub fn rollback(&mut self) -> Result<(), String> {
        if self.active_tx.take().is_none() {
            return Err("TxAlreadyClosed: no active transaction".to_owned());
        }
        self.rollbacks += 1;
        Ok(())
    }

    /// Simulates process death + fresh reopen: discards any uncommitted writes and
    /// returns an independent clone of only durably committed tables.
    pub fn reopen(&self) -> Self {
        Self {
            tables: self.tables.clone(),
            active_tx: None,
            commits: self.commits.clone(),
            rollbacks: self.rollbacks,
        }
    }

    pub fn get_row(&self, table: &str, pk: &str) -> Option<&BTreeMap<String, DbCell>> {
        self.tables
            .get(table)?
            .rows
            .iter()
            .find(|r| r.pk == pk)
            .map(|r| &r.cols)
    }

    pub fn get_i64(&self, table: &str, pk: &str, col: &str) -> Option<i64> {
        self.get_row(table, pk)?.get(col)?.as_i64()
    }

    pub fn row_count(&self, table: &str) -> usize {
        self.tables.get(table).map_or(0, |t| t.rows.len())
    }

    pub fn sum_i64(&self, table: &str, col: &str) -> i64 {
        self.tables
            .get(table)
            .map(|t| {
                t.rows
                    .iter()
                    .filter_map(|r| r.cols.get(col)?.as_i64())
                    .sum()
            })
            .unwrap_or(0)
    }

    fn apply_write(&mut self, w: &StagedWrite) -> Result<(), String> {
        let tbl = self
            .tables
            .entry(w.table.clone())
            .or_insert_with(|| TablePrestate {
                table: w.table.clone(),
                columns: w.cols.keys().cloned().collect(),
                pk_column: "id".to_owned(),
                ddl: None,
                rows: Vec::new(),
            });
        match w.op.as_str() {
            "insert" => {
                if tbl.rows.iter().any(|r| r.pk == w.pk) {
                    return Err(format!("UniqueConflict: {}.{} already exists", w.table, w.pk));
                }
                tbl.rows.push(crate::request_run::PrestateRow {
                    pk: w.pk.clone(),
                    version: w.version.max(1),
                    cols: w.cols.clone(),
                });
                Ok(())
            }
            "update" => {
                let row = tbl
                    .rows
                    .iter_mut()
                    .find(|r| r.pk == w.pk)
                    .ok_or_else(|| format!("NotFound: {}.{}", w.table, w.pk))?;
                row.version = row.version.max(w.version) + 1;
                for (k, v) in &w.cols {
                    row.cols.insert(k.clone(), v.clone());
                }
                Ok(())
            }
            "upsert" => {
                if let Some(row) = tbl.rows.iter_mut().find(|r| r.pk == w.pk) {
                    row.version = row.version.max(w.version) + 1;
                    for (k, v) in &w.cols {
                        row.cols.insert(k.clone(), v.clone());
                    }
                } else {
                    tbl.rows.push(crate::request_run::PrestateRow {
                        pk: w.pk.clone(),
                        version: w.version.max(1),
                        cols: w.cols.clone(),
                    });
                }
                Ok(())
            }
            "delete" => {
                tbl.rows.retain(|r| r.pk != w.pk);
                Ok(())
            }
            other => Err(format!("unsupported write op `{other}`")),
        }
    }

    pub fn summary_json(&self) -> Json {
        let mut tables = BTreeMap::new();
        for (name, t) in &self.tables {
            tables.insert(
                name.clone(),
                Json::Arr(
                    t.rows
                        .iter()
                        .map(|r| {
                            let mut cols = BTreeMap::new();
                            for (k, v) in &r.cols {
                                cols.insert(k.clone(), match v {
                                    DbCell::Null => Json::Null,
                                    DbCell::I64(n) => Json::Int(*n),
                                    DbCell::F64(f) => Json::Float(*f),
                                    DbCell::Text(s) => Json::s(s),
                                    DbCell::Blob(b) => Json::s(format!("0x{}", crate::mini_json::hex_encode(b))),
                                });
                            }
                            Json::obj([("pk", Json::s(&r.pk)), ("version", Json::Uint(r.version)), ("cols", Json::Obj(cols))])
                        })
                        .collect(),
                ),
            );
        }
        Json::Obj(tables)
    }
}

/// Offline VM `CapabilityProvider` that enforces ZERO live OS/FS/network I/O.
/// Serves ONLY recorded external inputs (`Clock`, `ReadResult`) and reconstructed `MemDb`.
/// Any unrecorded external read or unsupported effect sets `inconclusive_gap` and traps.
pub struct OfflineReplayCaps {
    pub db: MemDb,
    recorded_reads: Vec<RecordedRead>,
    read_cursor: usize,
    recorded_clocks: Vec<u64>,
    clock_cursor: usize,
    next_slot: u32,
    open_handles: BTreeMap<LogicalHandle, String>,
    pub opened_count: u64,
    pub closed_count: u64,
    pub inconclusive_gap: Option<(String, String)>, // (gap_kind, detail)
    pub live_io_attempts: u64,
}

#[derive(Clone, Debug)]
pub struct RecordedRead {
    pub cap: String,
    pub method: String,
    pub key: String,
    pub value: Value,
    pub redacted: bool,
}

impl OfflineReplayCaps {
    pub fn new(db: MemDb, recorded_reads: Vec<RecordedRead>, recorded_clocks: Vec<u64>) -> Self {
        Self {
            db,
            recorded_reads,
            read_cursor: 0,
            recorded_clocks,
            clock_cursor: 0,
            next_slot: 1,
            open_handles: BTreeMap::new(),
            opened_count: 0,
            closed_count: 0,
            inconclusive_gap: None,
            live_io_attempts: 0,
        }
    }

    pub fn open_handle(&mut self, kind: &str) -> Result<LogicalHandle, TrapCode> {
        let h = LogicalHandle::new(1, self.next_slot).ok_or(TrapCode::GenerationExhausted)?;
        self.next_slot = self
            .next_slot
            .checked_add(1)
            .ok_or(TrapCode::GenerationExhausted)?;
        self.open_handles.insert(h, kind.to_owned());
        self.opened_count += 1;
        Ok(h)
    }

    pub fn close_handle(&mut self, h: LogicalHandle) -> Result<(), TrapCode> {
        if self.open_handles.remove(&h).is_some() {
            self.closed_count += 1;
            Ok(())
        } else {
            Err(TrapCode::StaleHandle)
        }
    }

    pub fn leaked_handles(&self) -> Vec<(LogicalHandle, String)> {
        self.open_handles
            .iter()
            .map(|(h, k)| (*h, k.clone()))
            .collect()
    }
}

impl CapabilityProvider for OfflineReplayCaps {
    fn call(&mut self, cap: &str, method: &str, _args: &[Value]) -> Result<Value, TrapCode> {
        match cap {
            "Clock" => {
                if let Some(&ns) = self.recorded_clocks.get(self.clock_cursor) {
                    self.clock_cursor += 1;
                    return Ok(match method {
                        "delta_secs" => Value::F32(ns as f32 / 1e9),
                        _ => Value::U64(ns),
                    });
                }
                self.inconclusive_gap = Some((
                    "missing_input".to_owned(),
                    format!("unrecorded Clock.{method} read (live clock forbidden offline)"),
                ));
                Err(TrapCode::MissingCapability)
            }
            "Db" => match method {
                "open" | "begin_tx" => {
                    let h = self.open_handle(if method == "open" { "DbConn" } else { "DbTx" })?;
                    if method == "begin_tx" {
                        self.db.begin_tx().map_err(|_| TrapCode::Panic)?;
                    }
                    Ok(Value::U64(h.pack()))
                }
                "close" => {
                    let Some(val) = _args.first().and_then(|v| match v {
                        Value::U64(x) => LogicalHandle::unpack(*x),
                        _ => None,
                    }) else {
                        return Err(TrapCode::StaleHandle);
                    };
                    self.close_handle(val)?;
                    Ok(Value::Unit)
                }
                "commit" => {
                    self.db.commit().map_err(|_| TrapCode::Panic)?;
                    if let Some(h) = _args.first().and_then(|v| match v {
                        Value::U64(x) => LogicalHandle::unpack(*x),
                        _ => None,
                    }) {
                        self.close_handle(h)?;
                    }
                    Ok(Value::Unit)
                }
                "rollback" => {
                    self.db.rollback().map_err(|_| TrapCode::Panic)?;
                    if let Some(h) = _args.first().and_then(|v| match v {
                        Value::U64(x) => LogicalHandle::unpack(*x),
                        _ => None,
                    }) {
                        self.close_handle(h)?;
                    }
                    Ok(Value::Unit)
                }
                _ => {
                    if let Some(rec) = self.recorded_reads.get(self.read_cursor) {
                        if rec.cap == cap && rec.method == method {
                            if rec.redacted {
                                self.inconclusive_gap = Some((
                                    "redaction_gap".to_owned(),
                                    format!("redacted field `{}` required by {cap}.{method}", rec.key),
                                ));
                                return Err(TrapCode::MissingCapability);
                            }
                            let val = rec.value.clone();
                            self.read_cursor += 1;
                            return Ok(val);
                        }
                    }
                    self.inconclusive_gap = Some((
                        "missing_input".to_owned(),
                        format!("unrecorded external read {cap}.{method} (live DB forbidden offline)"),
                    ));
                    Err(TrapCode::MissingCapability)
                }
            },
            "Fs" | "Net" => {
                if let Some(rec) = self.recorded_reads.get(self.read_cursor) {
                    if rec.cap == cap && rec.method == method {
                        if rec.redacted {
                            self.inconclusive_gap = Some((
                                "redaction_gap".to_owned(),
                                format!("redacted field `{}` required by {cap}.{method}", rec.key),
                            ));
                            return Err(TrapCode::MissingCapability);
                        }
                        let val = rec.value.clone();
                        self.read_cursor += 1;
                        return Ok(val);
                    }
                }
                // Record attempted gap — NEVER touch OS filesystem or network!
                self.inconclusive_gap = Some((
                    "unsupported_effect".to_owned(),
                    format!("unrecorded external {cap}.{method} blocked offline (zero live I/O)"),
                ));
                Err(TrapCode::MissingCapability)
            }
            "Console" => Ok(Value::Unit),
            other => {
                self.inconclusive_gap = Some((
                    "unsupported_effect".to_owned(),
                    format!("unsupported offline effect {other}.{method}"),
                ));
                Err(TrapCode::MissingCapability)
            }
        }
    }
}

/// A side-effect-free HTTP negative control. Only a declared client error counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationProbe {
    pub method: String,
    pub path: String,
    pub body: String,
    pub status: Option<i64>,
}

fn http_status(value: &str, line: usize) -> Result<i64, String> {
    value.parse().ok().filter(|n| (100..=599).contains(n))
        .ok_or_else(|| format!("contract:{line}: invalid HTTP status {value}"))
}

/// Independent expected contract (`*.contract` TOML) checked at durable boundaries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProofContract {
    pub contract_version: u32,
    pub schema_id: Option<String>,
    pub schema_version: Option<u32>,
    pub require_all_requests: bool,
    pub require_handle_cleanup: bool,
    pub require_tx_atomicity: bool,
    pub required_fields: Vec<String>,
    pub expected_response_status: Option<i64>,
    /// Contract v2 names each recorded request and its expected response.
    pub response_status: BTreeMap<String, i64>,
    /// Exact path selectors for optional bodyless GETs. Named assertions take priority.
    pub optional_get_status: BTreeMap<String, i64>,
    /// A single TCP write half-close at the named pre-commit barrier.
    pub half_close: Option<String>,
    /// One serial native request, including the validation probe when present.
    pub max_request_allocations: Option<u64>,
    pub max_request_allocated_bytes: Option<u64>,
    pub max_request_peak_live_bytes: Option<u64>,
    pub max_request_new_live_end_bytes: Option<u64>,
    pub max_request_peak_new_live_bytes: Option<u64>,
    pub max_request_http_copy_bytes: Option<u64>,
    pub retry_of: BTreeMap<String, String>,
    pub identity_field: BTreeMap<String, String>,
    pub response_body: BTreeMap<String, String>,
    /// Durable assertions at a named HTTP boundary, before the next request.
    pub after_i64: BTreeMap<String, BTreeMap<String, i64>>,
    pub validation_probe: Option<ValidationProbe>,
    pub expected_response_contains: Vec<String>,
    /// Key format: `table.pk.col` -> expected integer value.
    pub expected_i64: BTreeMap<String, i64>,
    /// Key format: `table` -> expected row count.
    pub expected_row_counts: BTreeMap<String, usize>,
    /// Declarative invariants evaluated at every commit boundary (e.g. "receipt_count == debit_count").
    pub invariants: Vec<String>,
    /// Read-only path digests (`path` -> `sha256` or `blake3` hex) verified outside candidate scope.
    pub readonly_digests: BTreeMap<String, String>,
    /// Expected validation failure probe (`qty <= 0` or `qty > stock` must be rejected with 4xx).
    pub check_validation_probe: bool,
}

impl ProofContract {
    pub fn optional_get_status(&self, method: &str, path: &str, body: &str) -> Option<&i64> {
        if method != "GET" || !body.is_empty() {
            return None;
        }
        self.optional_get_status.get(path)
    }

    pub fn requires_heap(&self) -> bool {
        self.max_request_allocations.is_some() || self.max_request_allocated_bytes.is_some()
            || self.max_request_peak_live_bytes.is_some()
            || self.max_request_new_live_end_bytes.is_some()
            || self.max_request_peak_new_live_bytes.is_some()
    }

    /// A required field names a top-level JSON input in every captured request.
    /// Native HTTP stores the body as text, service traces as an object.
    pub fn missing_request_field(&self, archive: &RequestArchive) -> Option<String> {
        if self.required_fields.is_empty() {
            return None;
        }
        for event in archive.events.iter().filter(|e| e.kind == RunEventKind::RequestStart) {
            let parsed;
            let body = match event.payload.get("body") {
                Some(Json::Str(raw)) => {
                    parsed = crate::mini_json::parse(raw).ok();
                    parsed.as_ref()
                }
                value => value,
            };
            for field in &self.required_fields {
                let value = body.and_then(|obj| obj.get(field));
                if matches!(value, None | Some(Json::Null))
                    || value.and_then(Json::as_str) == Some("<REDACTED>") {
                    return Some(format!("{}.{}", event.request_id, field));
                }
            }
        }
        None
    }

    pub fn parse_toml(src: &str) -> Result<Self, String> {
        let mut c = Self {
            contract_version: 1,
            require_all_requests: true,
            require_handle_cleanup: true,
            require_tx_atomicity: true,
            ..Self::default()
        };
        let mut section = String::new();
        let mut sections = BTreeSet::new();
        let mut keys = BTreeSet::new();
        let (mut method, mut path, mut body, mut status) = (None, None, None, None);
        for (idx, raw) in src.lines().enumerate() {
            let line_no = idx + 1;
            let line = crate::policy::strip_toml_comment(raw).trim();
            if line.is_empty() {
                continue;
            }
            if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = sec.trim().to_owned();
                if !matches!(section.as_str(), "contract" | "expected_i64" | "expected_row_counts" |
                    "readonly_digests" | "response_status" | "optional_get_status" | "half_close" | "retry_of" | "identity_field" | "response_body" | "validation_probe" | "after_i64") {
                    return Err(format!("contract:{line_no}: unknown section {section}"));
                }
                if !sections.insert(section.clone()) {
                    return Err(format!("contract:{line_no}: repeated section {section}"));
                }
                continue;
            }
            let Some((lhs, rhs)) = line.split_once('=') else {
                return Err(format!("contract:{line_no}: expected `key = value`"));
            };
            let key = lhs.trim();
            let val = rhs.trim();
            let group = if section.is_empty() { "contract" } else { &section };
            let decoded;
            let id = if key.starts_with('"') {
                decoded = parse_toml_str(key, line_no)?;
                decoded.as_str()
            } else if key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')) {
                key
            } else {
                return Err(format!("contract:{line_no}: malformed key {key}"));
            };
            if id.trim().is_empty() || id.chars().any(char::is_control)
                || !keys.insert((group.to_owned(), id.to_owned())) {
                return Err(format!("contract:{line_no}: empty or duplicate key {key}"));
            }
            match section.as_str() {
                "optional_get_status" => {
                    let status = http_status(val, line_no)?;
                    if !id.starts_with('/') || id.bytes().any(|b| b <= 32 || b == 127)
                        || !(200..300).contains(&status) {
                        return Err(format!("contract:{line_no}: expected a GET path and 2xx status"));
                    }
                    c.optional_get_status.insert(id.to_owned(), status);
                }
                "response_status" => {
                    c.response_status.insert(id.to_owned(), http_status(val, line_no)?);
                }
                "response_body" => {
                    c.response_body.insert(id.to_owned(), parse_toml_str(val, line_no)?);
                }
                "identity_field" => {
                    c.identity_field.insert(id.to_owned(), parse_toml_str(val, line_no)?);
                }
                "half_close" => {
                    if parse_toml_str(val, line_no)? != "before_commit" || c.half_close.is_some() {
                        return Err(format!("contract:{line_no}: expected one half_close at before_commit"));
                    }
                    c.half_close = Some(id.to_owned());
                }
                "retry_of" => {
                    c.retry_of.insert(id.to_owned(), parse_toml_str(val, line_no)?);
                }
                "validation_probe" => match key {
                    "method" => method = Some(parse_toml_str(val, line_no)?),
                    "path" => path = Some(parse_toml_str(val, line_no)?),
                    "body" => body = Some(parse_toml_str(val, line_no)?),
                    "status" => status = Some(http_status(val, line_no)?),
                    _ => return Err(format!("contract:{line_no}: unknown probe key {key}")),
                },
                "expected_i64" | "after_i64" => {
                    let (target, clean_key) = if section == "after_i64" {
                        let (request, field) = id.split_once('.').filter(|(r, _)| !r.is_empty())
                            .ok_or_else(|| format!("contract:{line_no}: expected request.table.pk.column"))?;
                        (c.after_i64.entry(request.into()).or_default(), field.to_owned())
                    } else {
                        (&mut c.expected_i64, id.to_owned())
                    };
                    let n = val
                        .parse::<i64>()
                        .map_err(|_| format!("contract:{line_no}: expected integer for `{key}`"))?;
                    if clean_key.split('.').count() != 3 || clean_key.split('.').any(str::is_empty) {
                        return Err(format!("contract:{line_no}: expected table.pk.column, got {key}"));
                    }
                    target.insert(clean_key, n);
                }
                "expected_row_counts" => {
                    let clean_key = id.to_owned();
                    c.expected_row_counts
                        .insert(clean_key, parse_toml_usize(val, line_no)?);
                }
                "readonly_digests" => {
                    c.readonly_digests
                        .insert(id.to_owned(), parse_toml_str(val, line_no)?);
                }
                "" | "contract" => match key {
                    "contract_version" => c.contract_version = u32::try_from(parse_toml_usize(val, line_no)?).map_err(|_| format!("contract:{line_no}: version overflow"))?,
                    "schema_id" => c.schema_id = Some(parse_toml_str(val, line_no)?),
                    "schema_version" => c.schema_version = Some(u32::try_from(parse_toml_usize(val, line_no)?).map_err(|_| format!("contract:{line_no}: version overflow"))?),
                    "require_all_requests" => c.require_all_requests = parse_toml_bool(val, line_no)?,
                    "max_request_allocations" => c.max_request_allocations = Some(val.parse::<u64>().map_err(|_| format!("contract:{line_no}: invalid max_request_allocations"))?),
                    "max_request_allocated_bytes" => c.max_request_allocated_bytes = Some(val.parse::<u64>().map_err(|_| format!("contract:{line_no}: invalid max_request_allocated_bytes"))?),
                    "max_request_peak_live_bytes" => c.max_request_peak_live_bytes = Some(val.parse::<u64>().map_err(|_| format!("contract:{line_no}: invalid max_request_peak_live_bytes"))?),
                    "max_request_new_live_end_bytes" => c.max_request_new_live_end_bytes = Some(val.parse::<u64>().map_err(|_| format!("contract:{line_no}: invalid max_request_new_live_end_bytes"))?),
                    "max_request_peak_new_live_bytes" => c.max_request_peak_new_live_bytes = Some(val.parse::<u64>().map_err(|_| format!("contract:{line_no}: invalid max_request_peak_new_live_bytes"))?),
                    "max_request_http_copy_bytes" => c.max_request_http_copy_bytes = Some(val.parse::<u64>().map_err(|_| format!("contract:{line_no}: invalid max_request_http_copy_bytes"))?),
                    "require_handle_cleanup" => c.require_handle_cleanup = parse_toml_bool(val, line_no)?,
                    "require_tx_atomicity" => c.require_tx_atomicity = parse_toml_bool(val, line_no)?,
                    "check_validation_probe" => c.check_validation_probe = parse_toml_bool(val, line_no)?,
                    "required_fields" => c.required_fields = parse_toml_str_list(val, line_no)?,
                    "expected_response_status" => {
                        c.expected_response_status = Some(http_status(val, line_no)?);
                    }
                    "expected_response_contains" => {
                        c.expected_response_contains = parse_toml_str_list(val, line_no)?;
                    }
                    "invariants" => {
                        let invs = parse_toml_str_list(val, line_no)?;
                        let mut seen = BTreeSet::new();
                        for inv in &invs {
                            if !seen.insert(inv.replace(' ', "")) {
                                return Err(format!("contract:{line_no}: duplicate invariant {inv}"));
                            }
                            validate_invariant(inv)
                                .map_err(|e| format!("contract:{line_no}: {e}"))?;
                        }
                        c.invariants = invs;
                    }
                    other => {
                        return Err(format!("contract:{line_no}: unknown key `{other}`"));
                    }
                },
                other => {
                    return Err(format!("contract:{line_no}: unknown section `[{other}]`"));
                }
            }
        }
        for assertions in [&c.required_fields, &c.expected_response_contains] {
            let mut seen = BTreeSet::new();
            if assertions.iter().any(|s| s.trim().is_empty() || !seen.insert(s)) {
                return Err("contract: empty or duplicate required field or response fragment".into());
            }
        }
        if sections.contains("optional_get_status")
            && (c.contract_version != 2 || c.require_all_requests || c.optional_get_status.is_empty()) {
            return Err("optional GETs require v2, require_all_requests = false and a path".into());
        }
        if (c.requires_heap() || c.max_request_http_copy_bytes.is_some())
            && (c.contract_version != 2 || !c.require_handle_cleanup || !c.require_all_requests) {
            return Err("request resource budgets require v2, all requests and handle cleanup".into());
        }
        match c.contract_version {
            1 => {
                if sections.iter().any(|s| matches!(s.as_str(), "response_status" | "half_close" | "retry_of" | "identity_field" | "response_body" | "validation_probe" | "after_i64")) {
                    return Err("request-specific assertions require contract_version = 2".into());
                }
                // The legacy Shop contract used a boolean to name this built-in fixture.
                if c.check_validation_probe && c.schema_id.as_deref().is_none_or(|s| s == "native_http_sql_v1") {
                    c.validation_probe = Some(ValidationProbe {
                        method: "POST".into(),
                        path: "/orders".into(),
                        body: r#"{"id":99999,"sku":101,"qty":9999}"#.into(),
                        status: None,
                    });
                }
            }
            2 => {
                if c.schema_id.as_deref() != Some("native_http_sql_v1") || c.response_status.is_empty()
                    || c.expected_response_status.is_some() || c.check_validation_probe {
                    return Err("contract v2 requires native_http_sql_v1 and [response_status] instead of global status/probe flags".into());
                }
                if sections.contains("half_close") {
                    let Some(id) = &c.half_close else {
                        return Err("half_close requires one request selector".into());
                    };
                    if c.response_status.get(id) != Some(&499) || !c.after_i64.contains_key(id)
                        || !c.require_tx_atomicity || !c.require_handle_cleanup || !c.require_all_requests {
                        return Err("half_close requires status 499, after_i64, all requests, transaction and cleanup evidence".into());
                    }
                }
                for (retry, field) in &c.identity_field {
                    if field.trim().is_empty() || !c.retry_of.contains_key(retry) {
                        return Err(format!("identity_field requires a named retry and a nonempty field for {retry}"));
                    }
                }
                if sections.contains("validation_probe") {
                    let (Some(method), Some(path), Some(body), Some(status)) = (method, path, body, status) else {
                        return Err("validation_probe requires method, path, body and status".into());
                    };
                    if !matches!(method.as_str(), "GET" | "POST" | "PUT" | "DELETE" | "PATCH")
                        || !path.starts_with('/') || path.bytes().any(|b| b <= 32 || b == 127)
                        || !(400..500).contains(&status) {
                        return Err("invalid validation_probe method, path or expected 4xx status".into());
                    }
                    c.validation_probe = Some(ValidationProbe { method, path, body, status: Some(status) });
                }
            }
            n => return Err(format!("unsupported contract version {n}")),
        }
        Ok(c)
    }
}

/// Unified human + agent structured result emitted identically by CLI and MCP.
#[derive(Clone, Debug)]
pub struct DiagnosisReport {
    pub schema_version: u32,
    pub command: String,
    pub verdict: String,
    pub error_code: String,
    pub exit_code: i32,
    pub request_id: Option<String>,
    pub span: Option<SpanRef>,
    pub callers: Vec<String>,
    pub first_wrong_effect: Option<Json>,
    pub expected: Option<Json>,
    pub actual: Option<Json>,
    pub ownership: Json,
    pub missing_evidence: Vec<String>,
    pub confidence_scope: Json,
    pub next_command: String,
    pub detail: String,
    pub diff_preview: Option<String>,
    pub emitted_test: Option<String>,
    pub extra_fields: BTreeMap<String, Json>,
}

impl DiagnosisReport {
    pub fn to_json_string(&self) -> String {
        let mut obj = BTreeMap::new();
        obj.insert("schema_version".into(), Json::Uint(u64::from(self.schema_version)));
        obj.insert("command".into(), Json::s(&self.command));
        obj.insert("verdict".into(), Json::s(&self.verdict));
        obj.insert("error_code".into(), Json::s(&self.error_code));
        obj.insert("exit_code".into(), Json::Int(i64::from(self.exit_code)));
        obj.insert(
            "request_id".into(),
            self.request_id.as_deref().map(Json::s).unwrap_or(Json::Null),
        );
        obj.insert(
            "span".into(),
            self.span.as_ref().map(SpanRef::to_json).unwrap_or(Json::Null),
        );
        obj.insert(
            "callers".into(),
            Json::Arr(self.callers.iter().map(Json::s).collect()),
        );
        obj.insert(
            "first_wrong_effect".into(),
            self.first_wrong_effect.clone().unwrap_or(Json::Null),
        );
        obj.insert("expected".into(), self.expected.clone().unwrap_or(Json::Null));
        obj.insert("actual".into(), self.actual.clone().unwrap_or(Json::Null));
        obj.insert("ownership".into(), self.ownership.clone());
        obj.insert(
            "missing_evidence".into(),
            Json::Arr(self.missing_evidence.iter().map(Json::s).collect()),
        );
        obj.insert("confidence_scope".into(), self.confidence_scope.clone());
        obj.insert("next_command".into(), Json::s(&self.next_command));
        obj.insert("detail".into(), Json::s(&self.detail));
        obj.insert("sim_runs_passed".into(), Json::Uint(0));
        obj.insert(
            "diff_preview".into(),
            self.diff_preview.as_deref().map(Json::s).unwrap_or(Json::Null),
        );
        obj.insert(
            "emitted_test".into(),
            self.emitted_test.as_deref().map(Json::s).unwrap_or(Json::Null),
        );
        for (k, v) in &self.extra_fields {
            obj.insert(k.clone(), v.clone());
        }
        Json::Obj(obj).to_compact()
    }

    pub fn render_human(&self) -> String {
        let mut out = format!(
            "{} [{}] (exit {}): {}",
            self.verdict.to_uppercase(),
            self.error_code,
            self.exit_code,
            self.detail
        );
        if let Some(req) = &self.request_id {
            let _ = write!(out, "\n  request: {req}");
        }
        if let Some(sp) = &self.span {
            let _ = write!(out, "\n  span: {}:{}:{} ({})", sp.file, sp.line, sp.col, sp.func);
        }
        if !self.callers.is_empty() {
            let _ = write!(out, "\n  callers: {}", self.callers.join(" -> "));
        }
        if let Some(eff) = &self.first_wrong_effect {
            let _ = write!(out, "\n  first_wrong_effect: {}", eff.to_compact());
        }
        if let (Some(e), Some(a)) = (&self.expected, &self.actual) {
            let _ = write!(out, "\n  expected: {} | actual: {}", e.to_compact(), a.to_compact());
        }
        if !self.missing_evidence.is_empty() {
            let _ = write!(out, "\n  missing_evidence: {}", self.missing_evidence.join(", "));
        }
        if let Some(p) = &self.emitted_test {
            let _ = write!(out, "\n  emitted_test: {p}");
        }
        let _ = write!(out, "\n  next: {}", self.next_command);
        out
    }
}

/// Replay/rewind state snapshot at a given event index.
#[derive(Clone, Debug)]
pub struct RewindState {
    pub at_seq: u64,
    pub event_index: usize,
    pub db: MemDb,
    pub open_handles: BTreeMap<LogicalHandle, String>,
    pub last_event: Option<RequestEvent>,
    pub last_clock_ns: Option<u64>,
    pub last_response: Option<Json>,
}

/// Rewind a `SLMRUN02` archive using checkpoint restore + deterministic forward execution.
pub fn rewind_archive(
    archive: &RequestArchive,
    archive_path: &str,
    request_filter: Option<&str>,
    at_spec: Option<&str>,
    step_back: usize,
) -> DiagnosisReport {
    let rec = archive.reconcile();
    let covered_reqs: Vec<String> = rec.per_request.keys().cloned().collect();
    let all_events: Vec<&RequestEvent> = archive.events.iter().collect();

    let missing_rewind = |code: &str, detail: String, gap: String| DiagnosisReport {
        schema_version: 1,
        command: "rewind".into(),
        verdict: "inconclusive".into(),
        error_code: code.into(),
        exit_code: EXIT_INCONCLUSIVE,
        request_id: request_filter.map(str::to_owned),
        span: None,
        callers: Vec::new(),
        first_wrong_effect: None,
        expected: None,
        actual: None,
        ownership: Json::obj([("opened", Json::Uint(0)), ("closed", Json::Uint(0)), ("leaked", Json::Arr(Vec::new())), ("complete", Json::Bool(false))]),
        missing_evidence: vec![gap],
        confidence_scope: scope_json(archive, &covered_reqs, false),
        next_command: format!("slime open {archive_path}"),
        detail,
        diff_preview: None,
        emitted_test: None,
        extra_fields: BTreeMap::new(),
    };

    if all_events.is_empty() {
        return missing_rewind(
            "E_INCONCLUSIVE_MISSING_INPUT",
            "recording contains no events".into(),
            "empty_recording".into(),
        );
    }

    // Enforce exact request match when --request <id> is supplied (never fall back to TxPrestate or another request).
    if let Some(req) = request_filter {
        if !all_events.iter().any(|e| e.request_id == req) {
            return missing_rewind(
                "E_INCONCLUSIVE_MISSING_INPUT",
                format!("request `{req}` not found in recording"),
                format!("missing_request:{req}"),
            );
        }
    }

    let is_match = |e: &&RequestEvent| request_filter.is_none_or(|r| e.request_id == r);
    // Resolve target event index within the full chronological archive so db_state reflects prior requests.
    let raw_target_idx = match at_spec {
        None | Some("end") | Some("crash") => all_events
            .iter()
            .rposition(is_match)
            .expect("request presence verified"),
        Some("commit") => match all_events.iter().rposition(|e| {
            is_match(e) && matches!(e.kind, RunEventKind::TxCommitIntent | RunEventKind::TxOutcome)
        }) {
            Some(i) => i,
            None => {
                let req_label = request_filter.unwrap_or("*");
                return missing_rewind(
                    "E_INCONCLUSIVE_MISSING_INPUT",
                    format!("no commit event (TxCommitIntent/TxOutcome) found for request `{req_label}`"),
                    format!("missing_event:commit:{req_label}"),
                );
            }
        },
        Some("start") => all_events
            .iter()
            .position(is_match)
            .expect("request presence verified"),
        Some(raw) => {
            if let Ok(seq) = raw.parse::<u64>() {
                match all_events.iter().position(|e| is_match(e) && e.seq >= seq) {
                    Some(i) => i,
                    None => {
                        return missing_rewind(
                            "E_INCONCLUSIVE_MISSING_INPUT",
                            format!("no event with seq >= {seq} matching request {:?}", request_filter),
                            format!("missing_seq:{seq}"),
                        );
                    }
                }
            } else {
                return missing_rewind(
                    "E_INCONCLUSIVE_MISSING_INPUT",
                    format!("invalid `--at` boundary `{raw}`"),
                    format!("invalid_at:{raw}"),
                );
            }
        }
    };
    let target_idx = raw_target_idx.saturating_sub(step_back);
    let events = all_events;

    // Build periodic checkpoints while stepping forward from reconstructed prestate,
    // then restore nearest checkpoint <= target_idx and execute forward.
    let prestate = match archive.initial_prestate_tables() {
        Ok(tables) => tables,
        Err(e) => return missing_rewind("E_INCONCLUSIVE_MISSING_INPUT", e, "table_history".into()),
    };
    type RewindCheckpoint = (usize, MemDb, BTreeMap<LogicalHandle, String>, u64, u64);
    let nearest_ckpt = target_idx - target_idx % 8;
    let mut db = MemDb::from_prestate(prestate);
    let mut open_handles: BTreeMap<LogicalHandle, String> = BTreeMap::new();
    let mut opened = 0u64;
    let mut closed = 0u64;
    let mut checkpoint: RewindCheckpoint = (0, db.clone(), open_handles.clone(), opened, closed);

    let mut last_clock_ns = None;
    let mut last_response = None;
    let mut first_bad: Option<Json> = None;

    for (idx, ev) in events.iter().enumerate().take(target_idx + 1) {
        if idx > 0 && idx == nearest_ckpt {
            checkpoint = (idx, db.clone(), open_handles.clone(), opened, closed);
        }
        apply_event_to_state(ev, &mut db, &mut open_handles, &mut opened, &mut closed, &mut last_clock_ns, &mut last_response, &mut first_bad);
    }
    // Only the last checkpoint is needed for the requested rewind.
    let (ckpt_idx, mut rdb, mut rhandles, mut ropen, mut rclose) = checkpoint;
    for ev in events.iter().skip(ckpt_idx).take(target_idx + 1 - ckpt_idx) {
        apply_event_to_state(ev, &mut rdb, &mut rhandles, &mut ropen, &mut rclose, &mut last_clock_ns, &mut last_response, &mut first_bad);
    }

    // Use physical row identities for native deltas. A user-visible key
    // may change, be composite, or repeat in two different rows.
    if let Err(e) = crate::table_history::History::read(
        &archive.events[..=target_idx], false, |_, _, _| Ok(()),
    ).and_then(|history| history.restore(&mut rdb.tables)) {
        return missing_rewind("E_INCONCLUSIVE_MISSING_INPUT", e, "table_history".into());
    }
    let focused = events[target_idx];
    let leaked: Vec<Json> = open_handles
        .iter()
        .map(|(h, k)| Json::obj([("handle", Json::s(h.label())), ("kind", Json::s(k))]))
        .collect();
    let complete_ownership = leaked.is_empty();
    let mut extra = BTreeMap::new();
    extra.insert("at_seq".into(), Json::Uint(focused.seq));
    extra.insert("at_kind".into(), Json::s(focused.kind.as_str()));
    extra.insert("event_index".into(), Json::Uint(target_idx as u64));
    extra.insert("total_events".into(), Json::Uint(events.len() as u64));
    extra.insert("restored_checkpoint_index".into(), Json::Uint(nearest_ckpt as u64));
    extra.insert("step_back".into(), Json::Uint(step_back as u64));
    extra.insert("db_state".into(), rdb.summary_json());
    extra.insert("last_clock_ns".into(), last_clock_ns.map(Json::Uint).unwrap_or(Json::Null));
    extra.insert("last_response".into(), last_response.unwrap_or(Json::Null));
    extra.insert("reconciled_requests".into(), {
        let mut m = BTreeMap::new();
        for (k, v) in &rec.per_request {
            m.insert(k.clone(), Json::s(v));
        }
        Json::Obj(m)
    });
    extra.insert("truncated_tail".into(), Json::Bool(rec.truncated_tail));

    let (verdict, error_code, exit_code) = if !rec.complete {
        ("incomplete", "E_INCONCLUSIVE_TRUNCATED", EXIT_INCONCLUSIVE)
    } else {
        ("ok", "OK", EXIT_PASS)
    };
    let covered: Vec<String> = rec.per_request.keys().cloned().collect();
    DiagnosisReport {
        schema_version: 1,
        command: "rewind".into(),
        verdict: verdict.into(),
        error_code: error_code.into(),
        exit_code,
        request_id: (!focused.request_id.is_empty()).then(|| focused.request_id.clone()),
        span: focused.span.clone(),
        callers: focused.callers.clone(),
        first_wrong_effect: first_bad,
        expected: None,
        actual: Some(focused.payload.clone()),
        ownership: Json::obj([
            ("opened", Json::Uint(opened)),
            ("closed", Json::Uint(closed)),
            ("leaked", Json::Arr(leaked)),
            ("complete", Json::Bool(complete_ownership)),
        ]),
        missing_evidence: rec.gaps,
        confidence_scope: scope_json(archive, &covered, false),
        next_command: if target_idx > 0 {
            format!("slime rewind {archive_path} --at {} --step-back 1 --json", focused.seq)
        } else {
            format!("slime prove {archive_path} --candidate <pkg> --expect <contract> --json")
        },
        detail: format!(
            "rewound to seq {} ({}, request `{}`), restored checkpoint index {nearest_ckpt}",
            focused.seq, focused.kind.as_str(), focused.request_id
        ),
        diff_preview: None,
        emitted_test: None,
        extra_fields: extra,
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_event_to_state(
    ev: &RequestEvent,
    db: &mut MemDb,
    open_handles: &mut BTreeMap<LogicalHandle, String>,
    opened: &mut u64,
    closed: &mut u64,
    last_clock_ns: &mut Option<u64>,
    last_response: &mut Option<Json>,
    first_bad: &mut Option<Json>,
) {
    if let Some(ns) = ev.monotonic_ns {
        *last_clock_ns = Some(ns);
    }
    match ev.kind {
        RunEventKind::HandleOpen => {
            if let Some(h) = ev.handle {
                let kind = ev
                    .payload
                    .get("handle_kind")
                    .and_then(Json::as_str)
                    .unwrap_or("Handle")
                    .to_owned();
                open_handles.insert(h, kind);
                *opened += 1;
            }
        }
        RunEventKind::HandleClose => {
            if let Some(h) = ev.handle {
                if open_handles.remove(&h).is_some() {
                    *closed += 1;
                }
            }
        }
        RunEventKind::TxCommitIntent => {
            // History applies native snapshots and deltas by transaction
            // handle. Staging those rows here as well would turn deletes
            // into upserts and duplicate the table on every commit.
            let writes = ev.payload.get("writes").and_then(Json::as_arr);
            let legacy = ev.payload.get("tables").filter(|_| ev.handle.is_none()).and_then(Json::as_arr);
            if writes.is_none() && legacy.is_none() {
                return;
            }
            if db.active_tx.is_none() {
                let _ = db.begin_tx();
            }
            if let Some(writes) = writes {
                for wj in writes {
                    if let Ok(w) = StagedWrite::from_json(wj) {
                        if let Err(e) = db.stage(w) {
                            first_bad.get_or_insert_with(|| {
                                Json::obj([("seq", Json::Uint(ev.seq)), ("detail", Json::s(e))])
                            });
                        }
                    }
                }
            }
            if let Some(tables) = legacy {
                for tj in tables {
                    if let Ok(tp) = TablePrestate::from_json(tj) {
                        for row in tp.rows {
                            let _ = db.stage(StagedWrite {
                                table: tp.table.clone(),
                                op: "upsert".into(),
                                pk: row.pk,
                                version: row.version,
                                cols: row.cols,
                            });
                        }
                    }
                }
            }
        }
        RunEventKind::TxOutcome => {
            let outcome = ev
                .payload
                .get("outcome")
                .and_then(Json::as_str)
                .unwrap_or("uncertain");
            if outcome == "committed" {
                if db.active_tx.is_some() {
                    let _ = db.commit();
                }
            } else if outcome == "rolled_back" && db.active_tx.is_some() {
                let _ = db.rollback();
            }
        }
        RunEventKind::ResponseSent => {
            *last_response = Some(ev.payload.clone());
        }
        _ => {}
    }
}

/// Candidate replay outcome produced either by executing compiled Slime MIR or evaluating
/// a candidate execution trace against the reconstructed isolated `MemDb`.
#[derive(Clone, Debug)]
pub struct CandidateRun {
    pub requests_executed: Vec<RequestExecution>,
    pub opened_handles: Vec<(LogicalHandle, String)>,
    pub closed_handles: Vec<LogicalHandle>,
    pub ownership_violations: Vec<String>,
    pub inconclusive_gap: Option<(String, String)>, // (gap_kind, detail)
    pub live_io_attempted: bool,
    pub validation_probe_rejected: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct RequestExecution {
    pub request_id: String,
    pub response_status: i64,
    pub response_body: String,
    pub writes: Vec<StagedWrite>,
    pub span: Option<SpanRef>,
    pub callers: Vec<String>,
    pub committed: bool,
}

/// Evaluate a candidate execution strictly offline against the reconstructed prestate,
/// baseline archive, and optional independent `ProofContract`.
///
/// Expected writes and responses are NEVER passed into the candidate; they are checked
/// ONLY here as independent oracle assertions after candidate execution finishes.
pub fn judge_request_proof(
    archive: &RequestArchive,
    archive_path: &str,
    candidate: &CandidateRun,
    contract: Option<&ProofContract>,
) -> DiagnosisReport {
    let rec = archive.reconcile();
    let covered_reqs: Vec<String> = rec.per_request.keys().cloned().collect();
    let mut missing = rec.gaps.clone();

    // 1. Refuse live I/O attempts unconditionally.
    if candidate.live_io_attempted {
        return inconclusive_report(
            archive,
            archive_path,
            "E_INCONCLUSIVE_UNSUPPORTED_EFFECT",
            "candidate attempted live OS/FS/network I/O during offline replay (blocked)",
            vec!["unsupported_effect:live_io_blocked".into()],
            &covered_reqs,
        );
    }

    // 2. Check schema / version compatibility.
    if let Some(c) = contract {
        if let Some(sid) = &c.schema_id {
            if sid != &archive.header.schema_id {
                return inconclusive_report(
                    archive,
                    archive_path,
                    "E_INCONCLUSIVE_UNKNOWN_SCHEMA",
                    &format!(
                        "schema mismatch: contract expects `{sid}`, recording has `{}`",
                        archive.header.schema_id
                    ),
                    vec![format!("unknown_schema:{sid}")],
                    &covered_reqs,
                );
            }
        }
        if let Some(sv) = c.schema_version {
            if sv != archive.header.schema_version {
                return inconclusive_report(
                    archive,
                    archive_path,
                    "E_INCONCLUSIVE_UNKNOWN_SCHEMA",
                    &format!(
                        "schema version mismatch: contract expects v{sv}, recording has v{}",
                        archive.header.schema_version
                    ),
                    vec![format!("unknown_schema_version:{sv}")],
                    &covered_reqs,
                );
            }
        }
        // Check required fields against redacted_fields BEFORE declaring any positive verdict.
        let redacted: BTreeSet<String> = archive
            .header
            .redacted_fields
            .iter()
            .map(|s| s.to_ascii_lowercase())
            .collect();
        for rf in &c.required_fields {
            if redacted.contains(&rf.to_ascii_lowercase()) {
                return inconclusive_report(
                    archive,
                    archive_path,
                    "E_INCONCLUSIVE_REDACTION_GAP",
                    &format!(
                        "redacted field `{rf}` is required for proof computation (no fallback to live I/O)"
                    ),
                    vec![format!("redaction_gap:{rf}")],
                    &covered_reqs,
                );
            }
        }
        if let Some(field) = c.missing_request_field(archive) {
            return inconclusive_report(
                archive, archive_path, "E_INCONCLUSIVE_MISSING_INPUT",
                &format!("missing required request field {field}"),
                vec![format!("missing_input:{field}")], &covered_reqs,
            );
        }
    }

    // 3. Check explicit candidate inconclusive gaps (missing read, redaction, schedule, effect).
    if let Some((gk, detail)) = &candidate.inconclusive_gap {
        let code = match gk.as_str() {
            "redaction_gap" => "E_INCONCLUSIVE_REDACTION_GAP",
            "unknown_schema" => "E_INCONCLUSIVE_UNKNOWN_SCHEMA",
            "unsupported_effect" => "E_INCONCLUSIVE_UNSUPPORTED_EFFECT",
            "unrecorded_schedule" => "E_INCONCLUSIVE_SCHEDULE_GAP",
            _ => "E_INCONCLUSIVE_MISSING_INPUT",
        };
        missing.push(format!("{gk}:{detail}"));
        return inconclusive_report(archive, archive_path, code, detail, missing, &covered_reqs);
    }

    // 4. Check archive completeness / gaps from crashes, ring overflow, or redaction.
    if !rec.complete {
        let code = if rec
            .gaps
            .iter()
            .any(|g| g.starts_with("redaction") || g.starts_with("omitted_input:redacted:"))
        {
            "E_INCONCLUSIVE_REDACTION_GAP"
        } else if rec.gaps.iter().any(|g| g.starts_with("unknown_schema")) {
            "E_INCONCLUSIVE_UNKNOWN_SCHEMA"
        } else if rec.gaps.iter().any(|g| g.starts_with("unsupported_effect")) {
            "E_INCONCLUSIVE_UNSUPPORTED_EFFECT"
        } else if rec.gaps.iter().any(|g| g.starts_with("unrecorded_schedule")) {
            "E_INCONCLUSIVE_SCHEDULE_GAP"
        } else if rec
            .gaps
            .iter()
            .any(|g| g.starts_with("missing_input") || g.starts_with("omitted_input:"))
        {
            "E_INCONCLUSIVE_MISSING_INPUT"
        } else {
            "E_INCONCLUSIVE_TRUNCATED"
        };
        return inconclusive_report(
            archive,
            archive_path,
            code,
            &format!("recording is incomplete/inconclusive: {}", rec.gaps.join(", ")),
            missing,
            &covered_reqs,
        );
    }

    // 5. Reconstruct starting prestate & simulate baseline vs candidate commit-by-commit + reopen.
    let prestate = match archive.initial_prestate_tables() {
        Ok(p) => p,
        Err(e) => {
            return inconclusive_report(
                archive,
                archive_path,
                "E_INCONCLUSIVE_MISSING_INPUT",
                &format!("failed to reconstruct DB prestate: {e}"),
                vec!["missing_input:prestate".into()],
                &covered_reqs,
            );
        }
    };
    let mut base_db = MemDb::from_prestate(prestate.clone());
    let mut base_replies: BTreeMap<String, (i64, String)> = BTreeMap::new();
    let mut base_txs: Vec<(String, Vec<StagedWrite>)> = Vec::new();
    for ev in &archive.events {
        match ev.kind {
            RunEventKind::TxCommitIntent => {
                let mut ws = Vec::new();
                if let Some(arr) = ev.payload.get("writes").and_then(Json::as_arr) {
                    for wj in arr {
                        if let Ok(w) = StagedWrite::from_json(wj) {
                            ws.push(w);
                        }
                    }
                }
                base_txs.push((ev.request_id.clone(), ws));
            }
            RunEventKind::TxOutcome => {
                let ok = ev.payload.get("outcome").and_then(Json::as_str) == Some("committed");
                if ok {
                    if let Some((_, ws)) = base_txs.iter().rev().find(|(r, _)| r == &ev.request_id) {
                        let _ = base_db.begin_tx();
                        for w in ws {
                            let _ = base_db.stage(w.clone());
                        }
                        let _ = base_db.commit();
                    }
                }
            }
            RunEventKind::ResponseSent => {
                let st = ev.payload.get("status").and_then(Json::as_i64).unwrap_or(200);
                let body = ev
                    .payload
                    .get("body")
                    .and_then(Json::as_str)
                    .unwrap_or("")
                    .to_owned();
                base_replies.insert(ev.request_id.clone(), (st, body));
            }
            _ => {}
        }
    }
    let base_reopened = base_db.reopen();

    // Execute candidate writes in isolated MemDb, checking atomicity invariants at every commit.
    let mut cand_db = MemDb::from_prestate(prestate);
    let mut first_wrong: Option<Json> = None;
    let mut fail_code: Option<&str> = None;
    let mut fail_req: Option<String> = None;
    let mut fail_span: Option<SpanRef> = None;
    let mut fail_callers: Vec<String> = Vec::new();
    let mut fail_expected: Option<Json> = None;
    let mut fail_actual: Option<Json> = None;
    let mut fail_detail: Option<String> = None;
    let mut cand_reqs: BTreeSet<String> = BTreeSet::new();

    for req_exec in &candidate.requests_executed {
        cand_reqs.insert(req_exec.request_id.clone());
        let before_db = cand_db.clone();
        if req_exec.committed {
            let _ = cand_db.begin_tx();
            for w in &req_exec.writes {
                if let Err(e) = cand_db.stage(w.clone()) {
                    fail_code = Some("E_DURABLE_MISMATCH");
                    fail_req = Some(req_exec.request_id.clone());
                    fail_span = req_exec.span.clone();
                    fail_callers = req_exec.callers.clone();
                    fail_detail = Some(format!("write failed at durable boundary: {e}"));
                    first_wrong = Some(Json::obj([
                        ("request_id", Json::s(&req_exec.request_id)),
                        ("table", Json::s(&w.table)),
                        ("pk", Json::s(&w.pk)),
                        ("op", Json::s(&w.op)),
                        ("detail", Json::s(e)),
                    ]));
                    break;
                }
            }
            if fail_code.is_none() {
                if let Err(e) = cand_db.commit() {
                    fail_code = Some("E_DURABLE_MISMATCH");
                    fail_req = Some(req_exec.request_id.clone());
                    fail_span = req_exec.span.clone();
                    fail_callers = req_exec.callers.clone();
                    fail_detail = Some(format!("commit failed: {e}"));
                    break;
                }
            }
        }
        // Check contract expected_i64 incrementally FIRST so an extra ledger/balance write
        // (e.g. 12,000 vs 7,500 hidden behind HTTP 201) pinpoints the exact first extra write
        // even if it also breaks receipts/debits parity.
        if fail_code.is_none() {
            if let Some(c) = contract {
                for (path, &want) in &c.expected_i64 {
                    if let Some((table, pk, col)) = split3(path) {
                        if let Some(got) = cand_db.get_i64(table, pk, col) {
                            let prev = before_db.get_i64(table, pk, col);
                            if got != want && prev != Some(got) && (got > want || req_exec.committed) {
                                // Only flag immediately if value crossed past target (e.g. extra charge 12,000 > 7,500).
                                if got > want && prev.is_some_and(|p| p <= want) {
                                    fail_code = Some("E_DURABLE_MISMATCH");
                                    fail_req = Some(req_exec.request_id.clone());
                                    fail_span = req_exec.span.clone();
                                    fail_callers = req_exec.callers.clone();
                                    fail_expected = Some(Json::Int(want));
                                    fail_actual = Some(Json::Int(got));
                                    fail_detail = Some(format!(
                                        "extra write to `{path}` on request `{}` (HTTP {}): got {got}, expected {want}",
                                        req_exec.request_id, req_exec.response_status
                                    ));
                                    first_wrong = Some(Json::obj([
                                        ("request_id", Json::s(&req_exec.request_id)),
                                        ("boundary", Json::s("tx_commit")),
                                        ("table", Json::s(table)),
                                        ("pk", Json::s(pk)),
                                        ("column", Json::s(col)),
                                        ("before", prev.map(Json::Int).unwrap_or(Json::Null)),
                                        ("actual", Json::Int(got)),
                                        ("expected", Json::Int(want)),
                                    ]));
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        // Check commit-boundary invariants (catches receipt-without-debit / debit-without-receipt
        // and split writes even when HTTP 201 is returned!).
        if fail_code.is_none() {
            let check_atomic = contract.is_none_or(|c| c.require_tx_atomicity);
            if check_atomic && req_exec.committed {
                let receipts_delta = cand_db.row_count("receipts") as i64 - before_db.row_count("receipts") as i64;
                let debits_delta = cand_db.row_count("debits") as i64 - before_db.row_count("debits") as i64;
                let ledger_delta = cand_db.sum_i64("ledger", "cents") - before_db.sum_i64("ledger", "cents");
                if (cand_db.tables.contains_key("receipts") && cand_db.tables.contains_key("debits"))
                    && receipts_delta != debits_delta
                {
                    fail_code = Some("E_TX_ATOMICITY");
                    fail_req = Some(req_exec.request_id.clone());
                    fail_span = req_exec.span.clone();
                    fail_callers = req_exec.callers.clone();
                    fail_expected = Some(Json::obj([("receipts_delta", Json::Int(receipts_delta)), ("debits_delta", Json::Int(receipts_delta))]));
                    fail_actual = Some(Json::obj([("receipts_delta", Json::Int(receipts_delta)), ("debits_delta", Json::Int(debits_delta)), ("status", Json::Int(req_exec.response_status))]));
                    fail_detail = Some(format!(
                        "durable boundary atomicity violation on request `{}` despite HTTP {}: receipts_delta={receipts_delta} != debits_delta={debits_delta}",
                        req_exec.request_id, req_exec.response_status
                    ));
                    first_wrong = Some(Json::obj([
                        ("request_id", Json::s(&req_exec.request_id)),
                        ("boundary", Json::s("tx_commit")),
                        ("kind", Json::s("tx_atomicity")),
                        ("receipts_delta", Json::Int(receipts_delta)),
                        ("debits_delta", Json::Int(debits_delta)),
                    ]));
                } else if cand_db.tables.contains_key("receipts")
                    && cand_db.tables.contains_key("ledger")
                    && ((receipts_delta > 0 && ledger_delta == 0)
                        || (receipts_delta == 0 && ledger_delta > 0))
                {
                    fail_code = Some("E_TX_ATOMICITY");
                    fail_req = Some(req_exec.request_id.clone());
                    fail_span = req_exec.span.clone();
                    fail_callers = req_exec.callers.clone();
                    fail_expected = Some(Json::obj([("receipt_and_debit_paired", Json::Bool(true))]));
                    fail_actual = Some(Json::obj([
                        ("receipts_delta", Json::Int(receipts_delta)),
                        ("ledger_delta_cents", Json::Int(ledger_delta)),
                        ("status", Json::Int(req_exec.response_status)),
                    ]));
                    fail_detail = Some(format!(
                        "durable boundary split write on request `{}` despite HTTP {}: receipts_delta={receipts_delta}, ledger_delta_cents={ledger_delta}",
                        req_exec.request_id, req_exec.response_status
                    ));
                    first_wrong = Some(Json::obj([
                        ("request_id", Json::s(&req_exec.request_id)),
                        ("boundary", Json::s("tx_commit")),
                        ("kind", Json::s("split_write")),
                        ("receipts_delta", Json::Int(receipts_delta)),
                        ("ledger_delta_cents", Json::Int(ledger_delta)),
                    ]));
                }
            }
        }
        if fail_code.is_some() {
            break;
        }
    }

    let cand_reopened = cand_db.reopen();

    // 6. Strict ownership / handle cleanup accounting (catches leaks, double-open, double-close,
    //    and close-without-open).
    let mut open_map: BTreeMap<LogicalHandle, String> = BTreeMap::new();
    let mut ownership_violations = candidate.ownership_violations.clone();
    for (h, k) in &candidate.opened_handles {
        if open_map.insert(*h, k.clone()).is_some() {
            ownership_violations.push(format!("double_open:{}", h.label()));
        }
    }
    for h in &candidate.closed_handles {
        if open_map.remove(h).is_none() {
            ownership_violations.push(format!("close_without_open_or_double_close:{}", h.label()));
        }
    }
    let leaked_handles: Vec<Json> = open_map
        .iter()
        .map(|(h, k)| Json::obj([("handle", Json::s(h.label())), ("kind", Json::s(k))]))
        .collect();
    let ownership_ok = leaked_handles.is_empty() && ownership_violations.is_empty();
    let ownership = Json::obj([
        ("opened", Json::Uint(candidate.opened_handles.len() as u64)),
        ("closed", Json::Uint(candidate.closed_handles.len() as u64)),
        ("leaked", Json::Arr(leaked_handles.clone())),
        (
            "violations",
            Json::Arr(ownership_violations.iter().map(Json::s).collect()),
        ),
        ("complete", Json::Bool(ownership_ok)),
    ]);

    // 7. If we have NO contract: compare against baseline recording; any diff => DIFF_FOR_REVIEW (exit 2)!
    let Some(contract) = contract else {
        let mut diffs = Vec::new();
        if cand_reopened.tables != base_reopened.tables {
            diffs.push("durable_state_changed");
        }
        for req_exec in &candidate.requests_executed {
            if let Some((bst, bbody)) = base_replies.get(&req_exec.request_id) {
                if *bst != req_exec.response_status || bbody != &req_exec.response_body {
                    diffs.push("response_changed");
                }
            }
        }
        if cand_reqs != covered_reqs.iter().cloned().collect() {
            diffs.push("request_set_changed");
        }
        if !ownership_ok {
            let mut detail_parts = Vec::new();
            if !open_map.is_empty() {
                detail_parts.push(format!("{} leaked handle(s)", open_map.len()));
            }
            if !ownership_violations.is_empty() {
                detail_parts.push(format!("ownership violation(s): {}", ownership_violations.join(", ")));
            }
            return DiagnosisReport {
                schema_version: 3,
                command: "prove".into(),
                verdict: "fail".into(),
                error_code: "E_LEAKED_HANDLE".into(),
                exit_code: EXIT_FAIL,
                request_id: covered_reqs.first().cloned(),
                span: None,
                callers: Vec::new(),
                first_wrong_effect: Some(Json::obj([
                    ("kind", Json::s("ownership_error")),
                    ("leaked", Json::Arr(leaked_handles)),
                    ("violations", Json::Arr(ownership_violations.iter().map(Json::s).collect())),
                ])),
                expected: Some(Json::obj([("leaked_count", Json::Uint(0)), ("violation_count", Json::Uint(0))])),
                actual: Some(Json::obj([
                    ("leaked_count", Json::Uint(open_map.len() as u64)),
                    ("violation_count", Json::Uint(ownership_violations.len() as u64)),
                ])),
                ownership,
                missing_evidence: Vec::new(),
                confidence_scope: scope_json(archive, &covered_reqs, false),
                next_command: format!("slime rewind {archive_path} --at end --json"),
                detail: detail_parts.join("; "),
                diff_preview: None,
                emitted_test: None,
                extra_fields: BTreeMap::new(),
            };
        }
        if let Some(code) = fail_code {
            return DiagnosisReport {
                schema_version: 3,
                command: "prove".into(),
                verdict: "fail".into(),
                error_code: code.into(),
                exit_code: EXIT_FAIL,
                request_id: fail_req,
                span: fail_span,
                callers: fail_callers,
                first_wrong_effect: first_wrong,
                expected: fail_expected,
                actual: fail_actual,
                ownership,
                missing_evidence: Vec::new(),
                confidence_scope: scope_json(archive, &covered_reqs, false),
                next_command: format!("slime rewind {archive_path} --at commit --json"),
                detail: fail_detail.unwrap_or_else(|| "durable invariant failed".into()),
                diff_preview: None,
                emitted_test: None,
                extra_fields: BTreeMap::new(),
            };
        }
        if !diffs.is_empty() {
            return DiagnosisReport {
                schema_version: 3,
                command: "prove".into(),
                verdict: "diff_for_review".into(),
                error_code: "E_DIFF_UNSPECIFIED".into(),
                exit_code: EXIT_DIFF_FOR_REVIEW,
                request_id: covered_reqs.first().cloned(),
                span: candidate.requests_executed.first().and_then(|r| r.span.clone()),
                callers: Vec::new(),
                first_wrong_effect: Some(Json::obj([("diffs", Json::Arr(diffs.iter().map(|d| Json::s(*d)).collect()))])),
                expected: Some(base_reopened.summary_json()),
                actual: Some(cand_reopened.summary_json()),
                ownership,
                missing_evidence: vec!["no_expected_contract".into()],
                confidence_scope: scope_json(archive, &covered_reqs, false),
                next_command: format!("slime prove {archive_path} --candidate <pkg> --expect <contract> --json"),
                detail: format!(
                    "behavior differs ({}) with no expected contract; review diff (not inferred as repair)",
                    diffs.join(", ")
                ),
                diff_preview: None,
                emitted_test: None,
                extra_fields: BTreeMap::new(),
            };
        }
        return DiagnosisReport {
            schema_version: 3,
            command: "prove".into(),
            verdict: "pass".into(),
            error_code: "OK".into(),
            exit_code: EXIT_PASS,
            request_id: covered_reqs.first().cloned(),
            span: None,
            callers: Vec::new(),
            first_wrong_effect: None,
            expected: Some(base_reopened.summary_json()),
            actual: Some(cand_reopened.summary_json()),
            ownership,
            missing_evidence: Vec::new(),
            confidence_scope: scope_json(archive, &covered_reqs, false),
            next_command: format!("slime rewind {archive_path} --at commit --json"),
            detail: "self-replay matched decisions, receipts, reopened durable state, and handle cleanup".into(),
            diff_preview: None,
            emitted_test: None,
            extra_fields: BTreeMap::new(),
        };
    };

    // 8. Check contract failures in priority order.
    if let Some(code) = fail_code {
        return DiagnosisReport {
            schema_version: 3,
            command: "prove".into(),
            verdict: "fail".into(),
            error_code: code.into(),
            exit_code: EXIT_FAIL,
            request_id: fail_req,
            span: fail_span,
            callers: fail_callers,
            first_wrong_effect: first_wrong,
            expected: fail_expected,
            actual: fail_actual,
            ownership,
            missing_evidence: Vec::new(),
            confidence_scope: scope_json(archive, &covered_reqs, true),
            next_command: format!("slime rewind {archive_path} --at commit --json"),
            detail: fail_detail.unwrap_or_else(|| "contract check failed".into()),
            diff_preview: None,
            emitted_test: None,
            extra_fields: BTreeMap::new(),
        };
    }

    if contract.require_all_requests {
        for req_id in &covered_reqs {
            if !cand_reqs.contains(req_id) {
                return DiagnosisReport {
                    schema_version: 3,
                    command: "prove".into(),
                    verdict: "fail".into(),
                    error_code: "E_DROPPED_REQUEST".into(),
                    exit_code: EXIT_FAIL,
                    request_id: Some(req_id.clone()),
                    span: None,
                    callers: Vec::new(),
                    first_wrong_effect: Some(Json::obj([("kind", Json::s("dropped_request")), ("request_id", Json::s(req_id))])),
                    expected: Some(Json::Arr(covered_reqs.iter().map(Json::s).collect())),
                    actual: Some(Json::Arr(cand_reqs.iter().map(Json::s).collect())),
                    ownership,
                    missing_evidence: Vec::new(),
                    confidence_scope: scope_json(archive, &covered_reqs, true),
                    next_command: format!("slime rewind {archive_path} --request {req_id} --json"),
                    detail: format!("candidate dropped recorded request `{req_id}`"),
                    diff_preview: None,
                    emitted_test: None,
                    extra_fields: BTreeMap::new(),
                };
            }
        }
    }

    if contract.check_validation_probe && candidate.validation_probe_rejected == Some(false) {
        return DiagnosisReport {
            schema_version: 3,
            command: "prove".into(),
            verdict: "fail".into(),
            error_code: "E_VALIDATION_BYPASS".into(),
            exit_code: EXIT_FAIL,
            request_id: covered_reqs.first().cloned(),
            span: candidate.requests_executed.first().and_then(|r| r.span.clone()),
            callers: Vec::new(),
            first_wrong_effect: Some(Json::obj([("kind", Json::s("validation_bypass"))])),
            expected: Some(Json::obj([("invalid_qty_rejected", Json::Bool(true))])),
            actual: Some(Json::obj([("invalid_qty_rejected", Json::Bool(false))])),
            ownership,
            missing_evidence: Vec::new(),
            confidence_scope: scope_json(archive, &covered_reqs, true),
            next_command: format!("slime prove {archive_path} --candidate <pkg> --expect <contract> --json"),
            detail: "candidate skipped input validation (accepted invalid/oversell probe or hardcoded response)".into(),
            diff_preview: None,
            emitted_test: None,
            extra_fields: BTreeMap::new(),
        };
    }

    for (path, &want) in &contract.expected_i64 {
        let Some((table, pk, col)) = split3(path) else {
            return inconclusive_report(
                archive,
                archive_path,
                "E_INCONCLUSIVE_UNKNOWN_SCHEMA",
                &format!("invalid expected_i64 path `{path}` (expected table.pk.col)"),
                vec![format!("invalid_contract_path:{path}")],
                &covered_reqs,
            );
        };
        let got = cand_reopened.get_i64(table, pk, col);
        if got != Some(want) {
            return DiagnosisReport {
                schema_version: 3,
                command: "prove".into(),
                verdict: "fail".into(),
                error_code: "E_DURABLE_MISMATCH".into(),
                exit_code: EXIT_FAIL,
                request_id: candidate.requests_executed.last().map(|r| r.request_id.clone()),
                span: candidate.requests_executed.last().and_then(|r| r.span.clone()),
                callers: Vec::new(),
                first_wrong_effect: Some(Json::obj([
                    ("boundary", Json::s("reopen")),
                    ("table", Json::s(table)),
                    ("pk", Json::s(pk)),
                    ("column", Json::s(col)),
                    ("expected", Json::Int(want)),
                    ("actual", got.map(Json::Int).unwrap_or(Json::Null)),
                ])),
                expected: Some(Json::Int(want)),
                actual: got.map(Json::Int),
                ownership,
                missing_evidence: Vec::new(),
                confidence_scope: scope_json(archive, &covered_reqs, true),
                next_command: format!("slime rewind {archive_path} --at commit --json"),
                detail: format!(
                    "reopened durable state mismatch at `{path}`: actual {:?}, expected {want}",
                    got
                ),
                diff_preview: None,
                emitted_test: None,
                extra_fields: BTreeMap::new(),
            };
        }
    }

    for (table, &want) in &contract.expected_row_counts {
        let got = cand_reopened.row_count(table);
        if got != want {
            return DiagnosisReport {
                schema_version: 3,
                command: "prove".into(),
                verdict: "fail".into(),
                error_code: "E_DURABLE_MISMATCH".into(),
                exit_code: EXIT_FAIL,
                request_id: candidate.requests_executed.last().map(|r| r.request_id.clone()),
                span: None,
                callers: Vec::new(),
                first_wrong_effect: Some(Json::obj([
                    ("boundary", Json::s("reopen")),
                    ("table", Json::s(table)),
                    ("expected_rows", Json::Uint(want as u64)),
                    ("actual_rows", Json::Uint(got as u64)),
                ])),
                expected: Some(Json::Uint(want as u64)),
                actual: Some(Json::Uint(got as u64)),
                ownership,
                missing_evidence: Vec::new(),
                confidence_scope: scope_json(archive, &covered_reqs, true),
                next_command: format!("slime rewind {archive_path} --at commit --json"),
                detail: format!("row count mismatch in `{table}`: actual {got}, expected {want}"),
                diff_preview: None,
                emitted_test: None,
                extra_fields: BTreeMap::new(),
            };
        }
    }

    if let Some(want_status) = contract.expected_response_status {
        for req_exec in &candidate.requests_executed {
            if req_exec.response_status != want_status {
                return DiagnosisReport {
                    schema_version: 3,
                    command: "prove".into(),
                    verdict: "fail".into(),
                    error_code: "E_RESPONSE_MISMATCH".into(),
                    exit_code: EXIT_FAIL,
                    request_id: Some(req_exec.request_id.clone()),
                    span: req_exec.span.clone(),
                    callers: req_exec.callers.clone(),
                    first_wrong_effect: Some(Json::obj([
                        ("kind", Json::s("response_status")),
                        ("request_id", Json::s(&req_exec.request_id)),
                        ("expected", Json::Int(want_status)),
                        ("actual", Json::Int(req_exec.response_status)),
                    ])),
                    expected: Some(Json::Int(want_status)),
                    actual: Some(Json::Int(req_exec.response_status)),
                    ownership,
                    missing_evidence: Vec::new(),
                    confidence_scope: scope_json(archive, &covered_reqs, true),
                    next_command: format!("slime rewind {archive_path} --request {} --json", req_exec.request_id),
                    detail: format!(
                        "response status mismatch on request `{}`: actual {}, expected {want_status}",
                        req_exec.request_id, req_exec.response_status
                    ),
                    diff_preview: None,
                    emitted_test: None,
                    extra_fields: BTreeMap::new(),
                };
            }
        }
    }

    for needle in &contract.expected_response_contains {
        let hit = candidate
            .requests_executed
            .iter()
            .any(|r| r.response_body.contains(needle));
        if !hit {
            return DiagnosisReport {
                schema_version: 3,
                command: "prove".into(),
                verdict: "fail".into(),
                error_code: "E_RESPONSE_MISMATCH".into(),
                exit_code: EXIT_FAIL,
                request_id: candidate.requests_executed.last().map(|r| r.request_id.clone()),
                span: None,
                callers: Vec::new(),
                first_wrong_effect: Some(Json::obj([("kind", Json::s("response_body")), ("missing", Json::s(needle))])),
                expected: Some(Json::s(needle)),
                actual: candidate.requests_executed.last().map(|r| Json::s(&r.response_body)),
                ownership,
                missing_evidence: Vec::new(),
                confidence_scope: scope_json(archive, &covered_reqs, true),
                next_command: format!("slime rewind {archive_path} --at end --json"),
                detail: format!("expected receipt/response fragment `{needle}` not found"),
                diff_preview: None,
                emitted_test: None,
                extra_fields: BTreeMap::new(),
            };
        }
    }

    let mut invariant_gap = None;
    for inv in &contract.invariants {
        if let Some((code, msg)) = check_invariant_with_code(inv, &cand_reopened) {
            if code == "E_INCONCLUSIVE_MISSING_INPUT" {
                invariant_gap.get_or_insert(msg);
                continue;
            }
            return DiagnosisReport {
                schema_version: 3,
                command: "prove".into(),
                verdict: "fail".into(),
                error_code: code.into(),
                exit_code: EXIT_FAIL,
                request_id: candidate.requests_executed.last().map(|r| r.request_id.clone()),
                span: None,
                callers: Vec::new(),
                first_wrong_effect: Some(Json::obj([("kind", Json::s("invariant_failed")), ("invariant", Json::s(inv)), ("detail", Json::s(&msg))])),
                expected: Some(Json::s(inv)),
                actual: Some(Json::s(&msg)),
                ownership,
                missing_evidence: Vec::new(),
                confidence_scope: scope_json(archive, &covered_reqs, true),
                next_command: format!("slime rewind {archive_path} --at commit --json"),
                detail: format!("invariant `{inv}` violated: {msg}"),
                diff_preview: None,
                emitted_test: None,
                extra_fields: BTreeMap::new(),
            };
        }
    }

    if let Some(msg) = invariant_gap {
        return inconclusive_report(archive, archive_path, "E_INCONCLUSIVE_MISSING_INPUT",
            &msg, vec![format!("missing_input:invariant:{msg}")], &covered_reqs);
    }

    // Verify retry receipt consistency against the candidate's own original receipt for the same
    // `order_key` (never depends on baseline answers, so valid repairs still pass!).
    let mut req_meta: BTreeMap<String, (String, bool)> = BTreeMap::new();
    for ev in &archive.events {
        if ev.kind == RunEventKind::RequestStart {
            if let Some(body) = ev.payload.get("body").and_then(Json::as_obj) {
                let order_key = body
                    .get("order_key")
                    .and_then(Json::as_str)
                    .unwrap_or(&ev.request_id)
                    .to_owned();
                let is_retry = body
                    .get("is_retry")
                    .and_then(Json::as_bool)
                    .unwrap_or(false);
                req_meta.insert(ev.request_id.clone(), (order_key, is_retry));
            }
        }
    }
    let mut first_receipt: BTreeMap<String, (i64, Option<i64>)> = BTreeMap::new();
    for req_exec in &candidate.requests_executed {
        let Some((order_key, is_retry)) = req_meta.get(&req_exec.request_id) else {
            continue;
        };
        let got_stock = crate::mini_json::parse(&req_exec.response_body)
            .ok()
            .and_then(|j| j.get("stock").and_then(Json::as_i64));
        if !*is_retry {
            first_receipt
                .entry(order_key.clone())
                .or_insert((req_exec.response_status, got_stock));
        } else if let Some(&(orig_status, orig_stock)) = first_receipt.get(order_key) {
            if (req_exec.response_status, got_stock) != (orig_status, orig_stock) {
                return DiagnosisReport {
                    schema_version: 3,
                    command: "prove".into(),
                    verdict: "fail".into(),
                    error_code: "E_RESPONSE_MISMATCH".into(),
                    exit_code: EXIT_FAIL,
                    request_id: Some(req_exec.request_id.clone()),
                    span: req_exec.span.clone(),
                    callers: req_exec.callers.clone(),
                    first_wrong_effect: Some(Json::obj([
                        ("kind", Json::s("retry_receipt_mismatch")),
                        ("order_key", Json::s(order_key)),
                        ("request_id", Json::s(&req_exec.request_id)),
                    ])),
                    expected: Some(Json::obj([
                        ("status", Json::Int(orig_status)),
                        ("receipt_stock", orig_stock.map(Json::Int).unwrap_or(Json::Null)),
                    ])),
                    actual: Some(Json::obj([
                        ("status", Json::Int(req_exec.response_status)),
                        ("receipt_stock", got_stock.map(Json::Int).unwrap_or(Json::Null)),
                    ])),
                    ownership,
                    missing_evidence: Vec::new(),
                    confidence_scope: scope_json(archive, &covered_reqs, true),
                    next_command: format!("slime rewind {archive_path} --request {} --json", req_exec.request_id),
                    detail: format!(
                        "retry request `{}` returned receipt ({}, {:?}), expected original receipt ({orig_status}, {:?}) for order `{order_key}`",
                        req_exec.request_id, req_exec.response_status, got_stock, orig_stock
                    ),
                    diff_preview: None,
                    emitted_test: None,
                    extra_fields: BTreeMap::new(),
                };
            }
        }
    }

    if contract.require_handle_cleanup && !ownership_ok {
        let mut detail_parts = Vec::new();
        if !open_map.is_empty() {
            detail_parts.push(format!("{} leaked handle(s) remained open after request exit", open_map.len()));
        }
        if !ownership_violations.is_empty() {
            detail_parts.push(format!("ownership violation(s): {}", ownership_violations.join(", ")));
        }
        return DiagnosisReport {
            schema_version: 3,
            command: "prove".into(),
            verdict: "fail".into(),
            error_code: "E_LEAKED_HANDLE".into(),
            exit_code: EXIT_FAIL,
            request_id: candidate.requests_executed.last().map(|r| r.request_id.clone()),
            span: None,
            callers: Vec::new(),
            first_wrong_effect: Some(Json::obj([
                ("kind", Json::s("ownership_error")),
                ("leaked", Json::Arr(leaked_handles)),
                ("violations", Json::Arr(ownership_violations.iter().map(Json::s).collect())),
            ])),
            expected: Some(Json::obj([("leaked_count", Json::Uint(0)), ("violation_count", Json::Uint(0))])),
            actual: Some(Json::obj([
                ("leaked_count", Json::Uint(open_map.len() as u64)),
                ("violation_count", Json::Uint(ownership_violations.len() as u64)),
            ])),
            ownership,
            missing_evidence: Vec::new(),
            confidence_scope: scope_json(archive, &covered_reqs, true),
            next_command: format!("slime rewind {archive_path} --at end --json"),
            detail: detail_parts.join("; "),
            diff_preview: None,
            emitted_test: None,
            extra_fields: BTreeMap::new(),
        };
    }

    DiagnosisReport {
        schema_version: 3,
        command: "prove".into(),
        verdict: "pass".into(),
        error_code: "OK".into(),
        exit_code: EXIT_PASS,
        request_id: covered_reqs.first().cloned(),
        span: None,
        callers: Vec::new(),
        first_wrong_effect: None,
        expected: Some(cand_reopened.summary_json()),
        actual: Some(cand_reopened.summary_json()),
        ownership,
        missing_evidence: Vec::new(),
        confidence_scope: scope_json(archive, &covered_reqs, true),
        next_command: format!("slime prove {archive_path} --candidate <pkg> --expect <contract> --emit-test tests/repro.slime"),
        detail: "all contract assertions, receipts, reopened durable state, and handle cleanup passed".into(),
        diff_preview: None,
        emitted_test: None,
        extra_fields: BTreeMap::new(),
    }
}

pub fn validate_invariant(inv: &str) -> Result<(), String> {
    let norm = inv.replace(' ', "");
    match norm.as_str() {
        "receipt_count==debit_count" | "sum_debits==ledger_cents" => Ok(()),
        _ => parse_cmp_invariant(&norm).map(|_| ()),
    }
}

fn parse_cmp_invariant(norm: &str) -> Result<(&str, &str, i64), String> {
    for op in ["==", "!=", ">=", "<=", ">", "<"] {
        if let Some((lhs, rhs)) = norm.split_once(op) {
            let val = rhs
                .parse::<i64>()
                .map_err(|_| format!("unsupported invariant `{norm}` (expected integer RHS)"))?;
            match lhs {
                "stock" | "reserved" | "ledger_cents" | "ledger" | "receipt_count" | "debit_count" | "sum_debits" => {
                    return Ok((lhs, op, val));
                }
                _ => {
                    return Err(format!("unsupported invariant field `{lhs}` in `{norm}`"));
                }
            }
        }
    }
    Err(format!("unsupported invariant `{norm}`"))
}

fn cmp_i64(actual: i64, op: &str, want: i64) -> bool {
    match op {
        "==" => actual == want,
        "!=" => actual != want,
        ">=" => actual >= want,
        "<=" => actual <= want,
        ">" => actual > want,
        "<" => actual < want,
        _ => false,
    }
}

/// Evaluate a declared invariant against actual schema and rows. Missing data
/// is distinct from a measured zero on an empty, correctly typed relation.
pub fn check_invariant_with_code(inv: &str, db: &MemDb) -> Option<(&'static str, String)> {
    match evaluate_invariant(inv, db) {
        Ok(result) => result,
        Err(reason) => Some(("E_INCONCLUSIVE_MISSING_INPUT", reason)),
    }
}

fn evaluate_invariant(inv: &str, db: &MemDb) -> Result<Option<(&'static str, String)>, String> {
    let table = |name: &str| db.tables.get(name)
        .ok_or_else(|| format!("missing invariant table `{name}`"));
    let count = |name: &str| -> Result<i64, String> {
        i64::try_from(table(name)?.rows.len()).map_err(|_| format!("row count overflow in {name}"))
    };
    let sum = |name: &str, column: &str| -> Result<i64, String> {
        let relation = table(name)?;
        if !relation.columns.iter().any(|c| c == column) {
            return Err(format!("missing invariant column `{name}.{column}`"));
        }
        relation.rows.iter().try_fold(0i64, |total, row| {
            let value = row.cols.get(column).and_then(DbCell::as_i64)
                .ok_or_else(|| format!("expected integer at {name}.{}.{column}", row.pk))?;
            total.checked_add(value).ok_or_else(|| format!("aggregate overflow in {name}.{column}"))
        })
    };
    let norm = inv.replace(' ', "");
    let atomicity = "E_TX_ATOMICITY";
    let mismatch = "E_DURABLE_MISMATCH";
    let (code, field, value, op, want) = match norm.as_str() {
        "receipt_count==debit_count" => (atomicity, "receipt_count", count("receipts")?, "==", count("debits")?),
        "sum_debits==ledger_cents" => (atomicity, "sum_debits", sum("debits", "cents")?, "==", sum("ledger", "cents")?),
        _ => {
            let (field, op, want) = parse_cmp_invariant(&norm)?;
            let (code, value) = match field {
                "stock" | "reserved" => {
                    let mut checked = false;
                    for name in ["inventory", "balance"] {
                        if let Some(relation) = db.tables.get(name) {
                            for row in &relation.rows {
                                let value = row.cols.get(field).and_then(DbCell::as_i64)
                                    .ok_or_else(|| format!("expected integer at {name}.{}.{field}", row.pk))?;
                                checked = true;
                                if !cmp_i64(value, op, want) {
                                    return Ok(Some((mismatch, format!("{name}.{}.{field}={value} failed `{op} {want}`", row.pk))));
                                }
                            }
                        }
                    }
                    if !checked {
                        return Err(format!("no `{field}` rows found to satisfy `{norm}`"));
                    }
                    return Ok(None);
                }
                "ledger_cents" | "ledger" => {
                    let amount = if db.tables.contains_key("ledger") {
                        sum("ledger", "cents")?
                    } else {
                        sum("balance", "ledger")?
                    };
                    (mismatch, amount)
                }
                "receipt_count" => (atomicity, count("receipts")?),
                "debit_count" => (atomicity, count("debits")?),
                "sum_debits" => (atomicity, sum("debits", "cents")?),
                _ => return Err(format!("unsupported invariant `{norm}`")),
            };
            (code, field, value, op, want)
        }
    };
    Ok((!cmp_i64(value, op, want)).then(|| (code, format!("{field}={value} failed `{op} {want}`"))))
}

fn split3(path: &str) -> Option<(&str, &str, &str)> {
    let mut it = path.splitn(3, '.');
    Some((it.next()?, it.next()?, it.next()?))
}

fn scope_json(archive: &RequestArchive, reqs: &[String], has_contract: bool) -> Json {
    Json::obj([
        ("covered_requests", Json::Arr(reqs.iter().map(Json::s).collect())),
        ("covered_effects", Json::Arr(vec![Json::s("Db"), Json::s("Clock"), Json::s("Handle")])),
        ("contract_checked", Json::Bool(has_contract)),
        ("live_io", Json::Bool(false)),
        ("schema_id", Json::s(&archive.header.schema_id)),
        ("schema_version", Json::Uint(u64::from(archive.header.schema_version))),
        ("provider_id", Json::s(&archive.header.provider_id)),
        ("abi_version", Json::s(&archive.header.abi_version)),
        ("compiler_version", Json::s(&archive.header.compiler_version)),
        (
            "invalidated_by",
            Json::Arr(vec![
                Json::s("compiler_version"),
                Json::s("abi_version"),
                Json::s("provider_id"),
                Json::s("schema_id"),
                Json::s("schema_version"),
                Json::s("build_options"),
            ]),
        ),
    ])
}

fn inconclusive_report(
    archive: &RequestArchive,
    archive_path: &str,
    code: &str,
    detail: &str,
    missing: Vec<String>,
    covered: &[String],
) -> DiagnosisReport {
    DiagnosisReport {
        schema_version: 3,
        command: "prove".into(),
        verdict: "inconclusive".into(),
        error_code: code.into(),
        exit_code: EXIT_INCONCLUSIVE,
        request_id: covered.first().cloned(),
        span: None,
        callers: Vec::new(),
        first_wrong_effect: None,
        expected: None,
        actual: None,
        ownership: Json::obj([("opened", Json::Uint(0)), ("closed", Json::Uint(0)), ("leaked", Json::Arr(Vec::new())), ("complete", Json::Bool(false))]),
        missing_evidence: missing,
        confidence_scope: scope_json(archive, covered, false),
        next_command: format!("slime rewind {archive_path} --at end --json"),
        detail: detail.into(),
        diff_preview: None,
        emitted_test: None,
        extra_fields: BTreeMap::new(),
    }
}

fn is_seq_contiguous(events: &[RequestEvent]) -> bool {
    events
        .iter()
        .enumerate()
        .all(|(i, ev)| ev.seq == (i + 1) as u64)
}

fn renumber_if_pruned(events: &mut [RequestEvent], orig_contiguous: bool, orig_len: usize) {
    if orig_contiguous && events.len() < orig_len {
        for (i, ev) in events.iter_mut().enumerate() {
            ev.seq = (i + 1) as u64;
        }
    }
}

/// Minimize event history while strictly preserving causal dependencies (`TxPrestate`,
/// `RequestStart`, `HandleOpen` for referenced handles, `TxCommitIntent`/`TxOutcome` pairs)
/// and preserving the exact failure signature produced by `predicate`.
pub fn minimize_request_archive(
    archive: &RequestArchive,
    mut predicate: impl FnMut(&RequestArchive) -> Option<String>,
) -> RequestArchive {
    let orig_contiguous = is_seq_contiguous(&archive.events);
    let orig_len = archive.events.len();
    let Some(target_sig) = predicate(archive) else {
        return archive.clone();
    };
    let mut kept_reqs: Vec<String> = Vec::new();
    for ev in &archive.events {
        if ev.kind == RunEventKind::RequestStart
            && !ev.request_id.is_empty()
            && !kept_reqs.contains(&ev.request_id)
        {
            kept_reqs.push(ev.request_id.clone());
        }
    }
    // Delta-debug by removing entire request groups first (preserving causal dependencies!).
    let mut chunk = (kept_reqs.len() / 2).max(1);
    while kept_reqs.len() > 1 {
        let mut removed = false;
        let mut i = 0;
        while i < kept_reqs.len() {
            let end = (i + chunk).min(kept_reqs.len());
            if kept_reqs.len() <= end - i {
                break;
            }
            let drop_set: BTreeSet<&str> = kept_reqs[i..end].iter().map(String::as_str).collect();
            let mut trial = archive.clone();
            let mut needed_handles = BTreeSet::new();
            for ev in &trial.events {
                if !ev.request_id.is_empty() && !drop_set.contains(ev.request_id.as_str()) {
                    if let Some(h) = ev.handle {
                        needed_handles.insert(h);
                    }
                }
            }
            trial.events.retain(|ev| {
                ev.kind == RunEventKind::TxPrestate
                    || ev.request_id.is_empty()
                    || !drop_set.contains(ev.request_id.as_str())
                    || (ev.kind == RunEventKind::HandleOpen
                        && ev.handle.is_some_and(|h| needed_handles.contains(&h)))
            });
            renumber_if_pruned(&mut trial.events, orig_contiguous, orig_len);
            if predicate(&trial).as_deref() == Some(target_sig.as_str()) {
                kept_reqs.drain(i..end);
                removed = true;
            } else {
                i += chunk;
            }
        }
        if chunk == 1 && !removed {
            break;
        }
        chunk = (chunk / 2).max(1);
    }

    let final_reqs: BTreeSet<&str> = kept_reqs.iter().map(String::as_str).collect();
    let mut out = archive.clone();
    out.events.retain(|ev| {
        ev.kind == RunEventKind::TxPrestate
            || ev.request_id.is_empty()
            || final_reqs.contains(ev.request_id.as_str())
    });
    renumber_if_pruned(&mut out.events, orig_contiguous, orig_len);
    out
}

/// A native socket opens before its request ID is known. Remove its entire
/// lifetime only when no other observation references the ID or handle.
/// A GET with a write, an interleaved task or an abnormal reply stays intact.
fn reduce_optional_gets(
    archive: &RequestArchive,
    contract: &ProofContract,
    selected: &BTreeSet<&str>,
) -> RequestArchive {
    use RunEventKind::{ClientDisconnect, HandleClose, HandleOpen, RequestStart, ResponseSent};
    let mut ids = BTreeMap::new();
    let mut net_handles = BTreeMap::new();
    let mut open_net = BTreeSet::new();
    let mut open_other = BTreeMap::<LogicalHandle, BTreeMap<&str, usize>>::new();
    for event in &archive.events {
        if event.kind == RunEventKind::RecordGap {
            return archive.clone();
        }
        *ids.entry(event.request_id.as_str()).or_insert(0usize) += 1;
        let Some(handle) = event.handle else { continue };
        let kind = event.payload.get("handle_kind").and_then(Json::as_str);
        let is_net = matches!(event.kind, RequestStart | ResponseSent | ClientDisconnect)
            || kind == Some("NetConn");
        let is_other = kind.is_some_and(|k| k != "NetConn");
        if event.kind == HandleOpen {
            if kind == Some("NetConn") {
                open_net.insert(handle);
            } else if let Some(other) = kind {
                *open_other
                    .entry(handle)
                    .or_default()
                    .entry(other)
                    .or_insert(0usize) += 1;
            }
        }
        // Separate handle tables reuse (gen, slot). Only ignore events provably
        // scoped to another open family (DbConn/DbStmt/DbTx) — either via
        // `handle_kind != "NetConn"` or DB-specific event/payload fields from
        // `slime-rt-record` — never an unattributed event while `DbConn` is open.
        let is_db_event = matches!(
            event.kind,
            RunEventKind::TxPrestate | RunEventKind::TxCommitIntent | RunEventKind::TxOutcome
        ) || (event.kind == RunEventKind::CapCall
            && event.payload.get("stmt").is_some()
            && event.payload.get("tx").is_some()
            && event.payload.get("db_err").is_some());
        let is_proven_other = is_other
            || (!open_net.contains(&handle)
                && open_other.contains_key(&handle)
                && is_db_event);
        if is_net || !is_proven_other {
            *net_handles.entry(handle).or_insert(0usize) += 1;
        }
        if event.kind == HandleClose {
            if kind == Some("NetConn") {
                open_net.remove(&handle);
            } else if let Some(other) = kind {
                if let Some(families) = open_other.get_mut(&handle) {
                    if let Some(depth) = families.get_mut(other) {
                        *depth -= 1;
                        if *depth == 0 {
                            families.remove(other);
                        }
                    }
                    if families.is_empty() {
                        open_other.remove(&handle);
                    }
                }
            }
        }
    }

    let mut remove = BTreeSet::new();
    for (i, events) in archive.events.windows(4).enumerate() {
        let [open, start, reply, close] = events else { continue };
        let Some(handle) = open.handle else { continue };
        let id = start.request_id.as_str();
        if open.kind != HandleOpen || start.kind != RequestStart
            || reply.kind != ResponseSent || close.kind != HandleClose
            || !open.request_id.is_empty() || id.is_empty() || selected.contains(id)
            || reply.request_id != id || close.request_id != id || ids[id] != 3
            || net_handles[&handle] != 4 || events.iter().any(|e| e.handle != Some(handle))
            || [open, close].iter().any(|e| e.payload.get("handle_kind").and_then(Json::as_str) != Some("NetConn"))
        {
            continue;
        }
        let field = |key| start.payload.get(key).and_then(Json::as_str);
        let (Some(method), Some(path), Some(body)) = (field("method"), field("path"), field("body")) else {
            continue;
        };
        let Some(status) = contract.optional_get_status(method, path, body) else { continue };
        let Some(response) = reply.payload.get("body").and_then(Json::as_str) else { continue };
        if reply.payload.get("status").and_then(Json::as_i64) == Some(*status)
            && !contract.expected_response_contains.iter().any(|needle| response.contains(needle))
        {
            remove.extend(i..i + 4);
        }
    }
    let mut out = archive.clone();
    let mut idx = 0usize;
    out.events.retain(|_| {
        let keep = !remove.contains(&idx);
        idx += 1;
        keep
    });
    out
}

/// Native request bodies are JSON text. Only drop complete, unselected
/// request/reply pairs with no observed effects or shared identities. An
/// incomplete trace cannot establish independence.
fn preserve_typed_requests(archive: &RequestArchive, contract: &ProofContract) -> RequestArchive {
    if contract.require_all_requests
        || archive.truncated_tail
        || !archive.header.complete
        || archive.header.dropped_events != 0
        || archive.header.dropped_bytes != 0
        || archive.header.excluded_requests != 0
        || !archive.header.redacted_fields.is_empty()
    {
        return archive.clone();
    }
    let mut kept: BTreeSet<&str> = contract
        .response_status
        .keys()
        .chain(contract.response_body.keys())
        .chain(contract.after_i64.keys())
        .chain(contract.half_close.iter())
        .chain(contract.retry_of.keys())
        .chain(contract.retry_of.values())
        .chain(contract.identity_field.keys())
        .map(String::as_str)
        .collect();
    if !contract.optional_get_status.is_empty() {
        return reduce_optional_gets(archive, contract, &kept);
    }
    let mut started = BTreeSet::new();
    let mut replied = BTreeSet::new();
    let mut handles = BTreeMap::<LogicalHandle, BTreeSet<&str>>::new();
    let mut identities = BTreeMap::<(&str, String), BTreeSet<&str>>::new();
    let fields: BTreeSet<_> = contract
        .identity_field
        .values()
        .map(String::as_str)
        .collect();

    for event in &archive.events {
        let id = event.request_id.as_str();
        if let Some(handle) = event.handle {
            handles.entry(handle).or_default().insert(id);
        }
        match event.kind {
            RunEventKind::RequestStart => {
                if id.is_empty() || !started.insert(id) {
                    return archive.clone();
                }
                let parsed;
                let body = match event.payload.get("body") {
                    Some(Json::Str(text)) if text.is_empty() => continue,
                    Some(Json::Str(text)) => {
                        let Ok(value) = crate::mini_json::parse(text) else {
                            kept.insert(id);
                            continue;
                        };
                        parsed = value;
                        &parsed
                    }
                    Some(value) => value,
                    None => return archive.clone(),
                };
                for &field in &fields {
                    if let Some(value) = body.get(field) {
                        identities
                            .entry((field, value.to_compact()))
                            .or_default()
                            .insert(id);
                    }
                }
            }
            RunEventKind::ResponseSent => {
                if !started.contains(id) || !replied.insert(id) {
                    return archive.clone();
                }
                let Some(body) = event.payload.get("body").and_then(Json::as_str) else {
                    return archive.clone();
                };
                if contract
                    .expected_response_contains
                    .iter()
                    .any(|needle| body.contains(needle))
                {
                    kept.insert(id);
                }
            }
            RunEventKind::RecordGap => return archive.clone(),
            // Include the whole request when any observation may contribute
            // prestate, writes, nondeterminism, scheduling or handle evidence.
            _ => {
                kept.insert(id);
            }
        }
    }
    if started != replied {
        return archive.clone();
    }

    // Connect each group as a star. A traversal now follows transitive
    // siblings even when handles and identity fields alternate along a chain.
    let mut edges = BTreeMap::<&str, Vec<&str>>::new();
    for group in handles.values().chain(identities.values()) {
        let mut ids = group.iter().copied();
        if let Some(first) = ids.next() {
            for other in ids {
                edges.entry(first).or_default().push(other);
                edges.entry(other).or_default().push(first);
            }
        }
    }
    let mut pending = kept.iter().copied().collect::<Vec<_>>();
    while let Some(id) = pending.pop() {
        for &sibling in edges.get(id).into_iter().flatten() {
            if kept.insert(sibling) {
                pending.push(sibling);
            }
        }
    }
    let mut out = archive.clone();
    out.events
        .retain(|event| kept.contains(event.request_id.as_str()));
    out
}

/// Retain every causally required request for `contract` (all requests writing to
/// contracted tables, all retry requests, and every sibling sharing an `order_key` with a
/// kept request) while pruning unrelated read-only noise requests.
pub fn preserve_contract_causal_requests(
    archive: &RequestArchive,
    contract: &ProofContract,
) -> RequestArchive {
    if contract.contract_version == 2 {
        return preserve_typed_requests(archive, contract);
    }

    let mut contracted_tables: BTreeSet<&str> = BTreeSet::new();
    for path in contract.expected_i64.keys() {
        if let Some((t, _, _)) = split3(path) {
            contracted_tables.insert(t);
        }
    }
    for t in contract.expected_row_counts.keys() {
        contracted_tables.insert(t.as_str());
    }

    let mut order_keys: BTreeMap<String, String> = BTreeMap::new();
    let mut kept_reqs: BTreeSet<String> = BTreeSet::new();
    let mut kept_order_keys: BTreeSet<String> = BTreeSet::new();

    for ev in &archive.events {
        match ev.kind {
            RunEventKind::RequestStart => {
                if let Some(body) = ev.payload.get("body").and_then(Json::as_obj) {
                    let ok = body
                        .get("order_key")
                        .and_then(Json::as_str)
                        .unwrap_or(&ev.request_id)
                        .to_owned();
                    let is_retry = body
                        .get("is_retry")
                        .and_then(Json::as_bool)
                        .unwrap_or(false);
                    order_keys.insert(ev.request_id.clone(), ok.clone());
                    if is_retry {
                        kept_reqs.insert(ev.request_id.clone());
                        kept_order_keys.insert(ok);
                    }
                }
            }
            RunEventKind::TxCommitIntent => {
                let writes = ev
                    .payload
                    .get("writes")
                    .and_then(Json::as_arr)
                    .unwrap_or(&[]);
                let touches_contract = !writes.is_empty()
                    && (contracted_tables.is_empty()
                        || writes.iter().any(|w| {
                            w.get("table")
                                .and_then(Json::as_str)
                                .is_some_and(|t| contracted_tables.contains(t))
                        }));
                if touches_contract {
                    kept_reqs.insert(ev.request_id.clone());
                    if let Some(ok) = order_keys.get(&ev.request_id) {
                        kept_order_keys.insert(ok.clone());
                    }
                }
            }
            RunEventKind::ResponseSent => {
                let body = ev.payload.get("body").and_then(Json::as_str).unwrap_or("");
                if contract
                    .expected_response_contains
                    .iter()
                    .any(|n| body.contains(n))
                {
                    kept_reqs.insert(ev.request_id.clone());
                    if let Some(ok) = order_keys.get(&ev.request_id) {
                        kept_order_keys.insert(ok.clone());
                    }
                }
            }
            _ => {}
        }
    }

    // Fixed-point closure: include every sibling sharing an `order_key` with any kept request.
    loop {
        let before = kept_reqs.len();
        for (req_id, ok) in &order_keys {
            if kept_order_keys.contains(ok) {
                kept_reqs.insert(req_id.clone());
            } else if kept_reqs.contains(req_id) {
                kept_order_keys.insert(ok.clone());
            }
        }
        if kept_reqs.len() == before {
            break;
        }
    }

    if kept_reqs.is_empty() {
        return archive.clone();
    }
    let orig_contiguous = is_seq_contiguous(&archive.events);
    let orig_len = archive.events.len();
    let mut out = archive.clone();
    out.events.retain(|ev| {
        ev.kind == RunEventKind::TxPrestate
            || ev.request_id.is_empty()
            || kept_reqs.contains(&ev.request_id)
    });
    renumber_if_pruned(&mut out.events, orig_contiguous, orig_len);
    out
}

/// Emit a deterministic, readable, offline Slime regression test + previewable unified diff.
/// Fails on the broken revision and passes on the repair with ZERO network or original DB access.
/// Refuses to fabricate missing/redacted inputs or ignore primary keys in `expected_i64`.
pub fn emit_offline_regression_test(
    test_name: &str,
    handler_fn: &str,
    archive: &RequestArchive,
    contract: &ProofContract,
    target_path: &str,
) -> Result<(String, String), String> {
    let prestate = archive.initial_prestate_tables()?;
    let init_stock = find_i64_in_prestate(&prestate, "inventory", "101", "stock")
        .ok_or("missing prestate inventory.101.stock for emitted test")?;
    let init_reserved = find_i64_in_prestate(&prestate, "inventory", "101", "reserved")
        .ok_or("missing prestate inventory.101.reserved for emitted test")?;
    let init_ledger = find_i64_in_prestate(&prestate, "ledger", "main", "cents")
        .ok_or("missing prestate ledger.main.cents for emitted test")?;
    let init_receipts = prestate
        .iter()
        .find(|t| t.table == "receipts")
        .map_or(0i64, |t| t.rows.len() as i64);

    // Strictly validate every request input and assign per-`order_key` receipt tracking vars.
    struct EmittedReq {
        request_id: String,
        qty: i64,
        unit_cents: i64,
        is_retry: bool,
        slot_var: String,
    }
    let mut order_vars: BTreeMap<String, String> = BTreeMap::new();
    let mut reqs = Vec::new();
    for ev in &archive.events {
        if ev.kind != RunEventKind::RequestStart {
            continue;
        }
        let body = ev
            .payload
            .get("body")
            .and_then(Json::as_obj)
            .ok_or_else(|| format!("request `{}` missing structured body for emitted test", ev.request_id))?;
        let qty = body
            .get("qty")
            .and_then(Json::as_i64)
            .ok_or_else(|| format!("request `{}` missing/redacted integer `qty`", ev.request_id))?;
        let unit_cents = body
            .get("unit_cents")
            .and_then(Json::as_i64)
            .ok_or_else(|| format!("request `{}` missing/redacted integer `unit_cents`", ev.request_id))?;
        let is_retry = match body.get("is_retry") {
            Some(Json::Bool(b)) => *b,
            Some(Json::Int(0)) => false,
            Some(Json::Int(1)) => true,
            Some(Json::Str(s)) if s == "<REDACTED>" => {
                return Err(format!("request `{}` has redacted `is_retry`", ev.request_id));
            }
            Some(_) => {
                return Err(format!("request `{}` has invalid non-bool `is_retry`", ev.request_id));
            }
            None => false,
        };
        let order_key = match body.get("order_key") {
            Some(Json::Str(s)) if s == "<REDACTED>" => {
                return Err(format!("request `{}` has redacted `order_key`", ev.request_id));
            }
            Some(Json::Str(s)) => s.clone(),
            Some(_) => {
                return Err(format!("request `{}` has invalid `order_key`", ev.request_id));
            }
            None => ev.request_id.clone(),
        };
        let next_idx = order_vars.len();
        let slot_var = order_vars
            .entry(order_key)
            .or_insert_with(|| format!("first_stock_{next_idx}"))
            .clone();
        reqs.push(EmittedReq {
            request_id: ev.request_id.clone(),
            qty,
            unit_cents,
            is_retry,
            slot_var,
        });
    }
    if reqs.is_empty() {
        return Err("cannot emit regression test from archive with zero requests".to_owned());
    }

    let mut src = String::new();
    let _ = writeln!(src, "// Auto-generated offline Slime regression test from SLMRUN02.");
    let _ = writeln!(src, "// Schema: {} v{} | Live I/O: none", archive.header.schema_id, archive.header.schema_version);
    let _ = writeln!(src, "test \"{test_name}\" {{");
    let _ = writeln!(src, "    let mut stock: i64 = {init_stock}i64");
    let _ = writeln!(src, "    let mut reserved: i64 = {init_reserved}i64");
    let _ = writeln!(src, "    let mut ledger: i64 = {init_ledger}i64");
    let _ = writeln!(src, "    let mut receipts: i64 = {init_receipts}i64");
    let _ = writeln!(src, "    let mut debits: i64 = {init_receipts}i64");
    let _ = writeln!(src, "    let mut sum_debits: i64 = {init_ledger}i64");
    for var in order_vars.values() {
        let _ = writeln!(src, "    let mut {var}: i64 = -1i64");
    }

    for r in &reqs {
        let is_retry_i = i64::from(r.is_retry);
        let _ = writeln!(src, "    // request {}", r.request_id);
        let _ = writeln!(
            src,
            "    let out = {handler_fn}(stock, reserved, ledger, receipts, {}i64, {}i64, {is_retry_i}i64, {})",
            r.qty, r.unit_cents, r.slot_var
        );
        if let Some(status) = contract.expected_response_status {
            let _ = writeln!(src, "    assert out.status == {status}i64");
        }
        if r.is_retry {
            let _ = writeln!(
                src,
                "    if {} >= 0i64 {{ assert out.receipt_stock == {} }}",
                r.slot_var, r.slot_var
            );
        } else {
            let _ = writeln!(
                src,
                "    if {} < 0i64 {{ {} = out.receipt_stock }}",
                r.slot_var, r.slot_var
            );
        }
        let _ = writeln!(src, "    stock = out.stock");
        let _ = writeln!(src, "    reserved = out.reserved");
        let _ = writeln!(src, "    ledger = out.ledger_cents");
        let _ = writeln!(src, "    receipts = receipts + out.receipts_added");
        let _ = writeln!(src, "    debits = debits + out.debits_added");
        let _ = writeln!(src, "    sum_debits = sum_debits + out.debit_cents");
        let _ = writeln!(src, "    assert out.handles_opened == out.handles_closed");
        if contract.require_tx_atomicity {
            let _ = writeln!(src, "    assert receipts == debits");
        }
    }
    for (path, &want) in &contract.expected_i64 {
        match path.as_str() {
            "inventory.101.stock" => {
                let _ = writeln!(src, "    assert stock == {want}i64");
            }
            "inventory.101.reserved" => {
                let _ = writeln!(src, "    assert reserved == {want}i64");
            }
            "ledger.main.cents" => {
                let _ = writeln!(src, "    assert ledger == {want}i64");
            }
            other => {
                return Err(format!(
                    "cannot emit offline service assertion for unknown primary-key path `{other}`"
                ));
            }
        }
    }
    if let Some(&want_r) = contract.expected_row_counts.get("receipts") {
        let _ = writeln!(src, "    assert receipts == {want_r}i64");
    }
    for inv in &contract.invariants {
        let norm = inv.replace(' ', "");
        match norm.as_str() {
            "receipt_count==debit_count" => {
                let _ = writeln!(src, "    assert receipts == debits");
            }
            "sum_debits==ledger_cents" => {
                let _ = writeln!(src, "    assert sum_debits == ledger");
            }
            _ => {
                let (field, op, want) = parse_cmp_invariant(&norm)?;
                let var = match field {
                    "stock" => "stock",
                    "reserved" => "reserved",
                    "ledger_cents" | "ledger" => "ledger",
                    "receipt_count" => "receipts",
                    "debit_count" => "debits",
                    "sum_debits" => "sum_debits",
                    _ => return Err(format!("cannot emit assertion for invariant `{inv}`")),
                };
                let _ = writeln!(src, "    assert {var} {op} {want}i64");
            }
        }
    }
    if contract.check_validation_probe {
        let _ = writeln!(
            src,
            "    let bad = {handler_fn}(stock, reserved, ledger, receipts, 9999i64, 1500i64, 0i64, -1i64)"
        );
        let _ = writeln!(src, "    assert bad.status >= 400i64");
    }
    src.push_str("}\n");

    let mut diff = format!("--- /dev/null\n+++ b/{target_path}\n@@ -0,0 +1,{} @@\n", src.lines().count());
    for line in src.lines() {
        let _ = writeln!(diff, "+{line}");
    }
    Ok((src, diff))
}

fn find_i64_in_prestate(tables: &[TablePrestate], table: &str, pk: &str, col: &str) -> Option<i64> {
    tables
        .iter()
        .find(|t| t.table == table)?
        .rows
        .iter()
        .find(|r| r.pk == pk)?
        .cols
        .get(col)?
        .as_i64()
}
