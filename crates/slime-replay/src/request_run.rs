//! Versioned v0.0.7 request-level `.slimerun` archive (`SLMRUN02`).
//!
//! Layout:
//! - Magic: `b"SLMRUN02"` (8 bytes) — coexists cleanly with v0.0.6 `SLMRUN01`.
//! - Header frame: `[u32 len][u64 header_csum][utf8 canonical JSON header]`
//! - Record frames (append-only, individually checksummed for crash recovery):
//!   `[u32 len][u64 seq][u16 kind][u64 frame_csum][utf8 canonical JSON payload]`
//!
//! A crash or truncation between any two frames (or mid-frame) recovers every
//! complete preceding frame, records `truncated_tail = true` + `torn_at_byte`, and
//! reconciles durable state via `request_id` and `seq`.

use std::collections::{BTreeMap, BTreeSet};

use crate::mini_json::{self, hex_decode, hex_encode, Json};
use crate::policy::RecordPolicy;
use crate::slimerun::{LogicalHandle, RunEventKind};
use crate::table_history::History;

pub const SLMRUN02_MAGIC: &[u8; 8] = b"SLMRUN02";
pub const SLMRUN02_VERSION: u16 = 2;
pub const MAX_SLMRUN02_FRAME: usize = 16 * 1024 * 1024;
pub const MAX_SLMRUN02_BYTES: usize = 64 * 1024 * 1024;

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    h
}

/// Typed cell value stored in reconstructible `TxPrestate` and `TxCommitIntent` rows.
#[derive(Clone, Debug, PartialEq)]
pub enum DbCell {
    Null,
    I64(i64),
    F64(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl DbCell {
    pub fn to_json(&self) -> Json {
        match self {
            Self::Null => Json::obj([("t", Json::s("null"))]),
            Self::I64(n) => Json::obj([("t", Json::s("i64")), ("v", Json::Int(*n))]),
            Self::F64(f) => Json::obj([("t", Json::s("f64")), ("v", Json::Uint(f.to_bits()))]),
            Self::Text(s) => Json::obj([("t", Json::s("text")), ("v", Json::s(s))]),
            Self::Blob(b) => Json::obj([("t", Json::s("blob")), ("v", Json::s(hex_encode(b)))]),
        }
    }

    pub fn from_json(j: &Json) -> Result<Self, String> {
        let tag = j
            .get("t")
            .and_then(Json::as_str)
            .ok_or("DbCell missing type tag `t`")?;
        match tag {
            "null" => Ok(Self::Null),
            "i64" => j
                .get("v")
                .and_then(Json::as_i64)
                .map(Self::I64)
                .ok_or_else(|| "DbCell i64 missing integer `v`".to_owned()),
            "f64" => j
                .get("v")
                .and_then(Json::as_u64)
                .map(|bits| Self::F64(f64::from_bits(bits)))
                .ok_or_else(|| "DbCell f64 missing bits `v`".to_owned()),
            "text" => j
                .get("v")
                .and_then(Json::as_str)
                .map(|s| Self::Text(s.to_owned()))
                .ok_or_else(|| "DbCell text missing string `v`".to_owned()),
            "blob" => {
                let hx = j
                    .get("v")
                    .and_then(Json::as_str)
                    .ok_or("DbCell blob missing hex `v`")?;
                hex_decode(hx).map(Self::Blob)
            }
            other => Err(format!("unknown DbCell type tag `{other}`")),
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::I64(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s),
            _ => None,
        }
    }

    pub fn eq_exact(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::I64(a), Self::I64(b)) => a == b,
            (Self::F64(a), Self::F64(b)) => a.to_bits() == b.to_bits(),
            (Self::Text(a), Self::Text(b)) => a == b,
            (Self::Blob(a), Self::Blob(b)) => a == b,
            _ => false,
        }
    }

    pub fn display_compact(&self) -> String {
        match self {
            Self::Null => "null".to_owned(),
            Self::I64(n) => n.to_string(),
            Self::F64(f) => format!("{f}"),
            Self::Text(s) => format!("\"{s}\""),
            Self::Blob(b) => format!("0x{}", hex_encode(b)),
        }
    }
}

/// A full reconstructible row (actual column values + monotonic version, never digest-only).
#[derive(Clone, Debug, PartialEq)]
pub struct PrestateRow {
    pub pk: String,
    pub version: u64,
    pub cols: BTreeMap<String, DbCell>,
}

impl PrestateRow {
    pub fn to_json(&self) -> Json {
        let mut cols = BTreeMap::new();
        for (k, v) in &self.cols {
            cols.insert(k.clone(), v.to_json());
        }
        Json::obj([
            ("pk", Json::s(&self.pk)),
            ("version", Json::Uint(self.version)),
            ("cols", Json::Obj(cols)),
        ])
    }

    pub fn from_json(j: &Json) -> Result<Self, String> {
        let pk = j
            .get("pk")
            .and_then(Json::as_str)
            .ok_or("row missing `pk`")?
            .to_owned();
        let version = j.get("version").and_then(Json::as_u64).unwrap_or(1);
        let cols_obj = j
            .get("cols")
            .and_then(Json::as_obj)
            .ok_or("row missing `cols`")?;
        let mut cols = BTreeMap::new();
        for (k, v) in cols_obj {
            cols.insert(k.clone(), DbCell::from_json(v)?);
        }
        Ok(Self { pk, version, cols })
    }
}

/// Reconstructible starting snapshot for a single relational table.
#[derive(Clone, Debug, PartialEq)]
pub struct TablePrestate {
    pub table: String,
    pub columns: Vec<String>,
    pub pk_column: String,
    pub ddl: Option<String>,
    pub rows: Vec<PrestateRow>,
}

impl TablePrestate {
    pub fn to_json(&self) -> Json {
        let mut fields = vec![
            ("table", Json::s(&self.table)),
            (
                "columns",
                Json::Arr(self.columns.iter().map(Json::s).collect()),
            ),
            ("pk_column", Json::s(&self.pk_column)),
            (
                "rows",
                Json::Arr(self.rows.iter().map(PrestateRow::to_json).collect()),
            ),
        ];
        if let Some(ddl) = &self.ddl {
            fields.push(("ddl", Json::s(ddl)));
        }
        Json::obj(fields)
    }

    pub fn from_json(j: &Json) -> Result<Self, String> {
        let table = j
            .get("table")
            .and_then(Json::as_str)
            .ok_or("table missing `table`")?
            .to_owned();
        let pk_column = j
            .get("pk_column")
            .and_then(Json::as_str)
            .unwrap_or("id")
            .to_owned();
        let ddl = j.get("ddl").and_then(Json::as_str).map(str::to_owned);
        let columns = j
            .get("columns")
            .and_then(Json::as_arr)
            .ok_or("table missing `columns`")?
            .iter()
            .filter_map(Json::as_str)
            .map(str::to_owned)
            .collect();
        let rows = j
            .get("rows")
            .and_then(Json::as_arr)
            .ok_or("table missing `rows`")?
            .iter()
            .map(PrestateRow::from_json)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            table,
            columns,
            pk_column,
            ddl,
            rows,
        })
    }
}

/// Named staged write in a `TxCommitIntent`.
#[derive(Clone, Debug, PartialEq)]
pub struct StagedWrite {
    pub table: String,
    pub op: String, // "insert" | "update" | "delete"
    pub pk: String,
    pub version: u64,
    pub cols: BTreeMap<String, DbCell>,
}

impl StagedWrite {
    pub fn to_json(&self) -> Json {
        let mut cols = BTreeMap::new();
        for (k, v) in &self.cols {
            cols.insert(k.clone(), v.to_json());
        }
        Json::obj([
            ("table", Json::s(&self.table)),
            ("op", Json::s(&self.op)),
            ("pk", Json::s(&self.pk)),
            ("version", Json::Uint(self.version)),
            ("cols", Json::Obj(cols)),
        ])
    }

    pub fn from_json(j: &Json) -> Result<Self, String> {
        let table = j
            .get("table")
            .and_then(Json::as_str)
            .ok_or("write missing `table`")?
            .to_owned();
        let op = j
            .get("op")
            .and_then(Json::as_str)
            .ok_or("write missing `op`")?
            .to_owned();
        let pk = j
            .get("pk")
            .and_then(Json::as_str)
            .ok_or("write missing `pk`")?
            .to_owned();
        let version = j.get("version").and_then(Json::as_u64).unwrap_or(1);
        let mut cols = BTreeMap::new();
        if let Some(m) = j.get("cols").and_then(Json::as_obj) {
            for (k, v) in m {
                cols.insert(k.clone(), DbCell::from_json(v)?);
            }
        }
        Ok(Self {
            table,
            op,
            pk,
            version,
            cols,
        })
    }
}

/// Optional source span metadata attached to recorded decisions/effects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpanRef {
    pub file: String,
    pub line: u32,
    pub col: u32,
    pub func: String,
}

impl SpanRef {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("file", Json::s(&self.file)),
            ("line", Json::Uint(u64::from(self.line))),
            ("col", Json::Uint(u64::from(self.col))),
            ("func", Json::s(&self.func)),
        ])
    }

    pub fn from_json(j: &Json) -> Option<Self> {
        Some(Self {
            file: j.get("file")?.as_str()?.to_owned(),
            line: u32::try_from(j.get("line")?.as_u64()?).ok()?,
            col: u32::try_from(j.get("col").and_then(Json::as_u64).unwrap_or(1)).ok()?,
            func: j.get("func").and_then(Json::as_str).unwrap_or("").to_owned(),
        })
    }
}

/// Versioned header for `SLMRUN02` request recordings.
#[derive(Clone, Debug, PartialEq)]
pub struct RequestHeader {
    pub format_version: u16,
    pub compiler_version: String,
    pub source_sha256: String,
    pub package_sha256: String,
    pub build_options: String,
    pub capability_grants: Vec<String>,
    pub schema_id: String,
    pub schema_version: u32,
    pub provider_id: String,
    pub abi_version: String,
    pub handler_fn: String,
    pub seed: u64,
    pub fidelity: String,
    pub handle_abi: String,
    pub policy: Json,
    pub redacted_fields: Vec<String>,
    pub dropped_events: u64,
    pub dropped_bytes: u64,
    pub excluded_requests: u64,
    pub complete: bool,
    pub incomplete_reason: Option<String>,
    /// Optional read-only SHA-256 hashes of baseline/contract/fixture files for tamper detection.
    pub readonly_digests: BTreeMap<String, String>,
}

impl Default for RequestHeader {
    fn default() -> Self {
        Self {
            format_version: SLMRUN02_VERSION,
            compiler_version: env!("CARGO_PKG_VERSION").to_owned(),
            source_sha256: String::new(),
            package_sha256: String::new(),
            build_options: "dev".to_owned(),
            capability_grants: Vec::new(),
            schema_id: "default_v1".to_owned(),
            schema_version: 1,
            provider_id: "memory_sqlite_v1".to_owned(),
            abi_version: "0.0.7-v1".to_owned(),
            handler_fn: "handle_request".to_owned(),
            seed: 0,
            fidelity: "exact".to_owned(),
            handle_abi: "u64((generation_u32 << 32) | slot_u32)".to_owned(),
            policy: RecordPolicy::default().summary_json(),
            redacted_fields: Vec::new(),
            dropped_events: 0,
            dropped_bytes: 0,
            excluded_requests: 0,
            complete: true,
            incomplete_reason: None,
            readonly_digests: BTreeMap::new(),
        }
    }
}

impl RequestHeader {
    pub fn to_json(&self) -> Json {
        let mut ro = BTreeMap::new();
        for (k, v) in &self.readonly_digests {
            ro.insert(k.clone(), Json::s(v));
        }
        Json::obj([
            ("format_version", Json::Uint(u64::from(self.format_version))),
            ("compiler_version", Json::s(&self.compiler_version)),
            ("source_sha256", Json::s(&self.source_sha256)),
            ("package_sha256", Json::s(&self.package_sha256)),
            ("build_options", Json::s(&self.build_options)),
            (
                "capability_grants",
                Json::Arr(self.capability_grants.iter().map(Json::s).collect()),
            ),
            ("schema_id", Json::s(&self.schema_id)),
            ("schema_version", Json::Uint(u64::from(self.schema_version))),
            ("provider_id", Json::s(&self.provider_id)),
            ("abi_version", Json::s(&self.abi_version)),
            ("handler_fn", Json::s(&self.handler_fn)),
            ("seed", Json::Uint(self.seed)),
            ("fidelity", Json::s(&self.fidelity)),
            ("handle_abi", Json::s(&self.handle_abi)),
            ("policy", self.policy.clone()),
            (
                "redacted_fields",
                Json::Arr(self.redacted_fields.iter().map(Json::s).collect()),
            ),
            ("dropped_events", Json::Uint(self.dropped_events)),
            ("dropped_bytes", Json::Uint(self.dropped_bytes)),
            ("excluded_requests", Json::Uint(self.excluded_requests)),
            ("complete", Json::Bool(self.complete)),
            (
                "incomplete_reason",
                self.incomplete_reason
                    .as_deref()
                    .map(Json::s)
                    .unwrap_or(Json::Null),
            ),
            ("readonly_digests", Json::Obj(ro)),
        ])
    }

    pub fn from_json(j: &Json) -> Result<Self, String> {
        let format_version = j
            .get("format_version")
            .and_then(Json::as_u64)
            .and_then(|n| u16::try_from(n).ok())
            .ok_or("header missing or invalid `format_version`")?;
        if format_version != SLMRUN02_VERSION {
            return Err(format!(
                "unsupported SLMRUN02 format_version {format_version}"
            ));
        }
        let mut readonly_digests = BTreeMap::new();
        if let Some(m) = j.get("readonly_digests").and_then(Json::as_obj) {
            for (k, v) in m {
                if let Some(s) = v.as_str() {
                    readonly_digests.insert(k.clone(), s.to_owned());
                }
            }
        }
        Ok(Self {
            format_version,
            compiler_version: str_or(j, "compiler_version", ""),
            source_sha256: str_or(j, "source_sha256", ""),
            package_sha256: str_or(j, "package_sha256", ""),
            build_options: str_or(j, "build_options", "dev"),
            capability_grants: str_list(j, "capability_grants"),
            schema_id: str_or(j, "schema_id", "default_v1"),
            schema_version: j.get("schema_version").and_then(Json::as_u64)
                .and_then(|n| u32::try_from(n).ok()).ok_or("header missing or invalid `schema_version`")?,
            provider_id: str_or(j, "provider_id", "memory_sqlite_v1"),
            abi_version: str_or(j, "abi_version", "0.0.7-v1"),
            handler_fn: str_or(j, "handler_fn", "handle_request"),
            seed: j.get("seed").and_then(Json::as_u64).unwrap_or(0),
            fidelity: {
                let f = str_or(j, "fidelity", "exact");
                if !matches!(f.as_str(), "exact" | "local_fast_math" | "boundary_tainted") {
                    return Err(format!("header has unknown fidelity `{f}`"));
                }
                f
            },
            handle_abi: str_or(j, "handle_abi", "u64((generation_u32 << 32) | slot_u32)"),
            policy: j
                .get("policy")
                .cloned()
                .unwrap_or_else(|| RecordPolicy::default().summary_json()),
            redacted_fields: str_list(j, "redacted_fields"),
            dropped_events: j.get("dropped_events").and_then(Json::as_u64).unwrap_or(0),
            dropped_bytes: j.get("dropped_bytes").and_then(Json::as_u64).unwrap_or(0),
            excluded_requests: j
                .get("excluded_requests")
                .and_then(Json::as_u64)
                .unwrap_or(0),
            complete: j.get("complete").and_then(Json::as_bool)
                .ok_or("header missing or invalid `complete`")?,
            incomplete_reason: j
                .get("incomplete_reason")
                .and_then(Json::as_str)
                .map(str::to_owned),
            readonly_digests,
        })
    }
}

/// One framed, monotonically sequenced event inside a `SLMRUN02` archive.
#[derive(Clone, Debug, PartialEq)]
pub struct RequestEvent {
    pub seq: u64,
    pub kind: RunEventKind,
    pub task_id: u32,
    pub request_id: String,
    pub handle: Option<LogicalHandle>,
    pub monotonic_ns: Option<u64>,
    pub span: Option<SpanRef>,
    pub callers: Vec<String>,
    pub payload: Json,
}

impl RequestEvent {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("seq", Json::Uint(self.seq)),
            ("kind", Json::Uint(u64::from(self.kind as u16))),
            ("kind_name", Json::s(self.kind.as_str())),
            ("task_id", Json::Uint(u64::from(self.task_id))),
            ("request_id", Json::s(&self.request_id)),
            (
                "handle",
                self.handle
                    .map(|h| Json::obj([("gen", Json::Uint(u64::from(h.generation))), ("slot", Json::Uint(u64::from(h.slot))), ("packed", Json::Uint(h.pack()))]))
                    .unwrap_or(Json::Null),
            ),
            (
                "monotonic_ns",
                self.monotonic_ns.map(Json::Uint).unwrap_or(Json::Null),
            ),
            (
                "span",
                self.span.as_ref().map(SpanRef::to_json).unwrap_or(Json::Null),
            ),
            (
                "callers",
                Json::Arr(self.callers.iter().map(Json::s).collect()),
            ),
            ("payload", self.payload.clone()),
        ])
    }

    pub fn from_json(seq: u64, kind_raw: u16, j: &Json) -> Result<Self, String> {
        let kind = RunEventKind::from_u16(kind_raw)
            .ok_or_else(|| format!("unknown RunEventKind {kind_raw} at seq {seq}"))?;
        let handle = match j.get("handle") {
            None | Some(Json::Null) => None,
            Some(h) => {
                // Reject raw pointers or OS file descriptors explicitly.
                if h.get("ptr").is_some() || h.get("fd").is_some() || h.get("addr").is_some() {
                    return Err(format!(
                        "event seq {seq} contains forbidden raw address/fd handle field"
                    ));
                }
                let gen = h
                    .get("gen")
                    .and_then(Json::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or_else(|| format!("event seq {seq} handle missing or out-of-range `gen`"))?;
                let slot = h
                    .get("slot")
                    .and_then(Json::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or_else(|| format!("event seq {seq} handle missing or out-of-range `slot`"))?;
                let logical = LogicalHandle::new(gen, slot).ok_or_else(|| {
                    format!("event seq {seq} invalid logical handle gen={gen} slot={slot}")
                })?;
                if let Some(packed_val) = h.get("packed") {
                    let packed = packed_val
                        .as_u64()
                        .ok_or_else(|| format!("event seq {seq} handle `packed` must be u64"))?;
                    if packed != logical.pack() {
                        return Err(format!(
                            "event seq {seq} handle packed {packed} disagrees with gen={gen} slot={slot}"
                        ));
                    }
                }
                Some(logical)
            }
        };
        let task_id = match j.get("task_id") {
            None => 0,
            Some(v) => v
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| format!("event seq {seq} invalid `task_id`"))?,
        };
        let span = match j.get("span") {
            None | Some(Json::Null) => None,
            Some(v) => Some(
                SpanRef::from_json(v)
                    .ok_or_else(|| format!("event seq {seq} malformed `span`"))?,
            ),
        };
        Ok(Self {
            seq,
            kind,
            task_id,
            request_id: str_or(j, "request_id", ""),
            handle,
            monotonic_ns: j.get("monotonic_ns").and_then(Json::as_u64),
            span,
            callers: str_list(j, "callers"),
            payload: j.get("payload").cloned().unwrap_or(Json::Null),
        })
    }
}

/// Reconciliation status computed after reading a `SLMRUN02` archive (including torn crashes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconcileReport {
    pub complete: bool,
    pub truncated_tail: bool,
    pub torn_at_byte: Option<usize>,
    pub per_request: BTreeMap<String, String>, // "committed"|"committed_reply_lost"|"rolled_back"|"ambiguous_commit"|"incomplete"
    pub gaps: Vec<String>,
    pub open_handles: Vec<LogicalHandle>,
}

/// Full decoded `SLMRUN02` request recording archive.
#[derive(Clone, Debug, PartialEq)]
pub struct RequestArchive {
    pub header: RequestHeader,
    pub events: Vec<RequestEvent>,
    pub truncated_tail: bool,
    pub torn_at_byte: Option<usize>,
}

impl RequestArchive {
    pub fn new(header: RequestHeader) -> Self {
        Self {
            header,
            events: Vec::new(),
            truncated_tail: false,
            torn_at_byte: None,
        }
    }

    pub fn is_slimerun02(bytes: &[u8]) -> bool {
        bytes.starts_with(SLMRUN02_MAGIC)
    }

    /// Encode header + individually checksummed append-only frames.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        out.extend_from_slice(SLMRUN02_MAGIC);
        let hdr_json = self.header.to_json().to_compact();
        let hdr_bytes = hdr_json.as_bytes();
        if hdr_bytes.len() > MAX_SLMRUN02_FRAME {
            return Err("SLMRUN02 header exceeds frame limit".to_owned());
        }
        out.extend_from_slice(&(hdr_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&fnv1a64(hdr_bytes).to_le_bytes());
        out.extend_from_slice(hdr_bytes);

        for ev in &self.events {
            let body = ev.to_json().to_compact();
            let b = body.as_bytes();
            if b.len() > MAX_SLMRUN02_FRAME {
                return Err(format!("SLMRUN02 frame seq {} exceeds frame limit", ev.seq));
            }
            let mut csum_buf = Vec::with_capacity(10 + b.len());
            csum_buf.extend_from_slice(&ev.seq.to_le_bytes());
            csum_buf.extend_from_slice(&(ev.kind as u16).to_le_bytes());
            csum_buf.extend_from_slice(b);
            let csum = fnv1a64(&csum_buf);

            out.extend_from_slice(&(b.len() as u32).to_le_bytes());
            out.extend_from_slice(&ev.seq.to_le_bytes());
            out.extend_from_slice(&(ev.kind as u16).to_le_bytes());
            out.extend_from_slice(&csum.to_le_bytes());
            out.extend_from_slice(b);
            if out.len() > MAX_SLMRUN02_BYTES {
                return Err("SLMRUN02 archive exceeds byte limit".to_owned());
            }
        }
        Ok(out)
    }

    /// Decode `SLMRUN02`. If a crash truncated/corrupted a trailing frame, recover all
    /// intact preceding frames and mark `truncated_tail = true` + `torn_at_byte`.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_SLMRUN02_BYTES {
            return Err(format!(
                "SLMRUN02 archive ({} bytes) exceeds byte limit {MAX_SLMRUN02_BYTES}",
                bytes.len()
            ));
        }
        if bytes.len() < 8 + 4 + 8 || !bytes.starts_with(SLMRUN02_MAGIC) {
            return Err("invalid SLMRUN02 magic or truncated header".to_owned());
        }
        let mut pos = 8usize;
        let hdr_len = u32::from_le_bytes(
            bytes[pos..pos + 4]
                .try_into()
                .map_err(|_| "truncated header len")?,
        ) as usize;
        pos += 4;
        let hdr_csum = u64::from_le_bytes(
            bytes[pos..pos + 8]
                .try_into()
                .map_err(|_| "truncated header csum")?,
        );
        pos += 8;
        if hdr_len > MAX_SLMRUN02_FRAME || pos + hdr_len > bytes.len() {
            return Err("SLMRUN02 header truncated or oversized".to_owned());
        }
        let hdr_slice = &bytes[pos..pos + hdr_len];
        if fnv1a64(hdr_slice) != hdr_csum {
            return Err("SLMRUN02 header checksum mismatch".to_owned());
        }
        let hdr_str = std::str::from_utf8(hdr_slice).map_err(|_| "header not UTF-8")?;
        let hdr_json = mini_json::parse(hdr_str)?;
        let header = RequestHeader::from_json(&hdr_json)?;
        pos += hdr_len;

        let mut events = Vec::new();
        let mut truncated_tail = false;
        let mut torn_at_byte = None;
        let mut last_seq = 0u64;

        while pos < bytes.len() {
            let frame_start = pos;
            if pos + 22 > bytes.len() {
                truncated_tail = true;
                torn_at_byte = Some(frame_start);
                break;
            }
            let len = u32::from_le_bytes(
                bytes[pos..pos + 4]
                    .try_into()
                    .map_err(|_| "bad frame len")?,
            ) as usize;
            let seq = u64::from_le_bytes(
                bytes[pos + 4..pos + 12]
                    .try_into()
                    .map_err(|_| "bad frame seq")?,
            );
            let kind_raw = u16::from_le_bytes(
                bytes[pos + 12..pos + 14]
                    .try_into()
                    .map_err(|_| "bad frame kind")?,
            );
            let csum = u64::from_le_bytes(
                bytes[pos + 14..pos + 22]
                    .try_into()
                    .map_err(|_| "bad frame csum")?,
            );
            pos += 22;
            if len > MAX_SLMRUN02_FRAME || pos + len > bytes.len() {
                truncated_tail = true;
                torn_at_byte = Some(frame_start);
                break;
            }
            let payload_slice = &bytes[pos..pos + len];
            let mut csum_buf = Vec::with_capacity(10 + len);
            csum_buf.extend_from_slice(&seq.to_le_bytes());
            csum_buf.extend_from_slice(&kind_raw.to_le_bytes());
            csum_buf.extend_from_slice(payload_slice);
            if fnv1a64(&csum_buf) != csum {
                truncated_tail = true;
                torn_at_byte = Some(frame_start);
                break;
            }
            let s = std::str::from_utf8(payload_slice).map_err(|_| "frame payload not UTF-8")?;
            let j = mini_json::parse(s)?;
            if seq <= last_seq && !events.is_empty() {
                return Err(format!(
                    "non-monotonic sequence number {seq} after {last_seq}"
                ));
            }
            last_seq = seq;
            events.push(RequestEvent::from_json(seq, kind_raw, &j)?);
            pos += len;
        }

        // Partial archives may end before a matching outcome. A malformed
        // committed delta must never be accepted as a complete proof.
        if header.complete {
            History::read(&events, !truncated_tail, |_, _, _| Ok(()))?;
        }
        Ok(Self {
            header,
            events,
            truncated_tail,
            torn_at_byte,
        })
    }

    /// A native DB callback only sees the in-flight HTTP interval. Older
    /// recordings guessed the last request ID, newer ones mark overlap.
    /// Don't infer individual commits from either form of shared work.
    fn shared_db_requests(&self) -> (bool, BTreeSet<&str>) {
        if self.header.schema_id != "native_http_sql_v1" {
            return (false, BTreeSet::new());
        }
        let mut active = 0usize;
        let mut group = BTreeSet::new();
        let mut uncertain = BTreeSet::new();
        let mut shared = false;
        let mut gap = false;
        for event in &self.events {
            match event.kind {
                RunEventKind::RequestStart => {
                    group.insert(event.request_id.as_str());
                    active += 1;
                }
                RunEventKind::ResponseSent => {
                    active = active.saturating_sub(1);
                    if active == 0 {
                        if shared {
                            uncertain.extend(group.iter().copied());
                        }
                        group.clear();
                        shared = false;
                    }
                }
                _ => {
                    let labeled = event.payload.get("request_scope").and_then(Json::as_str)
                        == Some("overlap");
                    if labeled
                        || (group.len() > 1
                            && matches!(
                                event.kind,
                                RunEventKind::TxPrestate
                                    | RunEventKind::TxCommitIntent
                                    | RunEventKind::TxOutcome
                            ))
                    {
                        shared = true;
                        gap = true;
                    }
                }
            }
        }
        if shared {
            uncertain.extend(group.iter().copied());
        }
        (gap, uncertain)
    }

    /// Reconcile durable request outcomes and gaps after normal completion or mid-log crash.
    pub fn reconcile(&self) -> ReconcileReport {
        let mut gaps = Vec::new();
        let mut seen_reqs = BTreeSet::new();
        let mut intents = BTreeSet::new();
        let mut pending = BTreeMap::new();
        let mut outcomes: BTreeMap<String, String> = BTreeMap::new();
        let mut replies = BTreeSet::new();
        let mut open_handles = BTreeSet::new();

        if self.header.format_version != SLMRUN02_VERSION {
            gaps.push(format!(
                "incompatible_version:{}",
                self.header.format_version
            ));
        }
        if self.truncated_tail {
            gaps.push(format!(
                "crash_truncated@byte:{}",
                self.torn_at_byte.unwrap_or(0)
            ));
        }
        if self.header.dropped_events > 0 {
            gaps.push(format!("ring_overflow:{}", self.header.dropped_events));
        }
        if self.header.dropped_bytes > 0 {
            gaps.push(format!("byte_limit:{}", self.header.dropped_bytes));
        }
        if !self.header.complete {
            if let Some(reason) = &self.header.incomplete_reason {
                gaps.push(reason.clone());
            } else {
                gaps.push("header_marked_incomplete".to_owned());
            }
        }

        let mut prev_seq = 0u64;
        for ev in &self.events {
            if ev.seq == 0 || prev_seq.checked_add(1) != Some(ev.seq) {
                gaps.push(format!(
                    "missing_observation:seq_gap:{}_to_{}",
                    prev_seq, ev.seq
                ));
            }
            prev_seq = ev.seq;
            if !ev.request_id.is_empty() {
                seen_reqs.insert(ev.request_id.clone());
            }
            match ev.kind {
                RunEventKind::TxCommitIntent => {
                    intents.insert(ev.request_id.clone());
                    if let Some(handle) = ev.handle {
                        pending.insert(handle, &ev.request_id);
                    }
                }
                RunEventKind::TxOutcome => {
                    if let Some(handle) = ev.handle {
                        pending.remove(&handle);
                    }
                    let st = ev
                        .payload
                        .get("outcome")
                        .and_then(Json::as_str)
                        .unwrap_or("uncertain");
                    // One request can cover several transactions. A later
                    // success cannot clear an earlier uncertain commit.
                    if outcomes.get(&ev.request_id).map(String::as_str) != Some("uncertain") {
                        outcomes.insert(ev.request_id.clone(), st.to_owned());
                    }
                }
                RunEventKind::ResponseSent => {
                    replies.insert(ev.request_id.clone());
                }
                RunEventKind::HandleOpen => {
                    if let Some(h) = ev.handle {
                        open_handles.insert(h);
                    }
                }
                RunEventKind::HandleClose => {
                    if let Some(h) = ev.handle {
                        open_handles.remove(&h);
                    }
                }
                RunEventKind::RecordGap => {
                    let gk = ev
                        .payload
                        .get("gap_kind")
                        .and_then(Json::as_str)
                        .unwrap_or("unknown");
                    let req = ev
                        .payload
                        .get("required_field")
                        .and_then(Json::as_str)
                        .unwrap_or("");
                    if req.is_empty() {
                        gaps.push(gk.to_owned());
                    } else {
                        gaps.push(format!("{gk}:{req}"));
                    }
                }
                _ => {}
            }
        }

        // A crash can leave the last intent unanswered after another
        // transaction for the same request already reported success.
        for request in pending.into_values() {
            outcomes.insert(request.clone(), "uncertain".to_owned());
        }
        if outcomes.get("").map(String::as_str) == Some("uncertain") {
            gaps.push("ambiguous_commit:unattributed".to_owned());
        }
        let (ownership_gap, shared) = self.shared_db_requests();
        if ownership_gap {
            gaps.push("missing_input:transaction_ownership".to_owned());
        }
        let mut per_request = BTreeMap::new();
        for req in seen_reqs {
            if shared.contains(req.as_str()) {
                per_request.insert(req, "unknown_transaction_owner".to_owned());
                continue;
            }
            let status = match (
                intents.contains(&req),
                outcomes.get(&req).map(String::as_str),
                replies.contains(&req),
            ) {
                (_, Some("committed"), true) => "committed",
                (_, Some("committed"), false) => "committed_reply_lost",
                (_, Some("rolled_back"), _) => "rolled_back",
                (true, None, _) | (_, Some("uncertain"), _) => {
                    gaps.push(format!("ambiguous_commit:{req}"));
                    "ambiguous_commit"
                }
                (false, None, true) => "read_only_replied",
                (false, None, false) if self.truncated_tail => {
                    gaps.push(format!("incomplete_request:{req}"));
                    "incomplete"
                }
                _ => "incomplete",
            };
            per_request.insert(req, status.to_owned());
        }

        let has_blocking_gap = self.truncated_tail || !self.header.complete || !gaps.is_empty();

        ReconcileReport {
            complete: !has_blocking_gap,
            truncated_tail: self.truncated_tail,
            torn_at_byte: self.torn_at_byte,
            per_request,
            gaps,
            open_handles: open_handles.into_iter().collect(),
        }
    }

    /// Return every prestate, including historical versions of each table.
    /// For a single starting image use `initial_prestate_tables` instead.
    pub fn prestate_tables(&self) -> Result<Vec<TablePrestate>, String> {
        let mut tables = Vec::new();
        History::read(&self.events, false, |_, _, read| {
            tables.push(read()?);
            Ok(())
        })?;
        Ok(tables)
    }

    /// Reconstruct each first request prestate, including bootstrap
    /// commits made before HTTP traffic. Materialize each table at most
    /// twice, even for a long chain of references.
    pub fn initial_prestate_tables(&self) -> Result<Vec<TablePrestate>, String> {
        let first = self.events.iter().position(|ev| ev.kind == RunEventKind::RequestStart).unwrap_or(0);
        let mut bootstrap = Vec::new();
        let mut tables = Vec::new();
        let mut seen = BTreeSet::new();
        History::read(&self.events, false, |index, name, read| {
            if index < first {
                if !bootstrap.iter().any(|t: &TablePrestate| t.table == name) {
                    bootstrap.push(read()?);
                }
            } else if seen.insert(name.to_owned()) {
                tables.push(read()?);
            }
            Ok(())
        })?;
        tables.extend(bootstrap.into_iter().filter(|t| !seen.contains(&t.table)));
        Ok(tables)
    }
}

/// Bounded in-memory recorder enforcing `RecordPolicy` BEFORE persistence.
pub struct RequestRecorder {
    policy: RecordPolicy,
    archive: RequestArchive,
    next_seq: u64,
    used_bytes: usize,
    redacted_set: BTreeSet<String>,
}

impl RequestRecorder {
    /// Returns `None` when `policy.mode == RecordMode::Off` (zero allocations / zero events).
    pub fn new(policy: RecordPolicy, mut header: RequestHeader) -> Option<Self> {
        if policy.mode == crate::policy::RecordMode::Off {
            return None;
        }
        header.policy = policy.summary_json();
        Some(Self {
            policy,
            archive: RequestArchive::new(header),
            next_seq: 1,
            used_bytes: 0,
            redacted_set: BTreeSet::new(),
        })
    }

    pub fn policy(&self) -> &RecordPolicy {
        &self.policy
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push_event(
        &mut self,
        kind: RunEventKind,
        task_id: u32,
        request_id: &str,
        handle: Option<LogicalHandle>,
        monotonic_ns: Option<u64>,
        span: Option<SpanRef>,
        callers: Vec<String>,
        payload: Json,
    ) -> bool {
        if !request_id.is_empty() && !self.policy.should_capture_request(request_id) {
            self.archive.header.excluded_requests += 1;
            return false;
        }
        let redacted_payload = match kind {
            // Apply strict opt-in allowlist to external inputs/reads; keep structured
            // recorder envelope fields intact while still enforcing mandatory denylist
            // and credential-value redaction across every persisted event.
            RunEventKind::TxPrestate
            | RunEventKind::TxCommitIntent
            | RunEventKind::TxOutcome
            | RunEventKind::ResponseSent
            | RunEventKind::HandleOpen
            | RunEventKind::HandleClose
            | RunEventKind::RecordGap => {
                self.policy
                    .redact_json_denylist_only(&payload, "", &mut self.redacted_set)
            }
            _ => self
                .policy
                .redact_json(&payload, "", &mut self.redacted_set),
        };
        let ev = RequestEvent {
            seq: self.next_seq,
            kind,
            task_id,
            request_id: request_id.to_owned(),
            handle,
            monotonic_ns,
            span,
            callers,
            payload: redacted_payload,
        };
        let approx_bytes = ev.to_json().to_compact().len() + 22;
        if self.archive.events.len() >= self.policy.max_ring_events {
            self.archive.header.dropped_events += 1;
            self.archive.header.complete = false;
            self.archive.header.incomplete_reason = Some("ring_overflow".to_owned());
            return false;
        }
        if self.used_bytes.saturating_add(approx_bytes) > self.policy.max_bytes {
            self.archive.header.dropped_bytes += approx_bytes as u64;
            self.archive.header.dropped_events += 1;
            self.archive.header.complete = false;
            self.archive.header.incomplete_reason = Some("byte_limit".to_owned());
            return false;
        }
        self.next_seq += 1;
        self.used_bytes += approx_bytes;
        self.archive.events.push(ev);
        true
    }

    /// Record sanitized raw request bytes (headers/cookies/auth/payment stripped BEFORE persistence).
    #[allow(clippy::too_many_arguments)]
    pub fn record_request_start(
        &mut self,
        request_id: &str,
        admitted_order: u64,
        method: &str,
        path: &str,
        raw_request: &[u8],
        body_json: Option<&Json>,
        deadline_ns: u64,
    ) -> bool {
        if !self.policy.should_capture_request(request_id) {
            self.archive.header.excluded_requests += 1;
            return false;
        }
        let sanitized = self
            .policy
            .sanitize_request_bytes(raw_request, &mut self.redacted_set);
        let sanitized_body = body_json
            .map(|b| self.policy.redact_json(b, "", &mut self.redacted_set))
            .unwrap_or(Json::Null);
        let payload = Json::obj([
            ("admitted_order", Json::Uint(admitted_order)),
            ("method", Json::s(method)),
            ("path", Json::s(path)),
            ("raw_hex", Json::s(hex_encode(&sanitized))),
            ("body", sanitized_body),
            ("deadline_ns", Json::Uint(deadline_ns)),
        ]);
        // Push directly so `raw_hex` isn't re-traversed against allow_fields.
        let ev = RequestEvent {
            seq: self.next_seq,
            kind: RunEventKind::RequestStart,
            task_id: 0,
            request_id: request_id.to_owned(),
            handle: None,
            monotonic_ns: Some(deadline_ns),
            span: None,
            callers: Vec::new(),
            payload,
        };
        let approx_bytes = ev.to_json().to_compact().len() + 22;
        if self.archive.events.len() >= self.policy.max_ring_events
            || self.used_bytes.saturating_add(approx_bytes) > self.policy.max_bytes
        {
            self.archive.header.dropped_events += 1;
            self.archive.header.dropped_bytes += approx_bytes as u64;
            self.archive.header.complete = false;
            self.archive.header.incomplete_reason = Some("byte_limit".to_owned());
            return false;
        }
        self.next_seq += 1;
        self.used_bytes += approx_bytes;
        self.archive.events.push(ev);
        true
    }

    pub fn finish(mut self) -> RequestArchive {
        self.archive.header.redacted_fields = self.redacted_set.into_iter().collect();
        self.archive
    }
}

fn str_or(j: &Json, key: &str, default: &str) -> String {
    j.get(key)
        .and_then(Json::as_str)
        .unwrap_or(default)
        .to_owned()
}

fn str_list(j: &Json, key: &str) -> Vec<String> {
    j.get(key)
        .and_then(Json::as_arr)
        .map(|a| {
            a.iter()
                .filter_map(Json::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}
