//! Canonical identifiers and deterministic content hashes for HIR nodes.

use std::fmt;

/// Unique identifier for a top-level or nested item definition (fn, struct, enum, variant, etc.).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DefId(pub u32);

impl fmt::Display for DefId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "def#{}", self.0)
    }
}

/// Unique identifier for a local variable, parameter, or pattern binding within a module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocalId(pub u32);

impl fmt::Display for LocalId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "local#{}", self.0)
    }
}

/// Unique identifier for an HIR module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModuleId(pub u32);

/// Unique identifier for an HIR expression, pattern, or statement node (for type tables).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HirId(pub u32);

/// Deterministic 64-bit FNV-1a content hash of a definition (ignores source spans/whitespace).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DefHash(pub u64);

impl DefHash {
    /// Initial FNV-1a offset basis.
    pub const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    /// FNV-1a prime.
    pub const PRIME: u64 = 0x0100_0000_01b3;
}

/// Lightweight deterministic FNV-1a hasher used for incremental definition fingerprinting.
#[derive(Clone, Debug)]
pub struct Hasher {
    state: u64,
}

impl Default for Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Hasher {
    /// Creates a new hasher initialized with the FNV-1a offset basis.
    pub fn new() -> Self {
        Self {
            state: DefHash::OFFSET,
        }
    }

    /// Feeds raw bytes into the hash.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.state ^= u64::from(b);
            self.state = self.state.wrapping_mul(DefHash::PRIME);
        }
    }

    /// Feeds a UTF-8 string with length prefix to prevent boundary collisions.
    #[inline]
    pub fn write_str(&mut self, s: &str) {
        self.write_u64(s.len() as u64);
        self.write_bytes(s.as_bytes());
    }

    /// Feeds a 64-bit integer.
    #[inline]
    pub fn write_u64(&mut self, v: u64) {
        // Discriminants and small counts have seven zero bytes after the
        // low byte, so those steps only multiply the running state.
        if v <= u64::from(u8::MAX) {
            const EIGHT_STEPS: u64 = DefHash::PRIME.wrapping_pow(8);
            self.state = (self.state ^ v).wrapping_mul(EIGHT_STEPS);
        } else {
            self.write_bytes(&v.to_le_bytes());
        }
    }

    /// Feeds a boolean discriminant.
    #[inline]
    pub fn write_bool(&mut self, v: bool) {
        self.write_bytes(&[u8::from(v)]);
    }

    /// Finalizes and returns the [`DefHash`].
    pub fn finish(self) -> DefHash {
        DefHash(self.state)
    }
}

// Derived enum hashes include both discriminants and payloads. Normalize
// pointer-sized discriminants to the fixed-width definition hash encoding.
impl std::hash::Hasher for Hasher {
    fn finish(&self) -> u64 {
        self.state
    }

    fn write(&mut self, bytes: &[u8]) {
        self.write_bytes(bytes);
    }

    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }

    fn write_isize(&mut self, value: isize) {
        self.write_u64(value as u64);
    }

    fn write_u64(&mut self, value: u64) {
        Hasher::write_u64(self, value);
    }
}

#[cfg(test)]
mod tests {
    use super::Hasher;

    #[test]
    fn integer_fingerprints_match_the_little_endian_byte_stream() {
        let mut integers = Hasher::new();
        let mut bytes = Hasher::new();
        for value in (0u64..=256).chain([u32::MAX as u64, 1 << 63, u64::MAX]) {
            integers.write_u64(value);
            bytes.write_bytes(&value.to_le_bytes());
            assert_eq!(integers.clone().finish(), bytes.clone().finish());
        }
    }
}
