//! `Secret<T>` redaction and automated `.slimerun` plaintext leak scanning (`T14`).

use std::fmt;

/// Wrapper marking sensitive values that must never appear in `Debug`/`Display`
/// output or plaintext inside `.slimerun` archives and snapshots.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret<T> {
    value: T,
}

impl<T> Secret<T> {
    /// Wraps `value` as redacted secret material.
    pub fn new(value: T) -> Self {
        Self { value }
    }

    /// Explicitly accesses the underlying secret value at authorized boundaries.
    pub fn expose(&self) -> &T {
        &self.value
    }

    /// Consumes the wrapper and returns the inner value.
    pub fn into_inner(self) -> T {
        self.value
    }
}

impl<T> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

impl<T> fmt::Display for Secret<T> {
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
