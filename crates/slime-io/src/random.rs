//! Portable deterministic `Random.Seeded` (`SplitMix64` + `Xoshiro256**`) bit-identical
//! to `runtime/slime-rt-io/slime_io.c`, plus safe `/dev/urandom` `OsRandom`.

use std::fs::File;
use std::io::Read;

use crate::{IoError, IoErrorKind, IoResult, RandomCap};

/// Deterministic PRNG using `SplitMix64` seeding into `Xoshiro256**`.
///
/// Produces identical `u64`, `f64`, and byte streams across Rust and C11.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeededRandom {
    s: [u64; 4],
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

impl SeededRandom {
    /// Creates a deterministic PRNG seeded from `seed`.
    pub fn new(mut seed: u64) -> Self {
        let s = [
            splitmix64(&mut seed),
            splitmix64(&mut seed),
            splitmix64(&mut seed),
            splitmix64(&mut seed),
        ];
        Self { s }
    }
}

impl RandomCap for SeededRandom {
    fn next_u64(&mut self) -> u64 {
        let result = self.s[1]
            .wrapping_mul(5)
            .rotate_left(7)
            .wrapping_mul(9);
        let t = self.s[1] << 17;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(45);
        result
    }

    fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }

    fn fill_bytes(&mut self, dst: &mut [u8]) {
        let mut chunks = dst.chunks_exact_mut(8);
        for chunk in &mut chunks {
            chunk.copy_from_slice(&self.next_u64().to_le_bytes());
        }
        let rem = chunks.into_remainder();
        if !rem.is_empty() {
            let word = self.next_u64().to_le_bytes();
            rem.copy_from_slice(&word[..rem.len()]);
        }
    }
}

/// OS entropy provider backed by `/dev/urandom` (pure safe Rust, Unix).
pub struct OsRandom {
    file: File,
}

impl OsRandom {
    /// Opens `/dev/urandom` as an entropy source.
    pub fn open() -> IoResult<Self> {
        let file = File::open("/dev/urandom")
            .map_err(|e| IoError::new(IoErrorKind::Io, e.to_string()))?;
        Ok(Self { file })
    }
}

impl RandomCap for OsRandom {
    fn next_u64(&mut self) -> u64 {
        let mut buf = [0u8; 8];
        self.fill_bytes(&mut buf);
        u64::from_le_bytes(buf)
    }

    fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }

    fn fill_bytes(&mut self, dst: &mut [u8]) {
        self.file
            .read_exact(dst)
            .expect("OS /dev/urandom entropy read failed");
    }
}
