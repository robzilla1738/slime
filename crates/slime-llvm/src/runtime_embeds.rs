//! On-demand decompression for gzipped runtime and freestanding math assets.

use std::io::Read as _;

pub mod blobs {
    include!(concat!(env!("OUT_DIR"), "/llvm_embeds.rs"));
}

pub fn gunzip_bytes(packed: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(packed)
        .read_to_end(&mut out)
        .expect("valid gzipped embedded asset");
    out
}

pub fn gunzip_str(packed: &[u8]) -> String {
    String::from_utf8(gunzip_bytes(packed)).expect("valid UTF-8 embedded asset")
}
