//! Positioned reads must start at offset zero even after a failed partitioned read.
#![cfg(any(unix, windows))]

#[path = "../src/test_plan/image.rs"]
mod image;

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

#[test]
fn image_fingerprint_ignores_prior_cursor_and_recovers_after_short_reads() -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let mut file = File::open(&exe)?;
    let size = file.metadata()?.len();
    assert!(size > 2 * blake3::CHUNK_LEN as u64 + 7);
    let mut serial = blake3::Hasher::new();
    serial.update_reader(File::open(&exe)?)?;
    let complete = serial.finalize();

    // Exercise a missing suffix and a short middle subtree. No partial result
    // from any other worker is usable even when its own range was complete.
    for end in [size + 1, 2 * size.next_power_of_two() + 1] {
        file.seek(SeekFrom::End(-13))?;
        assert!(image::parallel_prefix(&file, end).is_err());
        file.seek(SeekFrom::Start(17))?;
        assert_eq!(image::parallel_prefix(&file, size)?, complete);
    }

    // A nonuniform near-complete prefix must also stop at the specified byte.
    let end = size - 7;
    let mut prefix = blake3::Hasher::new();
    prefix.update_reader(File::open(&exe)?.take(end))?;
    file.seek(SeekFrom::End(0))?;
    assert_eq!(image::parallel_prefix(&file, end)?, prefix.finalize());
    Ok(())
}
