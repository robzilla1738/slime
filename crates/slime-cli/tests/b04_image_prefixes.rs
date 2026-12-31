//! Compare the planner's parallel reads to an independent serial digest.
#![cfg(any(unix, windows))]

#[path = "../src/test_plan/image.rs"]
mod image;

use std::fs::File;
use std::io::{self, Read};

#[test]
fn compiler_bytes_at_chunk_buffer_and_tree_boundaries() -> io::Result<()> {
    let exe = std::path::PathBuf::from(env!("CARGO_BIN_EXE_slime"));
    let f = File::open(&exe)?;
    let len = f.metadata()?.len();
    assert!(len > 524_289);
    for n in [
        2_049,
        3_071,
        3_072,
        4_096,
        4_097,
        65_537,
        262_143,
        262_144,
        262_145,
        524_287,
        524_288,
        524_289,
        len - 1,
        len,
    ] {
        let mut expected = blake3::Hasher::new();
        expected.update_reader(File::open(&exe)?.take(n))?;
        assert_eq!(
            image::parallel_prefix(&f, n)?,
            expected.finalize(),
            "bytes={n}"
        );
    }
    assert_eq!(
        image::parallel_prefix(&f, len + 1)
            .expect_err("must reject a short read")
            .kind(),
        io::ErrorKind::UnexpectedEof
    );
    Ok(())
}
