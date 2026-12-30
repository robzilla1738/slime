//! Strict checksummed binary codec (`SLMMCR01`), archive validator, and deterministic JSON export.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use slime_mir::TrapCode;

use crate::error::ReplayError;
use crate::identity::sha256;
use crate::mini_json::{hex_encode, Json};
use crate::slimerun::ReplayFidelity;
use crate::tape::MAX_STRING_LEN;

use super::trusted::TrustedSyncManifest;
use super::{
    CoreStream, CoverageState, ExternalInput, MulticoreArchive, MulticoreHeader, NamedOutput,
    RecordedTrap, RunOutcome, SyncEvent, SyncKind, SyncOutcome, MAX_CORES, MAX_EVENTS_PER_CORE,
    MAX_EXTERNAL_INPUTS, MAX_MULTICORE_BYTES, MAX_OUTPUTS, MAX_PAYLOAD_BYTES, MAX_TOTAL_EVENTS,
    MAX_TRUSTED_DECLS, SLMMCR01_MAGIC, SLMMCR01_VERSION,
};

/// Validates structural integrity, sequence monotonicity, resource ticket consistency,
/// happens-before edge validity, DAG acyclicity, trusted manifest bounds, and outcome hash.
pub fn validate_archive(archive: &MulticoreArchive) -> Result<(), ReplayError> {
    let hdr = &archive.header;
    if hdr.version != SLMMCR01_VERSION {
        return Err(ReplayError::InvalidTape {
            reason: format!("unsupported SLMMCR01 version {}", hdr.version),
        });
    }
    if hdr.target_triple.len() > MAX_STRING_LEN {
        return Err(ReplayError::InvalidTape {
            reason: "target_triple exceeds MAX_STRING_LEN".to_owned(),
        });
    }
    if hdr.recorded_cores == 0 || (hdr.recorded_cores as usize) > MAX_CORES {
        return Err(ReplayError::InvalidTape {
            reason: format!("invalid recorded_cores {}", hdr.recorded_cores),
        });
    }
    if archive.core_streams.len() > MAX_CORES
        || archive.core_streams.len() > hdr.recorded_cores as usize
    {
        return Err(ReplayError::InvalidTape {
            reason: format!(
                "core_streams len {} exceeds recorded_cores {}",
                archive.core_streams.len(),
                hdr.recorded_cores
            ),
        });
    }
    if archive.trusted_symbols.len() > MAX_TRUSTED_DECLS {
        return Err(ReplayError::InvalidTape {
            reason: "trusted_symbols exceeds MAX_TRUSTED_DECLS".to_owned(),
        });
    }
    archive.trusted_manifest.validate()?;
    if archive.external_inputs.len() > MAX_EXTERNAL_INPUTS {
        return Err(ReplayError::InvalidTape {
            reason: "external_inputs exceeds MAX_EXTERNAL_INPUTS".to_owned(),
        });
    }
    if archive.expected_outcome.outputs.len() > MAX_OUTPUTS {
        return Err(ReplayError::InvalidTape {
            reason: "outputs exceeds MAX_OUTPUTS".to_owned(),
        });
    }
    if archive.expected_outcome.stdout.len() > MAX_PAYLOAD_BYTES {
        return Err(ReplayError::InvalidTape {
            reason: "stdout exceeds MAX_PAYLOAD_BYTES".to_owned(),
        });
    }

    let complete = archive.is_complete();
    let mut seen_cores = BTreeSet::new();
    let mut event_nodes: BTreeMap<(u32, u64), usize> = BTreeMap::new();
    let mut by_resource: BTreeMap<(u32, u32), Vec<(u64, usize)>> = BTreeMap::new();
    let mut flat_events: Vec<&SyncEvent> = Vec::new();
    let mut total_events = 0usize;

    for stream in &archive.core_streams {
        if !seen_cores.insert(stream.core_id) {
            return Err(ReplayError::InvalidTape {
                reason: format!("duplicate core_id {}", stream.core_id),
            });
        }
        if stream.events.len() > MAX_EVENTS_PER_CORE {
            return Err(ReplayError::InvalidTape {
                reason: format!(
                    "core {} events {} exceeds MAX_EVENTS_PER_CORE",
                    stream.core_id,
                    stream.events.len()
                ),
            });
        }
        total_events = total_events
            .checked_add(stream.events.len())
            .filter(|&n| n <= MAX_TOTAL_EVENTS)
            .ok_or_else(|| ReplayError::InvalidTape {
                reason: "total events exceed MAX_TOTAL_EVENTS".to_owned(),
            })?;

        let mut prev_seq = 0u64;
        for (idx, ev) in stream.events.iter().enumerate() {
            if ev.core_id != stream.core_id {
                return Err(ReplayError::InvalidTape {
                    reason: format!(
                        "event core_id {} does not match stream core_id {}",
                        ev.core_id, stream.core_id
                    ),
                });
            }
            if ev.core_seq <= prev_seq {
                return Err(ReplayError::InvalidTape {
                    reason: format!(
                        "core {} non-monotonic core_seq {} after {prev_seq}",
                        stream.core_id, ev.core_seq
                    ),
                });
            }
            if complete && ev.core_seq != (idx as u64) + 1 {
                return Err(ReplayError::InvalidTape {
                    reason: format!(
                        "core {} complete archive has core_seq gap at index {idx}: got {}",
                        stream.core_id, ev.core_seq
                    ),
                });
            }
            prev_seq = ev.core_seq;
            if ev.resource_seq == 0 {
                return Err(ReplayError::InvalidTape {
                    reason: format!(
                        "core {} seq {} has resource_seq == 0",
                        ev.core_id, ev.core_seq
                    ),
                });
            }
            if (ev.trusted_sym_id as usize) > archive.trusted_symbols.len() {
                return Err(ReplayError::InvalidTape {
                    reason: format!(
                        "core {} seq {} trusted_sym_id {} out of range",
                        ev.core_id, ev.core_seq, ev.trusted_sym_id
                    ),
                });
            }
            if complete && ev.outcome == SyncOutcome::Unspecified {
                return Err(ReplayError::InvalidTape {
                    reason: format!(
                        "core {} seq {} in complete archive has SyncOutcome::Unspecified",
                        ev.core_id, ev.core_seq
                    ),
                });
            }
            if ev.dep_core.is_some() != ev.dep_seq.is_some() {
                return Err(ReplayError::InvalidTape {
                    reason: format!(
                        "core {} seq {} has half-specified producer dep",
                        ev.core_id, ev.core_seq
                    ),
                });
            }
            let node_id = flat_events.len();
            flat_events.push(ev);
            event_nodes.insert((ev.core_id, ev.core_seq), node_id);
            by_resource
                .entry((ev.trusted_sym_id, ev.resource_id))
                .or_default()
                .push((ev.resource_seq, node_id));
        }
    }

    for ((sym_id, res_id), list) in &mut by_resource {
        list.sort_by_key(|&(seq, _)| seq);
        let mut prev_res_seq = 0u64;
        for (idx, &(seq, _)) in list.iter().enumerate() {
            if seq == prev_res_seq {
                return Err(ReplayError::InvalidTape {
                    reason: format!(
                        "resource (sym={sym_id}, res={res_id}) duplicate resource_seq {seq}"
                    ),
                });
            }
            if complete && seq != (idx as u64) + 1 {
                return Err(ReplayError::InvalidTape {
                    reason: format!(
                        "resource (sym={sym_id}, res={res_id}) complete archive has ticket gap at index {idx}: got {seq}"
                    ),
                });
            }
            prev_res_seq = seq;
        }
    }

    for ev in &flat_events {
        if let (Some(dc), Some(ds)) = (ev.dep_core, ev.dep_seq) {
            if dc == ev.core_id && ds == ev.core_seq {
                return Err(ReplayError::InvalidTape {
                    reason: format!("core {} seq {} depends on itself", ev.core_id, ev.core_seq),
                });
            }
            // Dropped/partial recordings may omit a producer whose consumer was still captured.
            if complete && !event_nodes.contains_key(&(dc, ds)) {
                return Err(ReplayError::InvalidTape {
                    reason: format!(
                        "core {} seq {} has dangling dep ({dc}, {ds})",
                        ev.core_id, ev.core_seq
                    ),
                });
            }
        }
    }

    check_acyclic(&archive.core_streams, &by_resource, &flat_events, &event_nodes)?;

    let want_hash = RunOutcome::compute_state_hash(
        &archive.expected_outcome.outputs,
        &archive.expected_outcome.stdout,
        archive.expected_outcome.trap.as_ref(),
    );
    if archive.expected_outcome.state_hash != want_hash {
        return Err(ReplayError::InvalidTape {
            reason: "expected_outcome state_hash does not match outputs/stdout/trap".to_owned(),
        });
    }
    Ok(())
}

fn check_acyclic(
    streams: &[CoreStream],
    by_resource: &BTreeMap<(u32, u32), Vec<(u64, usize)>>,
    flat_events: &[&SyncEvent],
    event_nodes: &BTreeMap<(u32, u64), usize>,
) -> Result<(), ReplayError> {
    let n = flat_events.len();
    if n == 0 {
        return Ok(());
    }
    let mut indegree = vec![0u32; n];
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut add_edge = |from: usize, to: usize| {
        adj[from].push(to);
        indegree[to] = indegree[to].saturating_add(1);
    };

    let mut offset = 0usize;
    for s in streams {
        for i in 1..s.events.len() {
            add_edge(offset + i - 1, offset + i);
        }
        offset += s.events.len();
    }
    for list in by_resource.values() {
        for w in list.windows(2) {
            add_edge(w[0].1, w[1].1);
        }
    }
    for (to_id, ev) in flat_events.iter().enumerate() {
        if let (Some(dc), Some(ds)) = (ev.dep_core, ev.dep_seq) {
            if let Some(&from_id) = event_nodes.get(&(dc, ds)) {
                add_edge(from_id, to_id);
            }
        }
    }

    let mut queue: VecDeque<usize> = indegree
        .iter()
        .enumerate()
        .filter_map(|(i, &d)| (d == 0).then_some(i))
        .collect();
    let mut visited = 0usize;
    while let Some(u) = queue.pop_front() {
        visited += 1;
        for &v in &adj[u] {
            indegree[v] -= 1;
            if indegree[v] == 0 {
                queue.push_back(v);
            }
        }
    }
    if visited != n {
        return Err(ReplayError::InvalidTape {
            reason: format!(
                "cycle detected in multicore happens-before graph ({visited} of {n} events ordered)"
            ),
        });
    }
    Ok(())
}

/// Encodes a validated [`MulticoreArchive`] into the SHA-256 checksummed `SLMMCR01` binary format.
pub fn encode_multicore_bin(archive: &MulticoreArchive) -> Result<Vec<u8>, ReplayError> {
    validate_archive(archive)?;
    let mut body = Vec::new();
    let h = &archive.header;
    body.extend_from_slice(&h.version.to_le_bytes());
    body.extend_from_slice(&h.build_sha256);
    body.extend_from_slice(&h.iface_sha256);
    write_str(&h.target_triple, &mut body)?;
    body.extend_from_slice(&h.seed.to_le_bytes());
    body.extend_from_slice(&h.recorded_cores.to_le_bytes());
    body.push(h.fidelity as u8);
    match &h.coverage {
        CoverageState::Complete => body.push(0),
        CoverageState::Dropped {
            dropped_events,
            reason,
        } => {
            body.push(1);
            body.extend_from_slice(&dropped_events.to_le_bytes());
            write_str(reason, &mut body)?;
        }
        CoverageState::Partial { reason } => {
            body.push(2);
            write_str(reason, &mut body)?;
        }
    }

    let manifest_json = archive.trusted_manifest.to_json().to_compact();
    write_bytes_with_limit(manifest_json.as_bytes(), MAX_PAYLOAD_BYTES, &mut body)?;

    write_len(archive.trusted_symbols.len(), MAX_TRUSTED_DECLS, &mut body)?;
    for sym in &archive.trusted_symbols {
        write_str(sym, &mut body)?;
    }

    write_len(archive.core_streams.len(), MAX_CORES, &mut body)?;
    for stream in &archive.core_streams {
        body.extend_from_slice(&stream.core_id.to_le_bytes());
        body.extend_from_slice(&stream.dropped_events.to_le_bytes());
        write_len(stream.events.len(), MAX_EVENTS_PER_CORE, &mut body)?;
        for ev in &stream.events {
            body.extend_from_slice(&ev.core_seq.to_le_bytes());
            body.extend_from_slice(&ev.resource_seq.to_le_bytes());
            body.extend_from_slice(&ev.task_id.to_le_bytes());
            body.extend_from_slice(&ev.resource_id.to_le_bytes());
            body.push(ev.kind as u8);
            let (otag, odata) = ev.outcome.encode_parts();
            body.push(otag);
            body.extend_from_slice(&odata.to_le_bytes());
            body.extend_from_slice(&ev.msg_id.to_le_bytes());
            body.extend_from_slice(&ev.value.to_le_bytes());
            match (ev.dep_core, ev.dep_seq) {
                (Some(dc), Some(ds)) => {
                    body.push(1);
                    body.extend_from_slice(&dc.to_le_bytes());
                    body.extend_from_slice(&ds.to_le_bytes());
                }
                _ => body.push(0),
            }
            body.extend_from_slice(&ev.trusted_sym_id.to_le_bytes());
        }
    }

    write_len(archive.external_inputs.len(), MAX_EXTERNAL_INPUTS, &mut body)?;
    for input in &archive.external_inputs {
        body.extend_from_slice(&input.seq.to_le_bytes());
        body.extend_from_slice(&input.resource_id.to_le_bytes());
        write_str(&input.kind, &mut body)?;
        write_bytes_with_limit(&input.payload, MAX_PAYLOAD_BYTES, &mut body)?;
        body.push(u8::from(input.redacted));
    }

    let out = &archive.expected_outcome;
    write_len(out.outputs.len(), MAX_OUTPUTS, &mut body)?;
    for item in &out.outputs {
        write_str(&item.key, &mut body)?;
        write_bytes_with_limit(&item.value, MAX_PAYLOAD_BYTES, &mut body)?;
    }
    write_bytes_with_limit(&out.stdout, MAX_PAYLOAD_BYTES, &mut body)?;
    match &out.trap {
        None => body.push(0),
        Some(t) => {
            body.push(1);
            body.extend_from_slice(&(t.code as u32).to_le_bytes());
            body.extend_from_slice(&t.task_id.to_le_bytes());
            body.extend_from_slice(&t.core_id.to_le_bytes());
            body.extend_from_slice(&t.at_core_seq.to_le_bytes());
            write_str(&t.message, &mut body)?;
        }
    }
    body.extend_from_slice(&out.state_hash);

    let total = SLMMCR01_MAGIC.len() + body.len() + 32;
    if total > MAX_MULTICORE_BYTES {
        return Err(ReplayError::InvalidTape {
            reason: format!("SLMMCR01 archive {total} B exceeds MAX_MULTICORE_BYTES"),
        });
    }
    let digest = sha256(&body);
    let mut bytes = Vec::with_capacity(total);
    bytes.extend_from_slice(SLMMCR01_MAGIC);
    bytes.extend_from_slice(&body);
    bytes.extend_from_slice(&digest);
    Ok(bytes)
}

/// Decodes and strictly validates a SHA-256 checksummed `SLMMCR01` binary archive.
pub fn decode_multicore_bin(bytes: &[u8]) -> Result<MulticoreArchive, ReplayError> {
    if bytes.len() > MAX_MULTICORE_BYTES {
        return Err(ReplayError::InvalidTape {
            reason: format!("SLMMCR01 archive exceeds MAX_MULTICORE_BYTES ({})", bytes.len()),
        });
    }
    if bytes.len() < 40 || &bytes[..8] != SLMMCR01_MAGIC {
        return Err(ReplayError::InvalidTape {
            reason: "invalid SLMMCR01 magic header".to_owned(),
        });
    }
    let body = &bytes[8..bytes.len() - 32];
    let want_digest = &bytes[bytes.len() - 32..];
    if sha256(body) != want_digest {
        return Err(ReplayError::InvalidTape {
            reason: "SLMMCR01 SHA-256 checksum mismatch".to_owned(),
        });
    }
    let mut c = Cursor::new(body);
    let version = c.read_u16()?;
    if version != SLMMCR01_VERSION {
        return Err(ReplayError::InvalidTape {
            reason: format!("unsupported SLMMCR01 version {version}"),
        });
    }
    let build_sha256 = c.read_32()?;
    let iface_sha256 = c.read_32()?;
    let target_triple = c.read_str(MAX_STRING_LEN)?;
    let seed = c.read_u64()?;
    let recorded_cores = c.read_u32()?;
    let fidelity_raw = c.read_u8()?;
    let fidelity = ReplayFidelity::from_u8(fidelity_raw).ok_or_else(|| ReplayError::InvalidTape {
        reason: format!("unknown ReplayFidelity tag {fidelity_raw}"),
    })?;
    let coverage = match c.read_u8()? {
        0 => CoverageState::Complete,
        1 => CoverageState::Dropped {
            dropped_events: c.read_u64()?,
            reason: c.read_str(MAX_STRING_LEN)?,
        },
        2 => CoverageState::Partial {
            reason: c.read_str(MAX_STRING_LEN)?,
        },
        other => {
            return Err(ReplayError::InvalidTape {
                reason: format!("unknown CoverageState tag {other}"),
            });
        }
    };

    let manifest_bytes = c.read_bytes(MAX_PAYLOAD_BYTES)?;
    let manifest_str = std::str::from_utf8(manifest_bytes).map_err(|e| ReplayError::InvalidTape {
        reason: format!("trusted manifest not UTF-8: {e}"),
    })?;
    let manifest_json = crate::mini_json::parse(manifest_str).map_err(|e| ReplayError::InvalidTape {
        reason: format!("trusted manifest JSON invalid: {e}"),
    })?;
    let trusted_manifest = TrustedSyncManifest::from_json(&manifest_json)?;

    let sym_count = c.read_len_bounded(MAX_TRUSTED_DECLS, 4)?;
    let mut trusted_symbols = Vec::with_capacity(sym_count);
    for _ in 0..sym_count {
        trusted_symbols.push(c.read_str(MAX_STRING_LEN)?);
    }

    let core_count = c.read_len_bounded(MAX_CORES, 16)?;
    let mut core_streams = Vec::with_capacity(core_count);
    let mut total_events = 0usize;
    for _ in 0..core_count {
        let core_id = c.read_u32()?;
        let dropped_events = c.read_u64()?;
        let ev_count = c.read_len_bounded(MAX_EVENTS_PER_CORE, 55)?;
        total_events = total_events
            .checked_add(ev_count)
            .filter(|&n| n <= MAX_TOTAL_EVENTS)
            .ok_or_else(|| ReplayError::InvalidTape {
                reason: "total events exceed MAX_TOTAL_EVENTS".to_owned(),
            })?;
        let mut events = Vec::with_capacity(ev_count);
        for _ in 0..ev_count {
            let core_seq = c.read_u64()?;
            let resource_seq = c.read_u64()?;
            let task_id = c.read_u32()?;
            let resource_id = c.read_u32()?;
            let kind_raw = c.read_u8()?;
            let kind = SyncKind::from_u8(kind_raw).ok_or_else(|| ReplayError::InvalidTape {
                reason: format!("unknown SyncKind tag {kind_raw}"),
            })?;
            let otag = c.read_u8()?;
            let odata = c.read_u64()?;
            let outcome = SyncOutcome::decode_parts(otag, odata)?;
            let msg_id = c.read_u64()?;
            let value = c.read_u64()?;
            let (dep_core, dep_seq) = match c.read_u8()? {
                0 => (None, None),
                1 => (Some(c.read_u32()?), Some(c.read_u64()?)),
                other => {
                    return Err(ReplayError::InvalidTape {
                        reason: format!("invalid dep flag {other}"),
                    });
                }
            };
            let trusted_sym_id = c.read_u32()?;
            events.push(SyncEvent {
                core_id,
                core_seq,
                resource_seq,
                task_id,
                resource_id,
                kind,
                outcome,
                msg_id,
                value,
                dep_core,
                dep_seq,
                trusted_sym_id,
            });
        }
        core_streams.push(CoreStream {
            core_id,
            events,
            dropped_events,
        });
    }

    let ext_count = c.read_len_bounded(MAX_EXTERNAL_INPUTS, 21)?;
    let mut external_inputs = Vec::with_capacity(ext_count);
    for _ in 0..ext_count {
        let seq = c.read_u64()?;
        let resource_id = c.read_u32()?;
        let kind = c.read_str(MAX_STRING_LEN)?;
        let payload = c.read_bytes(MAX_PAYLOAD_BYTES)?.to_vec();
        let redacted = match c.read_u8()? {
            0 => false,
            1 => true,
            other => {
                return Err(ReplayError::InvalidTape {
                    reason: format!("invalid redacted flag {other}"),
                });
            }
        };
        external_inputs.push(ExternalInput {
            seq,
            resource_id,
            kind,
            payload,
            redacted,
        });
    }

    let out_count = c.read_len_bounded(MAX_OUTPUTS, 8)?;
    let mut outputs = Vec::with_capacity(out_count);
    for _ in 0..out_count {
        outputs.push(NamedOutput {
            key: c.read_str(MAX_STRING_LEN)?,
            value: c.read_bytes(MAX_PAYLOAD_BYTES)?.to_vec(),
        });
    }
    let stdout = c.read_bytes(MAX_PAYLOAD_BYTES)?.to_vec();
    let trap = match c.read_u8()? {
        0 => None,
        1 => {
            let raw_code = c.read_u32()?;
            let code = TrapCode::from_u32(raw_code).ok_or_else(|| ReplayError::InvalidTape {
                reason: format!("unknown TrapCode {raw_code}"),
            })?;
            Some(RecordedTrap {
                code,
                task_id: c.read_u32()?,
                core_id: c.read_u32()?,
                at_core_seq: c.read_u64()?,
                message: c.read_str(MAX_STRING_LEN)?,
            })
        }
        other => {
            return Err(ReplayError::InvalidTape {
                reason: format!("invalid trap flag {other}"),
            });
        }
    };
    let state_hash = c.read_32()?;
    if c.pos != c.data.len() {
        return Err(ReplayError::InvalidTape {
            reason: format!(
                "trailing bytes in SLMMCR01 archive ({} unread)",
                c.data.len() - c.pos
            ),
        });
    }

    let archive = MulticoreArchive {
        header: MulticoreHeader {
            version,
            build_sha256,
            iface_sha256,
            target_triple,
            seed,
            recorded_cores,
            fidelity,
            coverage,
        },
        core_streams,
        trusted_symbols,
        trusted_manifest,
        external_inputs,
        expected_outcome: RunOutcome {
            outputs,
            stdout,
            trap,
            state_hash,
        },
    };
    validate_archive(&archive)?;
    Ok(archive)
}

/// Deterministic JSON representation of a [`MulticoreArchive`] for inspection and debugging.
pub fn encode_multicore_json(archive: &MulticoreArchive) -> String {
    let coverage = match &archive.header.coverage {
        CoverageState::Complete => Json::obj([("state", Json::s("complete"))]),
        CoverageState::Dropped {
            dropped_events,
            reason,
        } => Json::obj([
            ("state", Json::s("dropped")),
            ("dropped_events", Json::Uint(*dropped_events)),
            ("reason", Json::s(reason)),
        ]),
        CoverageState::Partial { reason } => {
            Json::obj([("state", Json::s("partial")), ("reason", Json::s(reason))])
        }
    };
    let streams = archive
        .core_streams
        .iter()
        .map(|s| {
            let events = s
                .events
                .iter()
                .map(|ev| {
                    let (outcome_tag, outcome_data) = ev.outcome.encode_parts();
                    let dep = match (ev.dep_core, ev.dep_seq) {
                        (Some(dc), Some(ds)) => {
                            Json::Arr(vec![Json::Uint(u64::from(dc)), Json::Uint(ds)])
                        }
                        _ => Json::Null,
                    };
                    Json::obj([
                        ("core_seq", Json::Uint(ev.core_seq)),
                        ("resource_seq", Json::Uint(ev.resource_seq)),
                        ("task_id", Json::Uint(u64::from(ev.task_id))),
                        ("resource_id", Json::Uint(u64::from(ev.resource_id))),
                        ("kind", Json::s(ev.kind.as_str())),
                        ("outcome", Json::s(ev.outcome.as_str())),
                        ("outcome_tag", Json::Uint(u64::from(outcome_tag))),
                        ("outcome_data", Json::Uint(outcome_data)),
                        ("msg_id", Json::Uint(ev.msg_id)),
                        ("value", Json::Uint(ev.value)),
                        ("dep", dep),
                        ("trusted_sym_id", Json::Uint(u64::from(ev.trusted_sym_id))),
                    ])
                })
                .collect();
            Json::obj([
                ("core_id", Json::Uint(u64::from(s.core_id))),
                ("dropped_events", Json::Uint(s.dropped_events)),
                ("events", Json::Arr(events)),
            ])
        })
        .collect();
    let trap = match &archive.expected_outcome.trap {
        None => Json::Null,
        Some(t) => Json::obj([
            ("code", Json::s(t.code.as_str())),
            ("task_id", Json::Uint(u64::from(t.task_id))),
            ("core_id", Json::Uint(u64::from(t.core_id))),
            ("at_core_seq", Json::Uint(t.at_core_seq)),
            ("message", Json::s(&t.message)),
        ]),
    };
    Json::obj([
        ("format", Json::s("SLMMCR01")),
        ("version", Json::Uint(u64::from(archive.header.version))),
        ("target_triple", Json::s(&archive.header.target_triple)),
        ("seed", Json::Uint(archive.header.seed)),
        (
            "recorded_cores",
            Json::Uint(u64::from(archive.header.recorded_cores)),
        ),
        ("fidelity", Json::s(archive.header.fidelity.as_str())),
        ("coverage", coverage),
        (
            "build_sha256",
            Json::s(hex_encode(&archive.header.build_sha256)),
        ),
        (
            "iface_sha256",
            Json::s(hex_encode(&archive.header.iface_sha256)),
        ),
        ("trusted_manifest", archive.trusted_manifest.to_json()),
        (
            "trusted_symbols",
            Json::Arr(archive.trusted_symbols.iter().map(Json::s).collect()),
        ),
        ("core_streams", Json::Arr(streams)),
        (
            "state_hash",
            Json::s(hex_encode(&archive.expected_outcome.state_hash)),
        ),
        ("trap", trap),
    ])
    .to_compact()
}

fn write_len(len: usize, max: usize, out: &mut Vec<u8>) -> Result<(), ReplayError> {
    if len > max {
        return Err(ReplayError::InvalidTape {
            reason: format!("count {len} exceeds bound {max}"),
        });
    }
    let v = u32::try_from(len).map_err(|_| ReplayError::InvalidTape {
        reason: format!("count {len} overflows u32"),
    })?;
    out.extend_from_slice(&v.to_le_bytes());
    Ok(())
}

fn write_bytes_with_limit(
    bytes: &[u8],
    max: usize,
    out: &mut Vec<u8>,
) -> Result<(), ReplayError> {
    write_len(bytes.len(), max, out)?;
    out.extend_from_slice(bytes);
    Ok(())
}

fn write_str(s: &str, out: &mut Vec<u8>) -> Result<(), ReplayError> {
    write_bytes_with_limit(s.as_bytes(), MAX_STRING_LEN, out)
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ReplayError> {
        let end = self.pos.checked_add(n).ok_or_else(|| ReplayError::InvalidTape {
            reason: "SLMMCR01 cursor overflow".to_owned(),
        })?;
        let slice = self.data.get(self.pos..end).ok_or_else(|| ReplayError::InvalidTape {
            reason: format!(
                "truncated SLMMCR01 archive at offset {} (need {n} bytes)",
                self.pos
            ),
        })?;
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, ReplayError> {
        Ok(self.take(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, ReplayError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, ReplayError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, ReplayError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_32(&mut self) -> Result<[u8; 32], ReplayError> {
        let b = self.take(32)?;
        let mut out = [0u8; 32];
        out.copy_from_slice(b);
        Ok(out)
    }

    fn read_len(&mut self, max: usize) -> Result<usize, ReplayError> {
        let len = self.read_u32()? as usize;
        if len > max {
            return Err(ReplayError::InvalidTape {
                reason: format!("SLMMCR01 length {len} exceeds bound {max}"),
            });
        }
        Ok(len)
    }

    fn read_len_bounded(&mut self, max: usize, min_entry_bytes: usize) -> Result<usize, ReplayError> {
        let len = self.read_len(max)?;
        let remaining = self.data.len().saturating_sub(self.pos);
        if min_entry_bytes > 0 && len > remaining / min_entry_bytes {
            return Err(ReplayError::InvalidTape {
                reason: format!(
                    "SLMMCR01 length {len} cannot fit in {remaining} remaining bytes (min {min_entry_bytes} B/entry)"
                ),
            });
        }
        Ok(len)
    }

    fn read_bytes(&mut self, max: usize) -> Result<&'a [u8], ReplayError> {
        let len = self.read_len(max)?;
        self.take(len)
    }

    fn read_str(&mut self, max: usize) -> Result<String, ReplayError> {
        let b = self.read_bytes(max)?;
        std::str::from_utf8(b)
            .map(str::to_owned)
            .map_err(|e| ReplayError::InvalidTape {
                reason: format!("invalid UTF-8 in SLMMCR01 string: {e}"),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_rejects_forged_valid_checksum_huge_event_count_before_prealloc() {
        let mut body = Vec::new();
        body.extend_from_slice(&SLMMCR01_VERSION.to_le_bytes());
        body.extend_from_slice(&[0u8; 32]); // build_sha256
        body.extend_from_slice(&[0u8; 32]); // iface_sha256
        body.extend_from_slice(&0u32.to_le_bytes()); // target_triple
        body.extend_from_slice(&0u64.to_le_bytes()); // seed
        body.extend_from_slice(&1u32.to_le_bytes()); // recorded_cores
        body.push(0); // fidelity Exact
        body.push(0); // coverage Complete
        body.extend_from_slice(&2u32.to_le_bytes()); // manifest len
        body.extend_from_slice(b"[]");
        body.extend_from_slice(&0u32.to_le_bytes()); // sym_count
        body.extend_from_slice(&1u32.to_le_bytes()); // core_count
        body.extend_from_slice(&0u32.to_le_bytes()); // core_id
        body.extend_from_slice(&0u64.to_le_bytes()); // dropped
        body.extend_from_slice(&1_000_000u32.to_le_bytes()); // impossible ev_count
        let digest = sha256(&body);
        let mut forged = Vec::with_capacity(8 + body.len() + 32);
        forged.extend_from_slice(SLMMCR01_MAGIC);
        forged.extend_from_slice(&body);
        forged.extend_from_slice(&digest);
        let err = decode_multicore_bin(&forged).expect_err("must reject impossible length");
        assert!(err.to_string().contains("cannot fit"));
    }
}
