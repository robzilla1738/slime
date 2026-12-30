//! Explicit synchronization-order declarations for `trusted` modules and C primitives.
//!
//! `W01` requires `trusted` code to declare its own synchronization points and ordering
//! contract rather than hiding shared-state interleavings behind an opaque call boundary.

use std::collections::BTreeSet;

use slime_mir::trusted::TrustedPrimitive;

use crate::error::ReplayError;
use crate::mini_json::Json;

use super::{MulticoreArchive, SyncKind, SyncOutcome, MAX_TRUSTED_DECLS};

/// Ordering guarantee promised by a declared `trusted` synchronization point.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrustedOrderStrength {
    Relaxed = 1,
    Acquire = 2,
    Release = 3,
    AcqRel = 4,
    SeqCst = 5,
    Mutex = 6,
    Channel = 7,
    Barrier = 8,
    SingleOwner = 9,
}

impl TrustedOrderStrength {
    pub fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::Relaxed),
            2 => Some(Self::Acquire),
            3 => Some(Self::Release),
            4 => Some(Self::AcqRel),
            5 => Some(Self::SeqCst),
            6 => Some(Self::Mutex),
            7 => Some(Self::Channel),
            8 => Some(Self::Barrier),
            9 => Some(Self::SingleOwner),
            _ => None,
        }
    }

    pub fn parse(raw: &str) -> Result<Self, ReplayError> {
        match raw {
            "relaxed" => Ok(Self::Relaxed),
            "acquire" => Ok(Self::Acquire),
            "release" => Ok(Self::Release),
            "acq_rel" => Ok(Self::AcqRel),
            "seq_cst" => Ok(Self::SeqCst),
            "mutex" => Ok(Self::Mutex),
            "channel" => Ok(Self::Channel),
            "barrier" => Ok(Self::Barrier),
            "single_owner" => Ok(Self::SingleOwner),
            other => Err(ReplayError::InvalidTape {
                reason: format!("unknown trusted ordering strength `{other}`"),
            }),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Relaxed => "relaxed",
            Self::Acquire => "acquire",
            Self::Release => "release",
            Self::AcqRel => "acq_rel",
            Self::SeqCst => "seq_cst",
            Self::Mutex => "mutex",
            Self::Channel => "channel",
            Self::Barrier => "barrier",
            Self::SingleOwner => "single_owner",
        }
    }
}

/// One declared synchronization point inside a `trusted` module or primitive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedSyncPointDecl {
    pub point_id: u32,
    pub name: String,
    pub ordering: TrustedOrderStrength,
    pub tracks_msg_id: bool,
    pub tracks_outcome: bool,
    pub tracks_value: bool,
}

/// Synchronization contract declared by a `trusted` service symbol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrustedOrderMode {
    /// Zero shared mutable state, zero synchronization, zero external nondeterminism.
    Pure,
    /// Must only execute from one logical core across the entire run.
    SingleThreaded,
    /// Declares every internal synchronization point logged into `SLMMCR01`.
    DeclaredSyncPoints { points: Vec<TrustedSyncPointDecl> },
    /// Unlogged internal concurrency or external callbacks; replay must report `Inconclusive`.
    OpaqueExternal { reason: String },
}

/// One contract entry binding a `trusted` symbol to its declared synchronization behavior.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedSyncContract {
    pub service: String,
    pub symbol: String,
    pub mode: TrustedOrderMode,
    pub witness: String,
}

/// Manifest of synchronization-order declarations for all `trusted` code used in a run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrustedSyncManifest {
    pub contracts: Vec<TrustedSyncContract>,
}

impl TrustedSyncManifest {
    pub fn validate(&self) -> Result<(), ReplayError> {
        if self.contracts.len() > MAX_TRUSTED_DECLS {
            return Err(ReplayError::InvalidTape {
                reason: format!(
                    "trusted manifest exceeds MAX_TRUSTED_DECLS ({} > {MAX_TRUSTED_DECLS})",
                    self.contracts.len()
                ),
            });
        }
        let mut seen_symbols = BTreeSet::new();
        for c in &self.contracts {
            if c.service.is_empty() || c.symbol.is_empty() {
                return Err(ReplayError::InvalidTape {
                    reason: "trusted contract has empty service or symbol".to_owned(),
                });
            }
            if !seen_symbols.insert(c.symbol.as_str()) {
                return Err(ReplayError::InvalidTape {
                    reason: format!("duplicate trusted contract for symbol `{}`", c.symbol),
                });
            }
            if c.witness.is_empty() {
                return Err(ReplayError::InvalidTape {
                    reason: format!("trusted contract `{}` has empty witness", c.symbol),
                });
            }
            match &c.mode {
                TrustedOrderMode::Pure | TrustedOrderMode::SingleThreaded => {}
                TrustedOrderMode::DeclaredSyncPoints { points } => {
                    if points.is_empty() {
                        return Err(ReplayError::InvalidTape {
                            reason: format!(
                                "trusted contract `{}` uses DeclaredSyncPoints with zero points",
                                c.symbol
                            ),
                        });
                    }
                    let mut seen_ids = BTreeSet::new();
                    for p in points {
                        if p.point_id == 0 || p.name.is_empty() {
                            return Err(ReplayError::InvalidTape {
                                reason: format!(
                                    "trusted contract `{}` has invalid point_id={} name=`{}`",
                                    c.symbol, p.point_id, p.name
                                ),
                            });
                        }
                        if !seen_ids.insert(p.point_id) {
                            return Err(ReplayError::InvalidTape {
                                reason: format!(
                                    "trusted contract `{}` duplicates point_id={}",
                                    c.symbol, p.point_id
                                ),
                            });
                        }
                    }
                }
                TrustedOrderMode::OpaqueExternal { reason } => {
                    if reason.is_empty() {
                        return Err(ReplayError::InvalidTape {
                            reason: format!(
                                "trusted contract `{}` is OpaqueExternal with empty reason",
                                c.symbol
                            ),
                        });
                    }
                }
            }
        }
        Ok(())
    }

    pub fn lookup(&self, symbol: &str) -> Option<&TrustedSyncContract> {
        self.contracts.iter().find(|c| c.symbol == symbol)
    }

    pub fn to_json(&self) -> Json {
        let items: Vec<Json> = self
            .contracts
            .iter()
            .map(|c| {
                let (mode_name, points, reason) = match &c.mode {
                    TrustedOrderMode::Pure => ("pure", Json::Arr(Vec::new()), Json::Null),
                    TrustedOrderMode::SingleThreaded => {
                        ("single_threaded", Json::Arr(Vec::new()), Json::Null)
                    }
                    TrustedOrderMode::DeclaredSyncPoints { points } => {
                        let arr = points
                            .iter()
                            .map(|p| {
                                Json::obj([
                                    ("point_id", Json::Uint(u64::from(p.point_id))),
                                    ("name", Json::s(&p.name)),
                                    ("ordering", Json::s(p.ordering.as_str())),
                                    ("tracks_msg_id", Json::Bool(p.tracks_msg_id)),
                                    ("tracks_outcome", Json::Bool(p.tracks_outcome)),
                                    ("tracks_value", Json::Bool(p.tracks_value)),
                                ])
                            })
                            .collect();
                        ("declared_sync_points", Json::Arr(arr), Json::Null)
                    }
                    TrustedOrderMode::OpaqueExternal { reason } => {
                        ("opaque_external", Json::Arr(Vec::new()), Json::s(reason))
                    }
                };
                Json::obj([
                    ("service", Json::s(&c.service)),
                    ("symbol", Json::s(&c.symbol)),
                    ("mode", Json::s(mode_name)),
                    ("points", points),
                    ("reason", reason),
                    ("witness", Json::s(&c.witness)),
                ])
            })
            .collect();
        Json::Arr(items)
    }

    pub fn from_json(j: &Json) -> Result<Self, ReplayError> {
        let arr = j.as_arr().ok_or_else(|| ReplayError::InvalidTape {
            reason: "trusted manifest JSON must be an array".to_owned(),
        })?;
        let mut contracts = Vec::with_capacity(arr.len().min(MAX_TRUSTED_DECLS));
        for entry in arr {
            let service = req_str(entry, "service")?;
            let symbol = req_str(entry, "symbol")?;
            let mode_str = req_str(entry, "mode")?;
            let witness = req_str(entry, "witness")?;
            let mode = match mode_str.as_str() {
                "pure" => TrustedOrderMode::Pure,
                "single_threaded" => TrustedOrderMode::SingleThreaded,
                "declared_sync_points" => {
                    let pts = entry
                        .get("points")
                        .and_then(Json::as_arr)
                        .ok_or_else(|| ReplayError::InvalidTape {
                            reason: format!(
                                "trusted contract `{symbol}` missing `points` array"
                            ),
                        })?;
                    let mut points = Vec::with_capacity(pts.len());
                    for p in pts {
                        let raw_id = p.get("point_id").and_then(Json::as_u64).ok_or_else(|| {
                            ReplayError::InvalidTape {
                                reason: format!("trusted point in `{symbol}` missing `point_id`"),
                            }
                        })?;
                        let point_id = u32::try_from(raw_id).map_err(|_| {
                            ReplayError::InvalidTape {
                                reason: format!(
                                    "trusted point_id {raw_id} in `{symbol}` overflows u32"
                                ),
                            }
                        })?;
                        let name = req_str(p, "name")?;
                        let ordering = TrustedOrderStrength::parse(&req_str(p, "ordering")?)?;
                        let tracks_msg_id = req_bool(p, "tracks_msg_id")?;
                        let tracks_outcome = req_bool(p, "tracks_outcome")?;
                        let tracks_value = req_bool(p, "tracks_value")?;
                        points.push(TrustedSyncPointDecl {
                            point_id,
                            name,
                            ordering,
                            tracks_msg_id,
                            tracks_outcome,
                            tracks_value,
                        });
                    }
                    TrustedOrderMode::DeclaredSyncPoints { points }
                }
                "opaque_external" => {
                    let reason = req_str(entry, "reason")?;
                    TrustedOrderMode::OpaqueExternal { reason }
                }
                other => {
                    return Err(ReplayError::InvalidTape {
                        reason: format!("unknown trusted contract mode `{other}`"),
                    });
                }
            };
            contracts.push(TrustedSyncContract {
                service,
                symbol,
                mode,
                witness,
            });
        }
        let manifest = Self { contracts };
        manifest.validate()?;
        Ok(manifest)
    }

    /// Parses canonical tab-separated manifest rows:
    /// `service\tsymbol\tmode\tdetail\twitness`
    /// where `detail` is `-` for `pure`/`single_threaded`, free text for `opaque_external`,
    /// or `;`-separated `point_id:name:ordering:msg(0|1):out(0|1):val(0|1)` tuples for
    /// `declared_sync_points`. Backslash escapes `\`, `\t`, `\n`, `\r`, `:`, and `;`.
    pub fn parse_tsv(text: &str) -> Result<Self, ReplayError> {
        const HEADER: &str = "service\tsymbol\tmode\tdetail\twitness";
        let mut lines = text.lines();
        let header = lines.next().ok_or_else(|| ReplayError::InvalidTape {
            reason: "trusted sync manifest TSV is empty".to_owned(),
        })?;
        if header != HEADER {
            return Err(ReplayError::InvalidTape {
                reason: format!("unexpected trusted sync manifest header `{header}`"),
            });
        }
        let mut contracts = Vec::new();
        for (idx, line) in lines.enumerate() {
            if line.is_empty() {
                continue;
            }
            let line_no = idx + 2;
            let raw_cols = split_escaped(line, '\t', line_no)?;
            if raw_cols.len() != 5 {
                return Err(ReplayError::InvalidTape {
                    reason: format!(
                        "trusted sync manifest line {line_no}: expected 5 columns, got {}",
                        raw_cols.len()
                    ),
                });
            }
            let service = unescape_tsv(&raw_cols[0], line_no)?;
            let symbol = unescape_tsv(&raw_cols[1], line_no)?;
            let mode_str = unescape_tsv(&raw_cols[2], line_no)?;
            let witness = unescape_tsv(&raw_cols[4], line_no)?;
            let mode = match mode_str.as_str() {
                "pure" => TrustedOrderMode::Pure,
                "single_threaded" => TrustedOrderMode::SingleThreaded,
                "opaque_external" => TrustedOrderMode::OpaqueExternal {
                    reason: unescape_tsv(&raw_cols[3], line_no)?,
                },
                "declared_sync_points" => {
                    let mut points = Vec::new();
                    for spec in split_escaped(&raw_cols[3], ';', line_no)? {
                        let fields = split_escaped(&spec, ':', line_no)?;
                        if fields.len() != 6 {
                            return Err(ReplayError::InvalidTape {
                                reason: format!(
                                    "trusted sync manifest line {line_no}: malformed point `{spec}`"
                                ),
                            });
                        }
                        let point_id = fields[0].parse::<u32>().map_err(|_| {
                            ReplayError::InvalidTape {
                                reason: format!(
                                    "trusted sync manifest line {line_no}: invalid point_id `{}`",
                                    fields[0]
                                ),
                            }
                        })?;
                        let name = unescape_tsv(&fields[1], line_no)?;
                        let ordering = TrustedOrderStrength::parse(&unescape_tsv(&fields[2], line_no)?)?;
                        points.push(TrustedSyncPointDecl {
                            point_id,
                            name,
                            ordering,
                            tracks_msg_id: parse_flag(&fields[3], line_no, "tracks_msg_id")?,
                            tracks_outcome: parse_flag(&fields[4], line_no, "tracks_outcome")?,
                            tracks_value: parse_flag(&fields[5], line_no, "tracks_value")?,
                        });
                    }
                    TrustedOrderMode::DeclaredSyncPoints { points }
                }
                other => {
                    return Err(ReplayError::InvalidTape {
                        reason: format!(
                            "trusted sync manifest line {line_no}: unknown mode `{other}`"
                        ),
                    });
                }
            };
            contracts.push(TrustedSyncContract {
                service,
                symbol,
                mode,
                witness,
            });
        }
        let manifest = Self { contracts };
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn to_tsv(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::from("service\tsymbol\tmode\tdetail\twitness\n");
        for c in &self.contracts {
            let (mode, detail) = match &c.mode {
                TrustedOrderMode::Pure => ("pure", "-".to_owned()),
                TrustedOrderMode::SingleThreaded => ("single_threaded", "-".to_owned()),
                TrustedOrderMode::OpaqueExternal { reason } => {
                    ("opaque_external", escape_tsv(reason, false))
                }
                TrustedOrderMode::DeclaredSyncPoints { points } => {
                    let mut buf = String::new();
                    for (i, p) in points.iter().enumerate() {
                        if i > 0 {
                            buf.push(';');
                        }
                        let _ = write!(
                            buf,
                            "{}:{}:{}:{}:{}:{}",
                            p.point_id,
                            escape_tsv(&p.name, true),
                            p.ordering.as_str(),
                            u8::from(p.tracks_msg_id),
                            u8::from(p.tracks_outcome),
                            u8::from(p.tracks_value)
                        );
                    }
                    ("declared_sync_points", buf)
                }
            };
            let _ = writeln!(
                out,
                "{}\t{}\t{mode}\t{detail}\t{}",
                escape_tsv(&c.service, false),
                escape_tsv(&c.symbol, false),
                escape_tsv(&c.witness, false)
            );
        }
        out
    }
}

/// Outcome of verifying `trusted` sync declarations against recorded events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrustedCheckResult {
    Ok,
    Inconclusive { reason: String },
}

/// Fail-closed validation of every `trusted` contract referenced by `archive`.
///
/// - Undeclared trusted symbols, undeclared `point_id`s, `Pure` symbols emitting sync points,
///   `SingleThreaded` symbols running on multiple cores, or missing required `msg_id`/`outcome`
///   fields return `Err`.
/// - `OpaqueExternal` contracts prevent claiming exact replay and return
///   [`TrustedCheckResult::Inconclusive`].
pub fn verify_trusted_contracts(archive: &MulticoreArchive) -> Result<TrustedCheckResult, ReplayError> {
    archive.trusted_manifest.validate()?;
    let mut single_owner_core: std::collections::BTreeMap<&str, u32> =
        std::collections::BTreeMap::new();
    let mut opaque_reason: Option<String> = None;

    for sym in &archive.trusted_symbols {
        let contract = archive
            .trusted_manifest
            .lookup(sym)
            .ok_or_else(|| ReplayError::InvalidTape {
                reason: format!("trusted symbol `{sym}` has no sync-order declaration"),
            })?;
        if let TrustedOrderMode::OpaqueExternal { reason } = &contract.mode {
            if opaque_reason.is_none() {
                opaque_reason = Some(format!(
                    "trusted symbol `{sym}` declares OpaqueExternal: {reason}"
                ));
            }
        }
    }

    for stream in &archive.core_streams {
        for ev in &stream.events {
            if ev.kind == SyncKind::TrustedSyncPoint && ev.trusted_sym_id == 0 {
                return Err(ReplayError::InvalidTape {
                    reason: format!(
                        "TrustedSyncPoint at core {} seq {} has trusted_sym_id=0",
                        ev.core_id, ev.core_seq
                    ),
                });
            }
            if ev.trusted_sym_id == 0 {
                continue;
            }
            let sym = archive
                .trusted_symbols
                .get((ev.trusted_sym_id - 1) as usize)
                .ok_or_else(|| ReplayError::InvalidTape {
                    reason: format!(
                        "trusted_sym_id {} out of range (table len {})",
                        ev.trusted_sym_id,
                        archive.trusted_symbols.len()
                    ),
                })?;
            let contract = archive
                .trusted_manifest
                .lookup(sym)
                .ok_or_else(|| ReplayError::InvalidTape {
                    reason: format!("trusted symbol `{sym}` missing from manifest"),
                })?;
            match &contract.mode {
                TrustedOrderMode::Pure => {
                    return Err(ReplayError::InvalidTape {
                        reason: format!(
                            "trusted symbol `{sym}` declared Pure but emitted {:?} at core {} seq {}",
                            ev.kind, ev.core_id, ev.core_seq
                        ),
                    });
                }
                TrustedOrderMode::SingleThreaded => {
                    if let Some(&first_core) = single_owner_core.get(sym.as_str()) {
                        if first_core != ev.core_id {
                            return Err(ReplayError::InvalidTape {
                                reason: format!(
                                    "trusted symbol `{sym}` declared SingleThreaded ran on cores {first_core} and {}",
                                    ev.core_id
                                ),
                            });
                        }
                    } else {
                        single_owner_core.insert(sym.as_str(), ev.core_id);
                    }
                }
                TrustedOrderMode::DeclaredSyncPoints { points } => {
                    if ev.kind != SyncKind::TrustedSyncPoint {
                        return Err(ReplayError::InvalidTape {
                            reason: format!(
                                "trusted symbol `{sym}` emitted {:?} instead of TrustedSyncPoint at core {} seq {}",
                                ev.kind, ev.core_id, ev.core_seq
                            ),
                        });
                    }
                    let point = points
                        .iter()
                        .find(|p| p.point_id == ev.resource_id)
                        .ok_or_else(|| ReplayError::InvalidTape {
                            reason: format!(
                                "trusted symbol `{sym}` emitted undeclared sync point_id={}",
                                ev.resource_id
                            ),
                        })?;
                    if point.tracks_msg_id && ev.msg_id == 0 {
                        return Err(ReplayError::InvalidTape {
                            reason: format!(
                                "trusted symbol `{sym}` point `{}` requires msg_id != 0 at core {} seq {}",
                                point.name, ev.core_id, ev.core_seq
                            ),
                        });
                    }
                    if point.tracks_outcome && ev.outcome == SyncOutcome::Unspecified {
                        return Err(ReplayError::InvalidTape {
                            reason: format!(
                                "trusted symbol `{sym}` point `{}` requires explicit outcome at core {} seq {}",
                                point.name, ev.core_id, ev.core_seq
                            ),
                        });
                    }
                }
                TrustedOrderMode::OpaqueExternal { reason } => {
                    if opaque_reason.is_none() {
                        opaque_reason = Some(format!(
                            "trusted symbol `{sym}` declares OpaqueExternal: {reason}"
                        ));
                    }
                }
            }
        }
    }

    Ok(match opaque_reason {
        Some(reason) => TrustedCheckResult::Inconclusive { reason },
        None => TrustedCheckResult::Ok,
    })
}

/// Checks concurrency-relevant primitives from `crates/slime-mir/src/trusted/inventory.tsv`
/// against a [`TrustedSyncManifest`], returning sorted symbols that still lack declarations.
pub fn verify_inventory_sync_declarations(
    primitives: &[TrustedPrimitive],
    manifest: &TrustedSyncManifest,
) -> Result<Vec<String>, ReplayError> {
    manifest.validate()?;
    let mut missing = Vec::new();
    for prim in primitives {
        let lower_threads = prim
            .threads
            .to_ascii_lowercase()
            .replace("zero process-global", "");
        let sync_relevant = prim.service == "slime-rt-tasks"
            || lower_threads.contains("lock")
            || lower_threads.contains("mutex")
            || lower_threads.contains("atomic")
            || lower_threads.contains("channel")
            || lower_threads.contains("barrier")
            || lower_threads.contains("fiber")
            || lower_threads.contains("spsc")
            || lower_threads.contains("process-global")
            || lower_threads.contains("not synchronized")
            || lower_threads.contains("not thread-local")
            || lower_threads.contains("must serialize")
            || lower_threads.contains("concurrent")
            || lower_threads.contains("mutates handle slot");
        if sync_relevant && manifest.lookup(&prim.symbol).is_none() {
            missing.push(prim.symbol.clone());
        }
    }
    missing.sort();
    missing.dedup();
    Ok(missing)
}

fn req_str(obj: &Json, key: &str) -> Result<String, ReplayError> {
    obj.get(key)
        .and_then(Json::as_str)
        .map(str::to_owned)
        .ok_or_else(|| ReplayError::InvalidTape {
            reason: format!("trusted manifest entry missing string `{key}`"),
        })
}

fn req_bool(obj: &Json, key: &str) -> Result<bool, ReplayError> {
    obj.get(key)
        .and_then(Json::as_bool)
        .ok_or_else(|| ReplayError::InvalidTape {
            reason: format!("trusted manifest entry missing bool `{key}`"),
        })
}

fn parse_flag(raw: &str, line_no: usize, name: &str) -> Result<bool, ReplayError> {
    match raw {
        "0" => Ok(false),
        "1" => Ok(true),
        other => Err(ReplayError::InvalidTape {
            reason: format!("trusted sync manifest line {line_no}: invalid {name} `{other}`"),
        }),
    }
}

fn escape_tsv(raw: &str, escape_point_delims: bool) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            ':' if escape_point_delims => out.push_str("\\:"),
            ';' if escape_point_delims => out.push_str("\\;"),
            _ => out.push(ch),
        }
    }
    out
}

fn split_escaped(raw: &str, delim: char, line_no: usize) -> Result<Vec<String>, ReplayError> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let Some(next) = chars.next() else {
                return Err(ReplayError::InvalidTape {
                    reason: format!("trusted sync manifest line {line_no}: dangling backslash escape"),
                });
            };
            cur.push('\\');
            cur.push(next);
        } else if ch == delim {
            parts.push(cur);
            cur = String::new();
        } else {
            cur.push(ch);
        }
    }
    parts.push(cur);
    Ok(parts)
}

fn unescape_tsv(raw: &str, line_no: usize) -> Result<String, ReplayError> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let Some(next) = chars.next() else {
                return Err(ReplayError::InvalidTape {
                    reason: format!("trusted sync manifest line {line_no}: dangling backslash escape"),
                });
            };
            match next {
                '\\' => out.push('\\'),
                't' => out.push('\t'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                ':' => out.push(':'),
                ';' => out.push(';'),
                other => {
                    return Err(ReplayError::InvalidTape {
                        reason: format!(
                            "trusted sync manifest line {line_no}: unknown escape `\\{other}`"
                        ),
                    });
                }
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}
