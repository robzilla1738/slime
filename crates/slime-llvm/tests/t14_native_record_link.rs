//! T14 Phase B: verify default native `--release` links zero flight-recorder/checkpoint symbols,
//! `packages/order_policy` `--target web --lib --release` remains `734 B`, and
//! `compile_native_with_record(..., true)` compiles, links, writes a valid `SLMRUN01` file,
//! scrubs `Secret<T>` bytes, and executes CoW checkpoint provenance.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_llvm::driver::compile_native_with_record;
use slime_llvm::{compile_native, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::types::BuildProfile;

fn c_string_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn temp_dir(label: &str) -> PathBuf {
    let d = env::temp_dir().join(format!(
        "slime_t14b_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |t| t.as_nanos())
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

struct CleanDir(PathBuf);
impl Drop for CleanDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const TINY_IR: &str = r#"
define i32 @slime_add(i32 %a, i32 %b) {
entry:
  %r = add i32 %a, %b
  ret i32 %r
}
"#;

#[test]
fn t14_default_release_links_zero_record_or_checkpoint_symbols() {
    let dir = CleanDir(temp_dir("zero_sym"));
    let bin = dir.0.join("release_clean");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        profile: BuildProfile::Release,
        ..CodegenOptions::default()
    };
    let harness = r#"
#include <stdio.h>
extern int slime_add(int a, int b);
int main(void) { return slime_add(20, 22) == 42 ? 0 : 1; }
"#;
    let art = compile_native(TINY_IR, &bin, &opts, Some(harness)).expect("compile default release");
    assert!(art.bytes > 0);
    let run = Command::new(&bin).output().expect("run release_clean");
    assert!(run.status.success());

    let nm = Command::new("nm").arg(&bin).output().expect("nm");
    assert!(nm.status.success());
    let syms = String::from_utf8_lossy(&nm.stdout);
    for forbidden in ["slime_record_", "slime_slimerun_", "slime_ckpt_"] {
        assert!(
            !syms.contains(forbidden),
            "default --release binary must contain zero `{forbidden}` symbols"
        );
    }

    // Verify order_policy.wasm stays 734 B raw using an isolated staged copy.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let slime_bin = std::env::var_os("SLIME_BIN").map(PathBuf::from)
        .unwrap_or_else(|| root.join("target/release").join(format!("slime{}", std::env::consts::EXE_SUFFIX)));
    if slime_bin.exists() {
        let pkg = dir.0.join("order_policy");
        fs::create_dir_all(pkg.join("src")).expect("mkdir pkg");
        fs::copy(root.join("packages/order_policy/slime.toml"), pkg.join("slime.toml"))
            .expect("cp toml");
        fs::copy(
            root.join("packages/order_policy/src/lib.slime"),
            pkg.join("src/lib.slime"),
        )
        .expect("cp lib");
        let out_dir = dir.0.join("wasm_out");
        let build = Command::new(slime_bin)
            .args(["build"])
            .arg(&pkg)
            .args(["--target", "web", "--lib", "--release", "--out"])
            .arg(&out_dir)
            .output()
            .expect("build order_policy wasm");
        assert!(
            build.status.success(),
            "order_policy build failed:\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let wasm_bytes = fs::read(out_dir.join("order_policy.wasm"))
            .or_else(|_| fs::read(out_dir.join("module.wasm")))
            .expect("read wasm");
        assert_eq!(wasm_bytes.len(), 734, "order_policy.wasm grew from 734 B");
    }
}

#[test]
fn t14_record_enabled_links_and_writes_clean_slimerun_and_checkpoint() {
    let dir = CleanDir(temp_dir("with_rec"));
    let bin = dir.0.join("recorded_bin");
    let run_file = dir.0.join("native.slimerun");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        ..CodegenOptions::default()
    };
    let harness = format!(
        r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "slime_record.h"
#include "slime_checkpoint.h"

extern int slime_add(int a, int b);

int main(void) {{
    assert(slime_add(19, 23) == 42);

    const uint8_t secret[] = "TOP_SECRET_TOK";
    const size_t secret_len = sizeof(secret) - 1;
    uint8_t secret_field[16];
    memcpy(secret_field, "TOP_SECRET_TOK__", 16);
    uint64_t leak_arg = 0, leak_val = 0;
    memcpy(&leak_arg, secret_field, 8);
    memcpy(&leak_val, secret_field + 8, 8);

    /* Negative control: unscrubbed secret encoded into SLMRUN01 MUST be caught. */
    slime_task_ring_t leak_ring;
    assert(slime_task_ring_init(&leak_ring, 7u, 256u) == 1);
    slime_record_cap(&leak_ring, SLIME_EV_CAP_CALL, 1u, 1ULL, leak_arg, leak_val);
    slime_record_flush(&leak_ring);
    slime_run_event_t *leak_evs = NULL;
    size_t leak_count = 0;
    assert(slime_task_ring_decode(&leak_ring, &leak_evs, &leak_count) == 1 && leak_count == 1);

    slime_slimerun_header_t hdr;
    memset(&hdr, 0, sizeof(hdr));
    hdr.target_triple = "native-t14b";
    hdr.seed = 99ULL;
    hdr.fidelity = 1u;
    hdr.portable = 1u;
    hdr.ring_tasks = 1u;
    hdr.ring_bytes_per_task = 2048u;

    uint8_t *leak_buf = NULL;
    size_t leak_len = 0;
    assert(slime_slimerun_encode(&hdr, leak_evs, leak_count, &leak_buf, &leak_len) == 1);
    assert(slime_slimerun_verify_checksum(leak_buf, leak_len) == 1);
    assert(slime_record_verify_no_leak(leak_buf, leak_len, secret, secret_len) == 0);
    free(leak_buf);
    free(leak_evs);
    slime_task_ring_destroy(&leak_ring);

    /* Scrub the Secret<T> bytes in-place, preserving length and trailing "__" marker. */
    slime_record_scrub_secret(secret_field, sizeof(secret_field), 0, secret_len);
    uint64_t clean_arg = 0, clean_val = 0;
    memcpy(&clean_arg, secret_field, 8);
    memcpy(&clean_val, secret_field + 8, 8);
    assert(clean_arg == 0ULL);

    slime_task_ring_t ring;
    assert(slime_task_ring_init(&ring, 7u, 256u) == 1);
    slime_record_cap(&ring, SLIME_EV_CAP_CALL, 1u, 1ULL, clean_arg, clean_val);
    slime_record_sync_batched(&ring, SLIME_EV_CHAN_SEND, 2u, 2ULL);
    slime_record_flush(&ring);

    slime_run_event_t *evs = NULL;
    size_t count = 0;
    assert(slime_task_ring_decode(&ring, &evs, &count) == 1 && count == 2);

    uint8_t *buf = NULL;
    size_t len = 0;
    assert(slime_slimerun_encode(&hdr, evs, count, &buf, &len) == 1);
    assert(slime_slimerun_verify_checksum(buf, len) == 1);
    assert(slime_record_verify_no_leak(buf, len, secret, secret_len) == 1);

    FILE *fp = fopen("{}", "wb");
    assert(fp != NULL);
    assert(fwrite(buf, 1, len, fp) == len);
    fclose(fp);
    free(buf);
    free(evs);
    slime_task_ring_destroy(&ring);

    /* Verify CoW checkpoint runtime linked cleanly and finds last-write. */
    slime_ckpt_ring_t *ckpt = slime_ckpt_ring_create(16384u, 4u);
    assert(ckpt != NULL);
    uint32_t v1 = 111u, v2 = 999u;
    slime_ckpt_loc_t loc1 = {{ "a.slime", 10u, 5u, "init" }};
    slime_ckpt_loc_t loc2 = {{ "b.slime", 24u, 9u, "corrupt" }};
    assert(slime_ckpt_write(ckpt, 1ULL, 1u, 4096u, &v1, sizeof(v1), loc1));
    assert(slime_ckpt_snapshot(ckpt, 1ULL));
    assert(slime_ckpt_write(ckpt, 2ULL, 2u, 4096u, &v2, sizeof(v2), loc2));
    slime_ckpt_provenance_t prov;
    assert(slime_ckpt_find_last_write(ckpt, 4096u, 4u, 2ULL, &prov));
    assert(prov.found && prov.step == 2ULL && prov.task_id == 2u && prov.loc.line == 24u);
    uint32_t got_prev = 0, got_new = 0;
    memcpy(&got_prev, prov.prev_bytes, 4);
    memcpy(&got_new, prov.new_bytes, 4);
    assert(got_prev == 111u && got_new == 999u);
    slime_ckpt_ring_destroy(ckpt);
    printf("T14_NATIVE_RECORD_AND_CKPT_OK\n");
    return 0;
}}
"#,
        c_string_path(&run_file)
    );
    compile_native_with_record(TINY_IR, &bin, &opts, Some(&harness), true)
        .expect("compile record_enabled");

    #[cfg(not(target_os = "windows"))]
    {
        let nm = Command::new("nm").arg(&bin).output().expect("nm");
        let syms = String::from_utf8_lossy(&nm.stdout);
        assert!(syms.contains("slime_record_cap"));
        assert!(syms.contains("slime_ckpt_snapshot"));
    }
    #[cfg(target_os = "windows")]
    {
        // Win64 PE images carry no COFF symbol table, so nm on the executable
        // reports no symbols. Verify the runtime sources linked into the image
        // define these symbols with the same clang; the run below exercises the
        // linked definitions in the resulting executable.
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        for (label, rt_dir, file, symbols) in [
            (
                "record",
                "runtime/slime-rt-record",
                "slime_record.c",
                &["slime_record_cap"][..],
            ),
            (
                "checkpoint",
                "runtime/slime-rt-checkpoint",
                "slime_checkpoint.c",
                &["slime_ckpt_snapshot"][..],
            ),
        ] {
            let obj = dir.0.join(format!("{label}.obj"));
            let out = Command::new("clang")
                .args(["-O2", "-c", "-I"])
                .arg(root.join(rt_dir))
                .arg(root.join(rt_dir).join(file))
                .arg("-o")
                .arg(&obj)
                .output()
                .expect("clang runtime object");
            assert!(
                out.status.success(),
                "{label} clang object failed:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let nm = Command::new("llvm-nm").arg(&obj).output().expect("llvm-nm runtime object");
            assert!(nm.status.success(), "llvm-nm {label} failed");
            let syms = String::from_utf8_lossy(&nm.stdout);
            for symbol in symbols {
                assert!(syms.contains(symbol), "{label} object missing `{symbol}`:\n{syms}");
            }
        }
    }

    let run = Command::new(&bin).output().expect("run recorded_bin");
    assert!(
        run.status.success(),
        "recorded_bin failed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let data = fs::read(&run_file).expect("read native.slimerun");
    assert!(data.starts_with(b"SLMRUN01"));
    assert!(!data.windows(14).any(|w| w == b"TOP_SECRET_TOK"));
    assert!(data.windows(2).any(|w| w == b"__"));
}
