//! Cross-language W01 proof: C11 `slime_tasks.c` + `slime_record.c` log real
//! multi-worker lock, channel, task-spawn, cancel, and trap events into lock-free
//! per-core `SLMMCR01` rings; Rust decodes, validates, SHA-256-signs `SLMMCR01`,
//! and replays identically on 1, 4, and 64 cores.

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_replay::multicore::{
    decode_multicore_bin, decode_native_mcr_raw, encode_multicore_bin, CoverageState,
    MulticoreHeader, ReplayScheduler, ReplayVerdict, RunOutcome, SyncKind, SLMMCR01_VERSION,
    SLMMCRR1_MAGIC, SLMMCRR1_VERSION,
};
use slime_replay::slimerun::ReplayFidelity;

struct CleanDir(PathBuf);
impl Drop for CleanDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn c_bridge() -> &'static str {
    r#"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include "slime_record.h"

void *w01_mcr_new(uint32_t core_count, size_t cap_per_core) {
    slime_mcr_t *m = (slime_mcr_t *)calloc(1, sizeof(slime_mcr_t));
    if (!m || slime_mcr_init(m, core_count, cap_per_core) != 1) {
        free(m);
        return NULL;
    }
    return m;
}
void w01_mcr_record_fields(void *m, uint32_t core_id, uint64_t resource_seq, uint32_t task_id,
    uint32_t resource_id, uint8_t kind, uint8_t outcome_tag, uint64_t outcome_data,
    uint64_t msg_id, uint64_t value, int has_dep, uint32_t dep_core, uint64_t dep_seq,
    uint64_t *out_core_seq) {
    slime_mcr_record((slime_mcr_t *)m, core_id, resource_seq, task_id, resource_id, kind,
        outcome_tag, outcome_data, msg_id, value, has_dep, dep_core, dep_seq, 0u, out_core_seq);
}
int w01_mcr_encode(const void *m, uint8_t **out_buf, size_t *out_len) {
    return slime_mcr_encode_raw((const slime_mcr_t *)m, out_buf, out_len);
}
void w01_mcr_free(void *m) {
    if (!m) return;
    slime_mcr_destroy((slime_mcr_t *)m);
    free(m);
}
"#
}

fn c_driver() -> &'static str {
    r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include "slime_tasks.h"

extern void *w01_mcr_new(uint32_t core_count, size_t cap_per_core);
extern void w01_mcr_record_fields(void *m, uint32_t core_id, uint64_t resource_seq,
    uint32_t task_id, uint32_t resource_id, uint8_t kind, uint8_t outcome_tag,
    uint64_t outcome_data, uint64_t msg_id, uint64_t value, int has_dep, uint32_t dep_core,
    uint64_t dep_seq, uint64_t *out_core_seq);
extern int w01_mcr_encode(const void *m, uint8_t **out_buf, size_t *out_len);
extern void w01_mcr_free(void *m);

static void w01_mcr_sink(const slime_mcr_event_t *ev, uint64_t *out_core_seq, void *ctx) {
    w01_mcr_record_fields(ctx, ev->core_id, ev->resource_seq, ev->task_id, ev->resource_id,
        ev->kind, ev->outcome_tag, ev->outcome_data, ev->msg_id, ev->value, ev->has_dep,
        ev->dep_core, ev->dep_seq, out_core_seq);
}

typedef struct {
    slime_lock_t *lock;
    slime_chan_t *buf_ch;
    slime_chan_t *rdv_ch;
    int worker_kind; /* 0 = lock+buf send, 1 = lock+buf recv, 2 = rdv send, 3 = rdv recv, 4 = trap */
    int iters;
} task_arg_t;

static void on_trap_cancel(slime_task_frame_t *frame, uint32_t slot, void *ctx) {
    (void)frame; (void)slot; (void)ctx;
}

static slime_task_poll_t run_task(slime_task_frame_t *frame, void *ctx) {
    task_arg_t *a = (task_arg_t *)ctx;
    if (a->worker_kind == 4) {
        assert(slime_frame_register_on_cancel(frame, 7u, "trap_slot", on_trap_cancel, NULL));
        frame->trap_msg = "intentional_w01_trap";
        return SLIME_POLL_TRAPPED;
    }
    for (int i = 0; i < a->iters; i++) {
        if (a->worker_kind == 0) {
            slime_task_id_t owner = slime_lock_acquire_blocking(a->lock);
            assert(owner != 0u);
            assert(slime_lock_release(a->lock, owner));
            uint64_t v = (uint64_t)(i + 1);
            assert(slime_chan_send_wait_blocking(a->buf_ch, &v, UINT64_MAX, NULL) == 1);
        } else if (a->worker_kind == 1) {
            slime_task_id_t owner = slime_lock_acquire_blocking(a->lock);
            assert(owner != 0u);
            assert(slime_lock_release(a->lock, owner));
            uint64_t v = 0u;
            assert(slime_chan_recv_wait_blocking(a->buf_ch, UINT64_MAX, &v) == 1);
        } else if (a->worker_kind == 2) {
            uint64_t v = (uint64_t)(100 + i);
            assert(slime_chan_send_wait_blocking(a->rdv_ch, &v, UINT64_MAX, NULL) == 1);
        } else if (a->worker_kind == 3) {
            uint64_t v = 0u;
            assert(slime_chan_recv_wait_blocking(a->rdv_ch, UINT64_MAX, &v) == 1);
        }
    }
    return SLIME_POLL_COMPLETED;
}

static void write_file(const char *path, const uint8_t *buf, size_t len) {
    FILE *fp = fopen(path, "wb");
    assert(fp != NULL);
    assert(fwrite(buf, 1, len, fp) == len);
    assert(fclose(fp) == 0);
}

int main(int argc, char **argv) {
    assert(argc == 3);
    const uint32_t workers = 4u;
    const uint32_t slots = workers + 1u;

    /* Complete recording across 4 worker threads. */
    void *mcr = w01_mcr_new(slots, 4096u);
    assert(mcr != NULL);
    slime_task_pool_t *pool = slime_task_pool_create(workers, NULL, NULL);
    assert(pool != NULL);
    assert(slime_task_pool_set_mcr(pool, w01_mcr_sink, mcr));

    slime_lock_t *lock = slime_lock_create(pool, "w01_lock");
    /* Negative control: attaching after sync object creation must fail closed. */
    assert(!slime_task_pool_set_mcr(pool, w01_mcr_sink, mcr));

    slime_chan_t *buf_ch = slime_chan_create(pool, 4u, sizeof(uint64_t), "w01_buf");
    slime_chan_t *rdv_ch = slime_chan_create_rendezvous(pool, sizeof(uint64_t), "w01_rdv");
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    assert(lock && buf_ch && rdv_ch && scope);

    task_arg_t args[4] = {
        { lock, buf_ch, rdv_ch, 0, 16 },
        { lock, buf_ch, rdv_ch, 1, 16 },
        { lock, buf_ch, rdv_ch, 2, 8 },
        { lock, buf_ch, rdv_ch, 3, 8 },
    };
    for (int i = 0; i < 4; i++) {
        assert(slime_task_scope_spawn_fiber(scope, 0u, "w01_worker", run_task, &args[i]) != 0u);
    }
    slime_task_id_t trap_task = 0u;
    const char *trap_msg = NULL;
    assert(slime_task_scope_join_all(scope, &trap_task, &trap_msg, NULL) == SLIME_SCOPE_OK);
    slime_chan_close(buf_ch, 0u);
    slime_chan_close(rdv_ch, 0u);
    slime_task_scope_destroy(scope);

    /* Separate scope so trap + on_cancel run without cancelling the main batch. */
    slime_task_scope_t *tscope = slime_task_scope_create(pool);
    task_arg_t targ = { lock, buf_ch, rdv_ch, 4, 0 };
    assert(slime_task_scope_spawn_fiber(tscope, 0u, "w01_trap", run_task, &targ) != 0u);
    assert(slime_task_scope_join_all(tscope, &trap_task, &trap_msg, NULL) == SLIME_SCOPE_TRAPPED);
    assert(trap_task != 0u && trap_msg != NULL);
    slime_task_scope_destroy(tscope);

    slime_chan_destroy(rdv_ch);
    slime_chan_destroy(buf_ch);
    slime_lock_destroy(lock);
    slime_task_pool_destroy(pool);

    uint8_t *raw = NULL;
    size_t raw_len = 0u;
    assert(w01_mcr_encode(mcr, &raw, &raw_len) == 1);
    write_file(argv[1], raw, raw_len);
    free(raw);
    w01_mcr_free(mcr);

    /* Overflow negative control: cap_per_core=2 must record dropped > 0. */
    void *omcr = w01_mcr_new(2u, 2u);
    assert(omcr != NULL);
    slime_task_pool_t *opool = slime_task_pool_create(0u, NULL, NULL);
    assert(opool && slime_task_pool_set_mcr(opool, w01_mcr_sink, omcr));
    slime_lock_t *olock = slime_lock_create(opool, "ovf");
    for (int i = 0; i < 6; i++) {
        slime_task_id_t o = slime_lock_acquire_blocking(olock);
        assert(o != 0u);
        assert(slime_lock_release(olock, o));
    }
    slime_lock_destroy(olock);
    slime_task_pool_destroy(opool);
    uint8_t *oraw = NULL;
    size_t oraw_len = 0u;
    assert(w01_mcr_encode(omcr, &oraw, &oraw_len) == 1);
    write_file(argv[2], oraw, oraw_len);
    free(oraw);
    w01_mcr_free(omcr);
    return 0;
}
"#
}

fn make_header(coverage: CoverageState) -> MulticoreHeader {
    MulticoreHeader {
        version: SLMMCR01_VERSION,
        build_sha256: [0x11; 32],
        iface_sha256: [0x22; 32],
        target_triple: "x86_64-unknown-linux-gnu".to_owned(),
        seed: 7,
        recorded_cores: 1,
        fidelity: ReplayFidelity::Exact,
        coverage,
    }
}

#[test]
fn native_c11_slmmcr01_records_and_replays_on_1_4_64_cores() {
    let dir = CleanDir(env::temp_dir().join(format!("slime_w01_native_{}", std::process::id())));
    let _ = fs::remove_dir_all(&dir.0);
    fs::create_dir_all(&dir.0).expect("mkdir");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let rec_dir = root.join("runtime/slime-rt-record");
    let tasks_dir = root.join("runtime/slime-rt-tasks");
    let bridge = dir.0.join("w01_bridge.c");
    let drv = dir.0.join("w01_drv.c");
    let bin = dir.0.join(if cfg!(windows) { "w01_drv.exe" } else { "w01_drv" });
    let complete_path = dir.0.join("complete.slmmcrr");
    let overflow_path = dir.0.join("overflow.slmmcrr");

    fs::write(&bridge, c_bridge()).expect("write bridge");
    fs::write(&drv, c_driver()).expect("write driver");
    let mut cc = Command::new("clang");
    cc.args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-pthread"]);
    if cfg!(windows) {
        cc.arg("-D_CRT_SECURE_NO_WARNINGS");
    }
    cc.arg("-I")
        .arg(&rec_dir)
        .arg("-I")
        .arg(&tasks_dir)
        .arg(rec_dir.join("slime_record.c"))
        .arg(tasks_dir.join("slime_tasks.c"))
        .arg(&bridge)
        .arg(&drv)
        .arg("-o")
        .arg(&bin);
    let comp = cc.output().expect("compile native W01 driver");
    assert!(comp.status.success(), "clang failed:\n{}", String::from_utf8_lossy(&comp.stderr));

    let run = Command::new(&bin)
        .arg(&complete_path)
        .arg(&overflow_path)
        .output()
        .expect("run native W01 driver");
    assert!(
        run.status.success(),
        "driver failed:\n{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );

    let outcome = RunOutcome::new(vec![], b"ok".to_vec(), None);
    let complete_bytes = fs::read(&complete_path).expect("read complete dump");
    let archive = decode_native_mcr_raw(&complete_bytes, make_header(CoverageState::Complete), outcome.clone())
        .expect("decode complete SLMMCRR1");
    assert!(archive.is_complete());
    let kinds: BTreeSet<SyncKind> = archive
        .core_streams
        .iter()
        .flat_map(|s| s.events.iter().map(|e| e.kind))
        .collect();
    for required in [
        SyncKind::LockAcquire,
        SyncKind::LockRelease,
        SyncKind::ChanSend,
        SyncKind::ChanRecv,
        SyncKind::ChanClose,
        SyncKind::ChanCancel,
        SyncKind::TaskSpawn,
        SyncKind::TaskTrap,
    ] {
        assert!(kinds.contains(&required), "missing {required:?} in {kinds:?}");
    }
    let active_cores = archive
        .core_streams
        .iter()
        .filter(|s| !s.events.is_empty())
        .count();
    assert!(active_cores >= 2, "expected multi-core capture, got {active_cores}");

    let signed = encode_multicore_bin(&archive).expect("encode SLMMCR01");
    let decoded = decode_multicore_bin(&signed).expect("decode SLMMCR01");
    for replay_cores in [1usize, 4, 64] {
        let verdict = ReplayScheduler::run_on_cores(
            &decoded,
            replay_cores,
            |_| Ok(()),
            || outcome.clone(),
        );
        assert!(
            matches!(verdict, ReplayVerdict::ExactMatch { .. }),
            "cores={replay_cores} verdict={verdict:?}"
        );
    }

    // Overflow negative control: must decode as Dropped and replay as Inconclusive.
    let overflow_bytes = fs::read(&overflow_path).expect("read overflow dump");
    let ovf_archive = decode_native_mcr_raw(&overflow_bytes, make_header(CoverageState::Complete), outcome.clone())
        .expect("decode overflow SLMMCRR1");
    assert!(!ovf_archive.is_complete());
    assert!(ovf_archive.total_dropped_events() > 0);
    let ovf_verdict = ReplayScheduler::run_on_cores(&ovf_archive, 1, |_| Ok(()), || outcome.clone());
    assert!(
        matches!(ovf_verdict, ReplayVerdict::Inconclusive { .. }),
        "expected Inconclusive on dropped archive, got {ovf_verdict:?}"
    );

    // Malformed SLMMCRR1 negative controls (no panics, no huge pre-allocation).
    assert!(decode_native_mcr_raw(b"BADMAGIC", make_header(CoverageState::Complete), outcome.clone()).is_err());
    let mut forged = Vec::new();
    forged.extend_from_slice(SLMMCRR1_MAGIC);
    forged.extend_from_slice(&SLMMCRR1_VERSION.to_le_bytes());
    forged.extend_from_slice(&1u32.to_le_bytes());
    forged.extend_from_slice(&0u64.to_le_bytes());
    forged.extend_from_slice(&0u32.to_le_bytes());
    forged.extend_from_slice(&0u64.to_le_bytes());
    forged.extend_from_slice(&1_000_000u32.to_le_bytes());
    assert!(decode_native_mcr_raw(&forged, make_header(CoverageState::Complete), outcome.clone()).is_err());
    let mut trailing = complete_bytes;
    trailing.push(0);
    assert!(decode_native_mcr_raw(&trailing, make_header(CoverageState::Complete), outcome).is_err());
}
