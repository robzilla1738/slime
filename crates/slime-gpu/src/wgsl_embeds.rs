//! On-demand decompression for gzipped embedded WGSL shader libraries.

use std::io::Read as _;

include!(concat!(env!("OUT_DIR"), "/wgsl_embeds.rs"));

/// Decompresses a gzipped embedded UTF-8 text asset (also reused by `slime-lower`).
pub fn gunzip_str(packed: &[u8]) -> String {
    let mut out = String::new();
    flate2::read::GzDecoder::new(packed)
        .read_to_string(&mut out)
        .expect("valid gzipped UTF-8 embedded asset");
    out
}
