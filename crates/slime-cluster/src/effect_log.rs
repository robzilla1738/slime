//! Atomic SHA-256-verified snapshots and idempotent effect commit ledger.
//! Guarantees crash recovery from the last checkpoint never repeats an effect.

use crate::sha256::sha256_bytes;
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::Path;

const SNAP_MAGIC: &[u8; 8] = b"SLMSNP01";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EffectId {
    pub step: u64,
    pub kind: String,
    pub key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectOutcome {
    Executed,
    AlreadyCommitted,
}

#[derive(Debug, Default, Clone)]
pub struct EffectLedger {
    committed: BTreeSet<EffectId>,
}

impl EffectLedger {
    pub fn contains(&self, id: &EffectId) -> bool {
        self.committed.contains(id)
    }

    pub fn len(&self) -> usize {
        self.committed.len()
    }

    pub fn is_empty(&self) -> bool {
        self.committed.is_empty()
    }

    pub fn all(&self) -> Vec<EffectId> {
        self.committed.iter().cloned().collect()
    }

    pub fn from_ids(ids: impl IntoIterator<Item = EffectId>) -> Self {
        Self {
            committed: ids.into_iter().collect(),
        }
    }

    /// Runs `op` at most once per `EffectId`. Replays return `AlreadyCommitted`.
    pub fn execute_once<F: FnOnce()>(
        &mut self,
        id: EffectId,
        op: F,
    ) -> EffectOutcome {
        if self.committed.contains(&id) {
            return EffectOutcome::AlreadyCommitted;
        }
        op();
        self.committed.insert(id);
        EffectOutcome::Executed
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckpointSnapshot {
    pub step: u64,
    pub epoch: u64,
    pub weights: Vec<f64>,
    pub adam_m: Vec<f64>,
    pub adam_v: Vec<f64>,
    pub committed_effects: Vec<EffectId>,
}

impl CheckpointSnapshot {
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        if self.weights.len() != self.adam_m.len() || self.weights.len() != self.adam_v.len() {
            return Err("E_SNAPSHOT_SHAPE: weights/m/v mismatch".to_string());
        }
        let mut buf = Vec::new();
        buf.extend_from_slice(SNAP_MAGIC);
        buf.extend_from_slice(&self.step.to_le_bytes());
        buf.extend_from_slice(&self.epoch.to_le_bytes());
        let plen_u32 = u32::try_from(self.weights.len())
            .map_err(|_| "E_SNAPSHOT_OVERFLOW: too many params".to_string())?;
        buf.extend_from_slice(&plen_u32.to_le_bytes());
        for &x in &self.weights {
            if !x.is_finite() {
                return Err("E_SNAPSHOT_NON_FINITE: weights".to_string());
            }
            buf.extend_from_slice(&x.to_le_bytes());
        }
        for &x in &self.adam_m {
            if !x.is_finite() {
                return Err("E_SNAPSHOT_NON_FINITE: adam_m".to_string());
            }
            buf.extend_from_slice(&x.to_le_bytes());
        }
        for &x in &self.adam_v {
            if !x.is_finite() {
                return Err("E_SNAPSHOT_NON_FINITE: adam_v".to_string());
            }
            buf.extend_from_slice(&x.to_le_bytes());
        }
        let elen_u32 = u32::try_from(self.committed_effects.len())
            .map_err(|_| "E_SNAPSHOT_OVERFLOW: too many effects".to_string())?;
        buf.extend_from_slice(&elen_u32.to_le_bytes());
        for ef in &self.committed_effects {
            let klen_u32 = u32::try_from(ef.kind.len())
                .map_err(|_| "E_SNAPSHOT_OVERFLOW: kind too long".to_string())?;
            let keylen_u32 = u32::try_from(ef.key.len())
                .map_err(|_| "E_SNAPSHOT_OVERFLOW: key too long".to_string())?;
            buf.extend_from_slice(&ef.step.to_le_bytes());
            buf.extend_from_slice(&klen_u32.to_le_bytes());
            buf.extend_from_slice(ef.kind.as_bytes());
            buf.extend_from_slice(&keylen_u32.to_le_bytes());
            buf.extend_from_slice(ef.key.as_bytes());
        }
        let tag = sha256_bytes(&buf);
        buf.extend_from_slice(&tag);
        Ok(buf)
    }

    pub fn decode(raw: &[u8]) -> Result<Self, String> {
        if raw.len() < 8 + 8 + 8 + 4 + 4 + 32 {
            return Err("E_CORRUPT_SNAPSHOT: truncated".to_string());
        }
        if &raw[0..8] != SNAP_MAGIC {
            return Err("E_CORRUPT_SNAPSHOT: bad magic".to_string());
        }
        let body = &raw[..raw.len() - 32];
        let tag_got = &raw[raw.len() - 32..];
        let tag_exp = sha256_bytes(body);
        if tag_got != tag_exp {
            return Err("E_CORRUPT_SNAPSHOT: sha256 mismatch".to_string());
        }
        let mut p = 8usize;
        let read_u64 = |pos: &mut usize| -> Result<u64, String> {
            let end = pos.checked_add(8).ok_or("E_CORRUPT_SNAPSHOT: overflow")?;
            if end > body.len() {
                return Err("E_CORRUPT_SNAPSHOT: truncated u64".to_string());
            }
            let v = u64::from_le_bytes(body[*pos..end].try_into().expect("8-byte u64 slice"));
            *pos = end;
            Ok(v)
        };
        let read_u32 = |pos: &mut usize| -> Result<u32, String> {
            let end = pos.checked_add(4).ok_or("E_CORRUPT_SNAPSHOT: overflow")?;
            if end > body.len() {
                return Err("E_CORRUPT_SNAPSHOT: truncated u32".to_string());
            }
            let v = u32::from_le_bytes(body[*pos..end].try_into().expect("4-byte u32 slice"));
            *pos = end;
            Ok(v)
        };
        let step = read_u64(&mut p)?;
        let epoch = read_u64(&mut p)?;
        let plen = read_u32(&mut p)? as usize;
        let read_f64_vec = |pos: &mut usize, n: usize| -> Result<Vec<f64>, String> {
            let need = n.checked_mul(8).ok_or("E_CORRUPT_SNAPSHOT: overflow")?;
            let end = pos.checked_add(need).ok_or("E_CORRUPT_SNAPSHOT: overflow")?;
            if end > body.len() {
                return Err("E_CORRUPT_SNAPSHOT: truncated vec".to_string());
            }
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                let x = f64::from_le_bytes(
                    body[*pos..*pos + 8].try_into().expect("8-byte f64 slice"),
                );
                if !x.is_finite() {
                    return Err("E_CORRUPT_SNAPSHOT: non-finite float".to_string());
                }
                v.push(x);
                *pos += 8;
            }
            Ok(v)
        };
        let weights = read_f64_vec(&mut p, plen)?;
        let adam_m = read_f64_vec(&mut p, plen)?;
        let adam_v = read_f64_vec(&mut p, plen)?;
        let elen = read_u32(&mut p)? as usize;
        // Minimum encoded size per EffectId is 16 bytes (8B step + 4B klen + 4B keylen).
        let max_effects = (body.len() - p) / 16;
        if elen > max_effects {
            return Err("E_CORRUPT_SNAPSHOT: truncated effect list".to_string());
        }
        let mut effects = Vec::with_capacity(elen);
        for _ in 0..elen {
            let estep = read_u64(&mut p)?;
            let klen = read_u32(&mut p)? as usize;
            let kend = p.checked_add(klen).ok_or("E_CORRUPT_SNAPSHOT: overflow")?;
            if kend > body.len() {
                return Err("E_CORRUPT_SNAPSHOT: truncated kind".to_string());
            }
            let kind = String::from_utf8(body[p..kend].to_vec())
                .map_err(|_| "E_CORRUPT_SNAPSHOT: bad utf8")?;
            p = kend;
            let keylen = read_u32(&mut p)? as usize;
            let keyend = p.checked_add(keylen).ok_or("E_CORRUPT_SNAPSHOT: overflow")?;
            if keyend > body.len() {
                return Err("E_CORRUPT_SNAPSHOT: truncated key".to_string());
            }
            let key = String::from_utf8(body[p..keyend].to_vec())
                .map_err(|_| "E_CORRUPT_SNAPSHOT: bad utf8")?;
            p = keyend;
            effects.push(EffectId {
                step: estep,
                kind,
                key,
            });
        }
        if p != body.len() {
            return Err("E_CORRUPT_SNAPSHOT: trailing bytes".to_string());
        }
        Ok(Self {
            step,
            epoch,
            weights,
            adam_m,
            adam_v,
            committed_effects: effects,
        })
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        let bytes = self.encode()?;
        let tmp = path.with_extension("tmp");
        {
            let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
            f.write_all(&bytes).map_err(|e| e.to_string())?;
            f.sync_all().map_err(|e| e.to_string())?;
        }
        fs::rename(&tmp, path).map_err(|e| e.to_string())
    }

    pub fn load_verified(path: &Path) -> Result<Self, String> {
        let raw = fs::read(path).map_err(|e| e.to_string())?;
        Self::decode(&raw)
    }
}
