//! Separate trust policy and direct fast-path slot for native plugins.
//!
//! Native plugins execute outside the VM sandbox and cannot be constrained by
//! VM fuel or capability checks. They are therefore rejected by default and
//! only accepted under [`NativeTrustMode::ExplicitlyTrusted`] after hashing the
//! actual artifact bytes against the declared SHA-256 digest.

use super::EmbedError;

/// Separate trust model governing native (unsandboxed) plugins.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum NativeTrustMode {
    /// Default policy: native plugins are strictly refused.
    #[default]
    SandboxOnly,
    /// Explicitly declared trust grant bound to an exact 64-hex SHA-256 digest.
    ExplicitlyTrusted {
        /// Human-readable trust boundary identifier (must be non-empty).
        trust_label: String,
        /// Expected 64-character hex SHA-256 digest of the native plugin artifact.
        expected_sha256_hex: String,
        /// Whether recorded native calls may proceed with boundary taint enabled.
        allow_boundary_taint: bool,
    },
}

/// Execution domain and trust classification for a loaded plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginKind {
    /// Sandboxed Slime MIR guest executed by `slime-vm`.
    SandboxedVm,
    /// Sandboxed WebAssembly plugin identified by its artifact digest.
    SandboxedWasm { sha256_hex: String },
    /// Unsandboxed native plugin governed by a separate [`NativeTrustMode`].
    Native {
        trust: NativeTrustMode,
        sha256_hex: String,
    },
}

/// Validates that `digest` is a 64-character ASCII hexadecimal SHA-256 string.
pub fn validate_sha256_hex(digest: &str) -> Result<(), EmbedError> {
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(EmbedError::NativeTrustDenied {
            reason: format!("expected 64-hex SHA-256 digest, got `{digest}`"),
        });
    }
    Ok(())
}

/// Verified direct native plugin handle.
///
/// The trust check and FIPS 180-4 SHA-256 verification over the artifact bytes
/// occur once at registration time so [`NativePluginSlot::call_fast`]
/// dispatches through a single direct function pointer with zero locks,
/// allocations, or formatting on the hot path.
#[derive(Clone, Debug)]
pub struct NativePluginSlot {
    pub(crate) name: String,
    pub(crate) trust_label: String,
    pub(crate) sha256_hex: String,
    pub(crate) func: fn(i64) -> i64,
}

impl NativePluginSlot {
    /// Hashes `artifact_bytes` with SHA-256 and verifies `trust` before
    /// producing a callable slot.
    pub fn verify_and_new(
        name: impl Into<String>,
        func: fn(i64) -> i64,
        artifact_bytes: &[u8],
        trust: &NativeTrustMode,
    ) -> Result<Self, EmbedError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(EmbedError::InvalidPlugin {
                reason: "native plugin name must be non-empty".into(),
            });
        }
        match trust {
            NativeTrustMode::SandboxOnly => Err(EmbedError::NativeTrustDenied {
                reason: format!("native plugin `{name}` refused under SandboxOnly policy"),
            }),
            NativeTrustMode::ExplicitlyTrusted {
                trust_label,
                expected_sha256_hex,
                allow_boundary_taint,
            } => {
                if trust_label.trim().is_empty() {
                    return Err(EmbedError::NativeTrustDenied {
                        reason: format!("native plugin `{name}` missing trust_label"),
                    });
                }
                validate_sha256_hex(expected_sha256_hex)?;
                let actual_sha256 = Self::digest_bytes(artifact_bytes);
                if !expected_sha256_hex.eq_ignore_ascii_case(&actual_sha256) {
                    return Err(EmbedError::NativeTrustDenied {
                        reason: format!(
                            "native plugin `{name}` SHA-256 mismatch (expected {expected_sha256_hex}, got {actual_sha256})"
                        ),
                    });
                }
                if !*allow_boundary_taint {
                    return Err(EmbedError::NativeTrustDenied {
                        reason: format!(
                            "native plugin `{name}` requires allow_boundary_taint=true"
                        ),
                    });
                }
                Ok(Self {
                    name,
                    trust_label: trust_label.clone(),
                    sha256_hex: actual_sha256,
                    func,
                })
            }
        }
    }

    /// Computes SHA-256 for raw plugin bytes using `slime-gpu`'s FIPS 180-4 implementation.
    pub fn digest_bytes(bytes: &[u8]) -> String {
        slime_gpu::hash::sha256_hex(bytes)
    }

    /// Plugin name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Declared trust boundary label.
    pub fn trust_label(&self) -> &str {
        &self.trust_label
    }

    /// Verified lowercase SHA-256 digest computed from the artifact bytes.
    pub fn sha256_hex(&self) -> &str {
        &self.sha256_hex
    }

    /// Direct unsandboxed hot-path call after registration-time verification.
    #[inline(always)]
    pub fn call_fast(&self, arg: i64) -> i64 {
        (self.func)(arg)
    }
}
