//! Strict decoder bridging native C11 `SLMMCRR1` per-core sync dumps into
//! validated, SHA-256-checksummed `SLMMCR01` [`MulticoreArchive`] values.

use crate::error::ReplayError;

use super::codec::validate_archive;
use super::trusted::TrustedSyncManifest;
use super::{
    CoreStream, CoverageState, MulticoreArchive, MulticoreHeader, RunOutcome, SyncEvent, SyncKind,
    SyncOutcome, MAX_CORES, MAX_EVENTS_PER_CORE, MAX_TOTAL_EVENTS,
};

/// Binary magic header emitted by C11 `slime_mcr_encode_raw`.
pub const SLMMCRR1_MAGIC: &[u8; 8] = b"SLMMCRR1";
/// Current `SLMMCRR1` format version.
pub const SLMMCRR1_VERSION: u16 = 1;

struct RawCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> RawCursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ReplayError> {
        let end = self.pos.checked_add(n).ok_or_else(|| ReplayError::InvalidTape {
            reason: "SLMMCRR1 cursor overflow".to_owned(),
        })?;
        if end > self.bytes.len() {
            return Err(ReplayError::InvalidTape {
                reason: format!("truncated SLMMCRR1 dump at offset {} (need {n} bytes)", self.pos),
            });
        }
        let s = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn u16(&mut self) -> Result<u16, ReplayError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, ReplayError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, ReplayError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
}

/// Decodes a C11 `SLMMCRR1` raw dump from `slime_mcr_encode_raw` into a validated
/// [`MulticoreArchive`]. Any ring overflow or out-of-range drop promotes `header.coverage`
/// to [`CoverageState::Dropped`] so replay strictly reports `Inconclusive`.
pub fn decode_native_mcr_raw(
    bytes: &[u8],
    mut header: MulticoreHeader,
    expected_outcome: RunOutcome,
) -> Result<MulticoreArchive, ReplayError> {
    let mut c = RawCursor { bytes, pos: 0 };
    if c.take(8)? != SLMMCRR1_MAGIC {
        return Err(ReplayError::InvalidTape {
            reason: "invalid SLMMCRR1 magic header".to_owned(),
        });
    }
    let version = c.u16()?;
    if version != SLMMCRR1_VERSION {
        return Err(ReplayError::InvalidTape {
            reason: format!("unsupported SLMMCRR1 version {version}"),
        });
    }
    let core_count = c.u32()? as usize;
    if core_count == 0 || core_count > MAX_CORES {
        return Err(ReplayError::InvalidTape {
            reason: format!("invalid SLMMCRR1 core_count {core_count}"),
        });
    }
    let dropped_overflow = c.u64()?;
    let remaining_for_cores = c.bytes.len().saturating_sub(c.pos);
    if core_count > remaining_for_cores / 16 {
        return Err(ReplayError::InvalidTape {
            reason: format!("SLMMCRR1 core_count {core_count} exceeds remaining bytes"),
        });
    }

    let mut core_streams = Vec::with_capacity(core_count);
    let mut total_events = 0usize;
    let mut total_dropped = dropped_overflow;
    for _ in 0..core_count {
        let core_id = c.u32()?;
        let dropped = c.u64()?;
        let count = c.u32()? as usize;
        if count > MAX_EVENTS_PER_CORE {
            return Err(ReplayError::InvalidTape {
                reason: format!("SLMMCRR1 core {core_id} count {count} exceeds MAX_EVENTS_PER_CORE"),
            });
        }
        let rem = c.bytes.len().saturating_sub(c.pos);
        if count > rem / 64 {
            return Err(ReplayError::InvalidTape {
                reason: format!("SLMMCRR1 core {core_id} count {count} exceeds remaining bytes"),
            });
        }
        total_events = total_events
            .checked_add(count)
            .filter(|&n| n <= MAX_TOTAL_EVENTS)
            .ok_or_else(|| ReplayError::InvalidTape {
                reason: "SLMMCRR1 total events exceed MAX_TOTAL_EVENTS".to_owned(),
            })?;
        total_dropped = total_dropped.saturating_add(dropped);

        let mut events = Vec::with_capacity(count);
        for _ in 0..count {
            let core_seq = c.u64()?;
            let resource_seq = c.u64()?;
            let msg_id = c.u64()?;
            let value = c.u64()?;
            let outcome_data = c.u64()?;
            let dep_seq_raw = c.u64()?;
            let dep_core_raw = c.u32()?;
            let resource_id = c.u32()?;
            let task_id = c.u32()?;
            let meta = c.u32()?;
            let trusted_sym_id = meta & 0xffff;
            let kind_raw = ((meta >> 16) & 0xff) as u8;
            let outcome_tag = ((meta >> 24) & 0x7f) as u8;
            let has_dep = (meta >> 31) != 0;
            let kind = SyncKind::from_u8(kind_raw).ok_or_else(|| ReplayError::InvalidTape {
                reason: format!("invalid SLMMCRR1 SyncKind {kind_raw}"),
            })?;
            let outcome = SyncOutcome::decode_parts(outcome_tag, outcome_data)?;
            let (dep_core, dep_seq) = if has_dep {
                (Some(dep_core_raw), Some(dep_seq_raw))
            } else {
                (None, None)
            };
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
            dropped_events: dropped,
        });
    }
    if c.pos != c.bytes.len() {
        return Err(ReplayError::InvalidTape {
            reason: format!(
                "trailing bytes in SLMMCRR1 dump ({} unread)",
                c.bytes.len() - c.pos
            ),
        });
    }
    header.recorded_cores = core_count as u32;
    if total_dropped > 0 {
        header.coverage = CoverageState::Dropped {
            dropped_events: total_dropped,
            reason: "native per-core SLMMCR01 ring overflow".to_owned(),
        };
    }
    let archive = MulticoreArchive {
        header,
        core_streams,
        trusted_symbols: Vec::new(),
        trusted_manifest: TrustedSyncManifest::default(),
        external_inputs: Vec::new(),
        expected_outcome,
    };
    validate_archive(&archive)?;
    Ok(archive)
}
