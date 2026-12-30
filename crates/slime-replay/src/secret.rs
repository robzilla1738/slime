//! `Secret<T>` redaction, drop zeroization, and automated `.slimerun` plaintext leak scanning (`T14`).

use std::fmt;
use std::hint::black_box;

/// Zeroizes sensitive storage on drop without introducing `unsafe` code.
pub trait Zeroize {
    /// Overwrites sensitive contents in place.
    fn zeroize(&mut self);
}

impl Zeroize for Vec<u8> {
    fn zeroize(&mut self) {
        let extra = self.capacity().saturating_sub(self.len());
        self.fill(0);
        if extra > 0 {
            self.extend(std::iter::repeat_n(0u8, extra));
        }
        black_box(self.as_mut_ptr());
        self.clear();
    }
}

impl Zeroize for String {
    fn zeroize(&mut self) {
        let extra = self.capacity().saturating_sub(self.len());
        self.replace_range(.., &"\0".repeat(self.len()));
        if extra > 0 {
            self.extend(std::iter::repeat_n('\0', extra));
        }
        black_box(self.as_mut_ptr());
        self.clear();
    }
}

impl<const N: usize> Zeroize for [u8; N] {
    fn zeroize(&mut self) {
        self.fill(0);
        black_box(self.as_mut_ptr());
    }
}

/// Wrapper marking sensitive values that must never appear in `Debug`/`Display`
/// output, derive non-constant-time `PartialEq`/`Eq`, or linger unzeroized on drop.
#[derive(Clone)]
pub struct Secret<T: Zeroize> {
    value: T,
}

impl<T: Zeroize> Secret<T> {
    /// Wraps `value` as redacted secret material.
    pub fn new(value: T) -> Self {
        Self { value }
    }

    /// Explicitly accesses the underlying secret value at authorized boundaries.
    pub fn expose(&self) -> &T {
        &self.value
    }

    /// Consumes the wrapper and returns the inner value, zeroing the wrapper's vacated slot.
    /// The caller assumes responsibility for zeroizing the returned value.
    pub fn into_inner(mut self) -> T
    where
        T: Default,
    {
        let out = std::mem::take(&mut self.value);
        self.value.zeroize();
        out
    }
}

impl<T: Zeroize> Drop for Secret<T> {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

impl<T: Zeroize> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

impl<T: Zeroize> fmt::Display for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Returns a length-preserving redacted placeholder buffer filled with zero bytes.
pub fn redacted_bytes(len: usize) -> Vec<u8> {
    vec![0u8; len]
}

/// Scrubs every `(offset, len)` span in `buf` in-place while preserving exact buffer length.
pub fn scrub_secret_spans(buf: &mut [u8], spans: &[(usize, usize)]) {
    for &(offset, len) in spans {
        let end = offset.saturating_add(len).min(buf.len());
        if offset < end {
            buf[offset..end].fill(0);
        }
    }
    black_box(buf.as_mut_ptr());
}

/// Scans `archive_bytes` for any non-empty secret byte substring.
/// Returns `Ok(())` when zero plaintext leaks are found, or `Err(secret_index)` on first match.
pub fn verify_no_secret_leak(archive_bytes: &[u8], secrets: &[&[u8]]) -> Result<(), usize> {
    for (idx, &needle) in secrets.iter().enumerate() {
        if needle.is_empty() {
            continue;
        }
        if archive_bytes
            .windows(needle.len())
            .any(|win| win == needle)
        {
            return Err(idx);
        }
    }
    Ok(())
}
