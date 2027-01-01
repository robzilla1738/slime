//! Generate fixed expected values using the workspace's locked Rust implementation.
use blake3::hazmat::HasherExt;

fn main() {
    let source: Vec<_> = (0..8241).map(|n| (n % 251) as u8).collect();
    for n in [
        0, 1, 63, 64, 65, 127, 128, 1023, 1024, 1025, 2048, 2049, 4095, 5120, 8241,
    ] {
        println!("digest {n} 0 {}", blake3::hash(&source[..n]));
    }
    for (n, chunk) in [
        (63, 7u64),
        (1024, 0),
        (1024, 1),
        (1024, 1u64 << 32),
        (2048, 0),
        (4096, 4),
    ] {
        let cv = blake3::Hasher::new()
            .set_input_offset(chunk * 1024)
            .update(&source[..n])
            .finalize_non_root();
        println!("cv {n} {chunk} {}", blake3::Hash::from(cv));
    }
}
