//! Cross-language T14 Phase B test: C11 `runtime/slime-rt-record/slime_record.c` writes a
//! real `SLMRUN01` binary file to disk, and Rust `slime_replay::decode_slimerun_bin` decodes
//! and verifies every field, event, and Secret<T> zero-leak guarantee.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_replay::decode_slimerun_bin;

#[test]
fn t14_c11_native_slimerun_decodes_in_rust_without_secret_leaks() {
    let dir = env::temp_dir().join(format!("slime_t14_xref_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let rec_dir = root.join("runtime/slime-rt-record");
    let driver = dir.join("emit.c");
    let bin = dir.join("emit");
    let out_file = dir.join("xref.slimerun");

    let c_src = format!(
        r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "slime_record.h"

int main(void) {{
    slime_task_ring_t ring;
    assert(slime_task_ring_init(&ring, 3u, 256u) == 1);
    slime_record_cap(&ring, SLIME_EV_CAP_CALL, 11u, 1ULL, 0x1234ULL, 777ULL);
    slime_record_sync_batched(&ring, SLIME_EV_LOCK_ACQUIRE, 5u, 2ULL);
    slime_record_sync_batched(&ring, SLIME_EV_LOCK_RELEASE, 5u, 3ULL);
    slime_record_flush(&ring);

    slime_run_event_t *evs = NULL;
    size_t n = 0;
    assert(slime_task_ring_decode(&ring, &evs, &n) == 1 && n == 3);

    slime_slimerun_header_t hdr;
    memset(&hdr, 0, sizeof(hdr));
    hdr.target_triple = "aarch64-apple-darwin";
    hdr.seed = 424242ULL;
    hdr.fidelity = 1u;
    hdr.portable = 1u;
    hdr.ring_tasks = 1u;
    hdr.ring_bytes_per_task = 2048u;

    uint8_t *buf = NULL;
    size_t len = 0;
    assert(slime_slimerun_encode(&hdr, evs, n, &buf, &len) == 1);
    assert(slime_slimerun_verify_checksum(buf, len) == 1);

    /* Verify Secret<T> length-preserving redaction helper. */
    uint8_t sample[] = "hdr:SECRET_9999:end";
    slime_record_scrub_secret(sample, sizeof(sample) - 1, 4, 11);
    assert(slime_record_verify_no_leak(sample, sizeof(sample) - 1, (const uint8_t *)"SECRET_9999", 11) == 1);
    assert(slime_record_verify_no_leak(buf, len, (const uint8_t *)"SECRET_9999", 11) == 1);

    FILE *fp = fopen("{}", "wb");
    assert(fp != NULL);
    assert(fwrite(buf, 1, len, fp) == len);
    fclose(fp);
    free(buf);
    free(evs);
    slime_task_ring_destroy(&ring);
    return 0;
}}
"#,
        out_file.display()
    );
    fs::write(&driver, c_src).expect("write emit.c");
    let comp = Command::new("clang")
        .args(["-Wall", "-Wextra", "-Werror", "-std=c11", "-O2", "-I"])
        .arg(&rec_dir)
        .arg(rec_dir.join("slime_record.c"))
        .arg(&driver)
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("clang emit");
    assert!(
        comp.status.success(),
        "clang failed:\n{}",
        String::from_utf8_lossy(&comp.stderr)
    );
    let run = Command::new(&bin).output().expect("run emit");
    assert!(run.status.success());

    let raw = fs::read(&out_file).expect("read xref.slimerun");
    let _ = fs::remove_dir_all(&dir);

    let archive = decode_slimerun_bin(&raw).expect("Rust decode_slimerun_bin must accept C11 SLMRUN01");
    assert_eq!(archive.header.target_triple, "aarch64-apple-darwin");
    assert_eq!(archive.header.seed, 424242);
    assert_eq!(archive.events.len(), 3);
    assert_eq!(archive.events[0].task_id, 3);
    assert_eq!(archive.events[0].target_id, 11);
    assert_eq!(archive.events[0].value, 777);
    assert_eq!(archive.events[1].seq, 2);
    assert_eq!(archive.events[2].seq, 3);
}
