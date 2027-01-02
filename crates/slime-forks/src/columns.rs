//! Columnar Structure-of-Arrays (SoA) layouts for the Shop, Match, and Retry
//! W03 fork domains, matching [`crate::physics::PhysicsColumns`].

use crate::domains::{MatchWorld, RetryWorld, ShopWorld};

const SHOP_U32_WORDS: usize = 22; // 11 i64/u64 fields
const MATCH_U32_WORDS: usize = 24; // 4*5 i32/u32 + input_delay + contacts + seed(u64)
const RETRY_U32_WORDS: usize = 12; // 6 u32 + seed(u64) + total_attempts(u64) + total_latency_ms(u64)

#[inline]
fn put_u64(cols: &mut [u32], field: usize, count: usize, idx: usize, v: u64) {
    cols[field * count + idx] = v as u32;
    cols[(field + 1) * count + idx] = (v >> 32) as u32;
}

#[inline]
fn get_u64(cols: &[u32], field: usize, count: usize, idx: usize) -> u64 {
    let lo = u64::from(cols[field * count + idx]);
    let hi = u64::from(cols[(field + 1) * count + idx]);
    lo | (hi << 32)
}

fn words_to_le_bytes(words: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(words.len() * 4);
    for &w in words {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

fn le_bytes_to_words(count: usize, words_per_world: usize, bytes: &[u8]) -> Option<Vec<u32>> {
    let expected = count.checked_mul(words_per_world)?.checked_mul(4)?;
    if bytes.len() != expected {
        return None;
    }
    let mut words = Vec::with_capacity(expected / 4);
    for chunk in bytes.chunks_exact(4) {
        words.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Some(words)
}

/// Columnar SoA storage for [`ShopWorld`] batches (`22 * count` `u32` words).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShopColumns {
    count: usize,
    words: Vec<u32>,
}

impl ShopColumns {
    /// Pack a slice of [`ShopWorld`] values into contiguous per-field columns.
    pub fn pack(worlds: &[ShopWorld]) -> Self {
        let count = worlds.len();
        let mut words = vec![0u32; count * SHOP_U32_WORDS];
        for (i, w) in worlds.iter().enumerate() {
            let fields = [
                w.price_cents as u64,
                w.unit_cost_cents as u64,
                w.stock as u64,
                w.base_demand as u64,
                w.elasticity_per_dollar as u64,
                w.fixed_cost_cents as u64,
                w.seed,
                w.revenue_cents as u64,
                w.profit_cents as u64,
                w.units_sold as u64,
                w.stockout_units as u64,
            ];
            for (fi, val) in fields.into_iter().enumerate() {
                put_u64(&mut words, fi * 2, count, i, val);
            }
        }
        Self { count, words }
    }

    /// Number of packed worlds.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether the batch is empty.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Unpack back to AoS [`ShopWorld`] values preserving every bit.
    pub fn unpack(&self) -> Vec<ShopWorld> {
        let n = self.count;
        (0..n)
            .map(|i| ShopWorld {
                price_cents: get_u64(&self.words, 0, n, i) as i64,
                unit_cost_cents: get_u64(&self.words, 2, n, i) as i64,
                stock: get_u64(&self.words, 4, n, i) as i64,
                base_demand: get_u64(&self.words, 6, n, i) as i64,
                elasticity_per_dollar: get_u64(&self.words, 8, n, i) as i64,
                fixed_cost_cents: get_u64(&self.words, 10, n, i) as i64,
                seed: get_u64(&self.words, 12, n, i),
                revenue_cents: get_u64(&self.words, 14, n, i) as i64,
                profit_cents: get_u64(&self.words, 16, n, i) as i64,
                units_sold: get_u64(&self.words, 18, n, i) as i64,
                stockout_units: get_u64(&self.words, 20, n, i) as i64,
            })
            .collect()
    }

    /// Encode raw little-endian bytes suitable for GPU buffer upload.
    pub fn to_le_bytes(&self) -> Vec<u8> {
        words_to_le_bytes(&self.words)
    }

    /// Decode raw little-endian bytes, rejecting any length mismatch.
    pub fn from_le_bytes(count: usize, bytes: &[u8]) -> Option<Self> {
        Some(Self {
            count,
            words: le_bytes_to_words(count, SHOP_U32_WORDS, bytes)?,
        })
    }
}

/// Columnar SoA storage for [`MatchWorld`] batches (`24 * count` `u32` words).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchColumns {
    count: usize,
    words: Vec<u32>,
}

impl MatchColumns {
    /// Pack a slice of [`MatchWorld`] values into contiguous per-field columns.
    pub fn pack(worlds: &[MatchWorld]) -> Self {
        let n = worlds.len();
        let mut words = vec![0u32; n * MATCH_U32_WORDS];
        for (i, w) in worlds.iter().enumerate() {
            for p in 0..4 {
                words[p * n + i] = w.x[p] as u32;
                words[(4 + p) * n + i] = w.z[p] as u32;
                words[(8 + p) * n + i] = w.vx[p] as u32;
                words[(12 + p) * n + i] = w.vz[p] as u32;
                words[(16 + p) * n + i] = w.score[p];
            }
            words[20 * n + i] = w.input_delay;
            words[21 * n + i] = w.contacts;
            put_u64(&mut words, 22, n, i, w.seed);
        }
        Self { count: n, words }
    }

    /// Number of packed worlds.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether the batch is empty.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Unpack back to AoS [`MatchWorld`] values preserving every bit.
    pub fn unpack(&self) -> Vec<MatchWorld> {
        let n = self.count;
        (0..n)
            .map(|i| {
                let mut w = MatchWorld::base();
                for p in 0..4 {
                    w.x[p] = self.words[p * n + i] as i32;
                    w.z[p] = self.words[(4 + p) * n + i] as i32;
                    w.vx[p] = self.words[(8 + p) * n + i] as i32;
                    w.vz[p] = self.words[(12 + p) * n + i] as i32;
                    w.score[p] = self.words[(16 + p) * n + i];
                }
                w.input_delay = self.words[20 * n + i];
                w.contacts = self.words[21 * n + i];
                w.seed = get_u64(&self.words, 22, n, i);
                w
            })
            .collect()
    }

    /// Encode raw little-endian bytes suitable for GPU buffer upload.
    pub fn to_le_bytes(&self) -> Vec<u8> {
        words_to_le_bytes(&self.words)
    }

    /// Decode raw little-endian bytes, rejecting any length mismatch.
    pub fn from_le_bytes(count: usize, bytes: &[u8]) -> Option<Self> {
        Some(Self {
            count,
            words: le_bytes_to_words(count, MATCH_U32_WORDS, bytes)?,
        })
    }
}

/// Columnar SoA storage for [`RetryWorld`] batches (`12 * count` `u32` words).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryColumns {
    count: usize,
    words: Vec<u32>,
}

impl RetryColumns {
    /// Pack a slice of [`RetryWorld`] values into contiguous per-field columns.
    pub fn pack(worlds: &[RetryWorld]) -> Self {
        let n = worlds.len();
        let mut words = vec![0u32; n * RETRY_U32_WORDS];
        for (i, w) in worlds.iter().enumerate() {
            words[i] = w.base_delay_ms;
            words[n + i] = w.max_retries;
            words[2 * n + i] = w.max_delay_ms;
            words[3 * n + i] = w.jitter_pct;
            words[4 * n + i] = w.succeeded;
            words[5 * n + i] = w.exhausted;
            put_u64(&mut words, 6, n, i, w.seed);
            put_u64(&mut words, 8, n, i, w.total_attempts);
            put_u64(&mut words, 10, n, i, w.total_latency_ms);
        }
        Self { count: n, words }
    }

    /// Number of packed worlds.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether the batch is empty.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Unpack back to AoS [`RetryWorld`] values preserving every bit.
    pub fn unpack(&self) -> Vec<RetryWorld> {
        let n = self.count;
        (0..n)
            .map(|i| RetryWorld {
                base_delay_ms: self.words[i],
                max_retries: self.words[n + i],
                max_delay_ms: self.words[2 * n + i],
                jitter_pct: self.words[3 * n + i],
                succeeded: self.words[4 * n + i],
                exhausted: self.words[5 * n + i],
                seed: get_u64(&self.words, 6, n, i),
                total_attempts: get_u64(&self.words, 8, n, i),
                total_latency_ms: get_u64(&self.words, 10, n, i),
            })
            .collect()
    }

    /// Encode raw little-endian bytes suitable for GPU buffer upload.
    pub fn to_le_bytes(&self) -> Vec<u8> {
        words_to_le_bytes(&self.words)
    }

    /// Decode raw little-endian bytes, rejecting any length mismatch.
    pub fn from_le_bytes(count: usize, bytes: &[u8]) -> Option<Self> {
        Some(Self {
            count,
            words: le_bytes_to_words(count, RETRY_U32_WORDS, bytes)?,
        })
    }
}
