//! Framed binary cluster RPC protocol (`SLMCLST1`) with SHA-256 frame
//! integrity, epoch fencing (split-brain rejection), duplicate sequence guard,
//! rank bounds checks, and exact per-link byte accounting.

use crate::sha256::sha256_bytes;
use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};

pub const MAGIC: &[u8; 8] = b"SLMCLST1";
pub const WIRE_VERSION: u8 = 1;
pub const HEADER_LEN: usize = 8 + 1 + 1 + 2 + 8 + 4 + 8 + 4; // 36 bytes
pub const TRAILER_LEN: usize = 32; // SHA-256 tag
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameType {
    AssignShard = 1,
    GradFixedI128 = 2,
    Ack = 3,
    CollectivePayload = 4,
    Shutdown = 5,
    AssignMlBatch = 6,
    MlBatchResult = 7,
}

impl FrameType {
    pub fn from_u8(v: u8) -> Result<Self, WireError> {
        match v {
            1 => Ok(Self::AssignShard),
            2 => Ok(Self::GradFixedI128),
            3 => Ok(Self::Ack),
            4 => Ok(Self::CollectivePayload),
            5 => Ok(Self::Shutdown),
            6 => Ok(Self::AssignMlBatch),
            7 => Ok(Self::MlBatchResult),
            _ => Err(WireError::InvalidFrameType(v)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireError {
    Io(String),
    BadMagic,
    UnsupportedVersion(u8),
    InvalidFrameType(u8),
    FrameTooLarge(usize),
    ChecksumMismatch,
    StaleEpoch { got: u64, min: u64 },
    RankOutOfBounds { rank: u32, world: u32 },
    DuplicateSequence { epoch: u64, rank: u32, seq: u64 },
    Truncated,
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for WireError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub frame_type: FrameType,
    pub epoch: u64,
    pub rank: u32,
    pub seq: u64,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn encoded_len(&self) -> Result<usize, WireError> {
        if self.payload.len() > MAX_FRAME_BYTES {
            return Err(WireError::FrameTooLarge(self.payload.len()));
        }
        Ok(HEADER_LEN + self.payload.len() + TRAILER_LEN)
    }

    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let total = self.encoded_len()?;
        let mut buf = Vec::with_capacity(total);
        buf.extend_from_slice(MAGIC);
        buf.push(WIRE_VERSION);
        buf.push(self.frame_type as u8);
        buf.extend_from_slice(&0u16.to_le_bytes()); // reserved flags
        buf.extend_from_slice(&self.epoch.to_le_bytes());
        buf.extend_from_slice(&self.rank.to_le_bytes());
        buf.extend_from_slice(&self.seq.to_le_bytes());
        buf.extend_from_slice(&(self.payload.len() as u32).to_le_bytes());
        buf.extend_from_slice(&self.payload);
        let tag = sha256_bytes(&buf);
        buf.extend_from_slice(&tag);
        Ok(buf)
    }

    pub fn decode(raw: &[u8]) -> Result<Self, WireError> {
        if raw.len() < HEADER_LEN + TRAILER_LEN {
            return Err(WireError::Truncated);
        }
        if &raw[0..8] != MAGIC {
            return Err(WireError::BadMagic);
        }
        if raw[8] != WIRE_VERSION {
            return Err(WireError::UnsupportedVersion(raw[8]));
        }
        let frame_type = FrameType::from_u8(raw[9])?;
        if raw[10] != 0 || raw[11] != 0 {
            return Err(WireError::UnsupportedVersion(raw[8]));
        }
        let epoch = u64::from_le_bytes(raw[12..20].try_into().expect("8-byte epoch"));
        let rank = u32::from_le_bytes(raw[20..24].try_into().expect("4-byte rank"));
        let seq = u64::from_le_bytes(raw[24..32].try_into().expect("8-byte seq"));
        let payload_len =
            u32::from_le_bytes(raw[32..36].try_into().expect("4-byte payload_len")) as usize;
        if payload_len > MAX_FRAME_BYTES {
            return Err(WireError::FrameTooLarge(payload_len));
        }
        let expected = HEADER_LEN
            .checked_add(payload_len)
            .and_then(|v| v.checked_add(TRAILER_LEN))
            .ok_or(WireError::FrameTooLarge(payload_len))?;
        if raw.len() != expected {
            return Err(WireError::Truncated);
        }
        let body = &raw[..HEADER_LEN + payload_len];
        let tag_got = &raw[HEADER_LEN + payload_len..];
        let tag_exp = sha256_bytes(body);
        if tag_got != tag_exp {
            return Err(WireError::ChecksumMismatch);
        }
        Ok(Self {
            frame_type,
            epoch,
            rank,
            seq,
            payload: raw[HEADER_LEN..HEADER_LEN + payload_len].to_vec(),
        })
    }
}

/// Directed link traffic tracker and split-brain/replay fence.
#[derive(Debug, Default, Clone)]
pub struct LinkAccounting {
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub frames_tx: u64,
    pub frames_rx: u64,
    pub per_link_bytes: BTreeMap<(String, String), u64>,
    seen: HashSet<(u64, u32, u64)>,
}

impl LinkAccounting {
    pub fn record_tx(&mut self, from: &str, to: &str, bytes: usize) {
        let b = bytes as u64;
        self.bytes_tx = self.bytes_tx.saturating_add(b);
        self.frames_tx = self.frames_tx.saturating_add(1);
        let entry = self
            .per_link_bytes
            .entry((from.to_string(), to.to_string()))
            .or_insert(0);
        *entry = entry.saturating_add(b);
    }

    pub fn record_rx(&mut self, from: &str, to: &str, bytes: usize) {
        let b = bytes as u64;
        self.bytes_rx = self.bytes_rx.saturating_add(b);
        self.frames_rx = self.frames_rx.saturating_add(1);
        let entry = self
            .per_link_bytes
            .entry((from.to_string(), to.to_string()))
            .or_insert(0);
        *entry = entry.saturating_add(b);
    }

    /// Rejects stale epochs (split-brain), out-of-bounds ranks, and duplicate `(epoch, rank, seq)`.
    pub fn fence_frame(
        &mut self,
        frame: &Frame,
        min_epoch: u64,
        world_size: u32,
    ) -> Result<(), WireError> {
        if frame.epoch < min_epoch {
            return Err(WireError::StaleEpoch {
                got: frame.epoch,
                min: min_epoch,
            });
        }
        if frame.rank >= world_size {
            return Err(WireError::RankOutOfBounds {
                rank: frame.rank,
                world: world_size,
            });
        }
        if !self.seen.insert((frame.epoch, frame.rank, frame.seq)) {
            return Err(WireError::DuplicateSequence {
                epoch: frame.epoch,
                rank: frame.rank,
                seq: frame.seq,
            });
        }
        Ok(())
    }
}

pub fn write_frame<W: Write>(w: &mut W, frame: &Frame) -> Result<usize, WireError> {
    let bytes = frame.encode()?;
    w.write_all(&bytes)
        .map_err(|e| WireError::Io(e.to_string()))?;
    w.flush().map_err(|e| WireError::Io(e.to_string()))?;
    Ok(bytes.len())
}

pub fn read_frame<R: Read>(r: &mut R) -> Result<(Frame, usize), WireError> {
    let mut hdr = [0u8; HEADER_LEN];
    r.read_exact(&mut hdr).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            WireError::Truncated
        } else {
            WireError::Io(e.to_string())
        }
    })?;
    if &hdr[0..8] != MAGIC {
        return Err(WireError::BadMagic);
    }
    if hdr[8] != WIRE_VERSION {
        return Err(WireError::UnsupportedVersion(hdr[8]));
    }
    let _ = FrameType::from_u8(hdr[9])?;
    if hdr[10] != 0 || hdr[11] != 0 {
        return Err(WireError::UnsupportedVersion(hdr[8]));
    }
    let payload_len =
        u32::from_le_bytes(hdr[32..36].try_into().expect("4-byte payload_len")) as usize;
    if payload_len > MAX_FRAME_BYTES {
        return Err(WireError::FrameTooLarge(payload_len));
    }
    let mut full = Vec::with_capacity(HEADER_LEN + payload_len + TRAILER_LEN);
    full.extend_from_slice(&hdr);
    let mut rest = vec![0u8; payload_len + TRAILER_LEN];
    r.read_exact(&mut rest).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            WireError::Truncated
        } else {
            WireError::Io(e.to_string())
        }
    })?;
    full.extend_from_slice(&rest);
    let n = full.len();
    let frame = Frame::decode(&full)?;
    Ok((frame, n))
}
