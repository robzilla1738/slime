//! Cross-language T14 Phase B test: C11 `runtime/slime-rt-record/slime_record.c` writes a
//! real `SLMRUN01` binary file to disk, and Rust `slime_replay::decode_slimerun_bin` decodes
//! and verifies every field, event, and Secret<T> zero-leak guarantee.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_replay::decode_slimerun_bin;

fn c_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out
}

struct CleanDir(PathBuf);
impl Drop for CleanDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn t14_c11_native_slimerun_decodes_in_rust_without_secret_leaks() {
    let dir = CleanDir(env::temp_dir().join(format!("slime_t14_xref_{}", std::process::id())));
    let _ = fs::remove_dir_all(&dir.0);
    fs::create_dir_all(&dir.0).expect("mkdir");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let rec_dir = root.join("runtime/slime-rt-record");
    let driver = dir.0.join("emit.c");
    let bin = dir.0.join(if cfg!(windows) { "emit.exe" } else { "emit" });
    let out_file = dir.0.join("xref.slimerun");

    let c_src = format!(
        r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "slime_record.h"

int main(void) {{
    const uint8_t secret[] = "SECRET_9999";
    const size_t secret_len = sizeof(secret) - 1;
    uint8_t field[16];
    memcpy(field, "SECRET_9999_TAIL", 16);
    uint64_t leak_arg = 0, leak_val = 0;
    memcpy(&leak_arg, field, 8);
    memcpy(&leak_val, field + 8, 8);

    slime_slimerun_header_t hdr;
    memset(&hdr, 0, sizeof(hdr));
    hdr.target_triple = "aarch64-apple-darwin";
    hdr.seed = 424242ULL;
    hdr.fidelity = 1u;
    hdr.portable = 1u;
    hdr.ring_tasks = 1u;
    hdr.ring_bytes_per_task = 2048u;

    /* Negative control: unscrubbed field encoded into SLMRUN01 MUST be flagged. */
    slime_task_ring_t leak_ring;
    assert(slime_task_ring_init(&leak_ring, 3u, 256u) == 1);
    slime_record_cap(&leak_ring, SLIME_EV_CAP_CALL, 11u, 1ULL, leak_arg, leak_val);
    slime_record_flush(&leak_ring);
    slime_run_event_t *leak_evs = NULL;
    size_t leak_n = 0;
    assert(slime_task_ring_decode(&leak_ring, &leak_evs, &leak_n) == 1 && leak_n == 1);
    uint8_t *leak_buf = NULL;
    size_t leak_len = 0;
    assert(slime_slimerun_encode(&hdr, leak_evs, leak_n, &leak_buf, &leak_len) == 1);
    assert(slime_slimerun_verify_checksum(leak_buf, leak_len) == 1);
    assert(slime_record_verify_no_leak(leak_buf, leak_len, secret, secret_len) == 0);
    free(leak_buf);
    free(leak_evs);
    slime_task_ring_destroy(&leak_ring);

    /* Scrub Secret<T> bytes [0..11] in-place, leaving "_TAIL" intact in [11..16]. */
    slime_record_scrub_secret(field, sizeof(field), 0, secret_len);
    uint64_t clean_arg = 0, clean_val = 0;
    memcpy(&clean_arg, field, 8);
    memcpy(&clean_val, field + 8, 8);

    slime_task_ring_t ring;
    assert(slime_task_ring_init(&ring, 3u, 256u) == 1);
    slime_record_cap(&ring, SLIME_EV_CAP_CALL, 11u, 1ULL, clean_arg, clean_val);
    slime_record_sync_batched(&ring, SLIME_EV_LOCK_ACQUIRE, 5u, 2ULL);
    slime_record_sync_batched(&ring, SLIME_EV_LOCK_RELEASE, 5u, 3ULL);
    slime_record_flush(&ring);

    slime_run_event_t *evs = NULL;
    size_t n = 0;
    assert(slime_task_ring_decode(&ring, &evs, &n) == 1 && n == 3);

    uint8_t *buf = NULL;
    size_t len = 0;
    assert(slime_slimerun_encode(&hdr, evs, n, &buf, &len) == 1);
    assert(slime_slimerun_verify_checksum(buf, len) == 1);
    assert(slime_record_verify_no_leak(buf, len, secret, secret_len) == 1);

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
        c_string(&out_file.to_string_lossy())
    );
    fs::write(&driver, c_src).expect("write emit.c");
    let mut comp_cmd = Command::new("clang");
    comp_cmd
        .args(["-Wall", "-Wextra", "-Werror", "-std=c11", "-O2", "-I"])
        .arg(&rec_dir);
    if cfg!(windows) {
        comp_cmd.arg("-D_CRT_SECURE_NO_WARNINGS");
    }
    let comp = comp_cmd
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
    assert!(!raw.windows(11).any(|w| w == b"SECRET_9999"));

    let archive = decode_slimerun_bin(&raw).expect("Rust decode_slimerun_bin must accept C11 SLMRUN01");
    assert_eq!(archive.header.target_triple, "aarch64-apple-darwin");
    assert_eq!(archive.header.seed, 424242);
    assert_eq!(archive.events.len(), 3);
    assert_eq!(archive.events[0].task_id, 3);
    assert_eq!(archive.events[0].target_id, 11);
    assert_eq!(archive.events[0].arg_hash, 0);
    let val_bytes = archive.events[0].value.to_le_bytes();
    assert_eq!(&val_bytes[..3], &[0, 0, 0]);
    assert_eq!(&val_bytes[3..8], b"_TAIL");
    assert_eq!(archive.events[1].seq, 2);
    assert_eq!(archive.events[2].seq, 3);
}
