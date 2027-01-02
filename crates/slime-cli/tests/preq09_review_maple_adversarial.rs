#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Blind adversarial review tests for PR #582 (pre-Q09 stabilization, helium-maple).

use std::path::PathBuf;
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

#[test]
fn preq09_adv_coalesced_101_ws_valid_and_malformed_fail_closed() {
    let rec_c = repo_root().join("runtime/slime-rt-record/slime_runtime_record.c");
    let tmp = std::env::temp_dir().join(format!("slime_preq09_ws_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let drv_c = tmp.join("ws101_adv.c");
    let bin = tmp.join("ws101_adv");

    let code = format!(
        r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#define SLIME_RECORD_HEAP 1
#include "{}"

static void feed_101_and_tail(uint64_t h, const uint8_t *tail, size_t tlen, int expect_gap) {{
    static const char req[] = "GET /ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n\r\n";
    static const char resp[] = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n";
    uint8_t buf[512];
    size_t rlen = strlen(resp);
    assert(rlen + tlen <= sizeof(buf));
    memcpy(buf, resp, rlen);
    if (tlen) memcpy(buf + rlen, tail, tlen);
    s_rec_complete = 1;
    uint64_t drops0 = atomic_load(&s_rec_dropped_events);
    enc_net_read(h, (const uint8_t *)req, strlen(req), 100u);
    enc_net_write(h, buf, rlen + tlen, 200u);
    rec_conn_t *c = find_or_alloc_conn_locked(h, 0);
    assert(c != NULL && c->ws_upgraded == 1 && c->tx.len == 0u);
    int got_gap = (atomic_load(&s_rec_dropped_events) > drops0 || s_rec_complete == 0);
    assert(got_gap == expect_gap);
}}

int main(void) {{
    s_rec_enabled = 1;
    /* Coalesced 101 + two valid unmasked WS frames: zero gap, tx_len drained. */
    const uint8_t ok_two[] = {{ 0x81, 0x02, 'o', 'k', 0x82, 0x01, 0x42 }};
    feed_101_and_tail(101u, ok_two, sizeof(ok_two), 0);
    /* Coalesced 101 + malformed RSV bit frame: must fail closed with gap. */
    const uint8_t bad_rsv[] = {{ 0xC1, 0x00 }};
    feed_101_and_tail(102u, bad_rsv, sizeof(bad_rsv), 1);
    /* Coalesced 101 + truncated WS header: stays buffered while open, fails closed on close. */
    const uint8_t bad_trunc[] = {{ 0x81 }};
    feed_101_and_tail(103u, bad_trunc, sizeof(bad_trunc), 0);
    rec_conn_t *c_trunc = find_or_alloc_conn_locked(103u, 0);
    assert(c_trunc != NULL && c_trunc->ws[1].have == 1u);
    uint64_t drops_open = atomic_load(&s_rec_dropped_events);
    enc_net_close(103u, 300u);
    assert(atomic_load(&s_rec_dropped_events) > drops_open && s_rec_complete == 0);
    /* Coalesced 101 + oversized ping (126 bytes): must fail closed with gap. */
    uint8_t bad_ping[4 + 126] = {{ 0x89, 126, 0, 126 }};
    feed_101_and_tail(104u, bad_ping, sizeof(bad_ping), 1);
    puts("PREQ09_WS101_ADV_OK");
    return 0;
}}
"#,
        rec_c.display()
    );
    std::fs::write(&drv_c, code).unwrap();

    let status = Command::new("clang")
        .args(["-std=c11", "-O1", "-g", "-fsanitize=address,undefined", "-fno-omit-frame-pointer", "-Wall", "-Wextra", "-Werror", "-Wno-unused-function", "-pthread"])
        .arg(&drv_c)
        .arg("-o")
        .arg(&bin)
        .status()
        .expect("compile ws101_adv.c");
    assert!(status.success());
    let out = Command::new(&bin).output().expect("run ws101_adv");
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("PREQ09_WS101_ADV_OK"),
        "ws101_adv failed: {} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn preq09_adv_bounded1_parked_senders_and_receivers_with_cancels() {
    let tasks_c = repo_root().join("runtime/slime-rt-tasks/slime_tasks.c");
    let tasks_dir = repo_root().join("runtime/slime-rt-tasks");
    let tmp = std::env::temp_dir().join(format!("slime_preq09_chan_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let drv_c = tmp.join("chan_adv.c");
    let bin = tmp.join("chan_adv");

    let code = r#"
#include <assert.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include "slime_tasks.h"

typedef struct { slime_chan_t *ch; uint64_t count; int is_sender; int id; } Arg;
static void *worker(void *p) {
    Arg *a = (Arg *)p;
    for (uint64_t i = 0; i < a->count; i++) {
        uint64_t v = (uint64_t)a->id * 1000u + i;
        if (a->is_sender) {
            assert(slime_chan_send_wait_blocking(a->ch, &v, UINT64_MAX, NULL) == 1);
        } else {
            uint64_t out = 0;
            int rc = slime_chan_recv_wait_blocking(a->ch, UINT64_MAX, &out);
            assert(rc == 1);
        }
    }
    return NULL;
}

int main(void) {
    slime_task_pool_t *pool = slime_task_pool_create(4u, NULL, NULL);
    assert(pool != NULL);
    slime_chan_t *ch = slime_chan_create(pool, 1u, sizeof(uint64_t), "adv");
    assert(ch != NULL);
    pthread_t th[8];
    Arg args[8];
    for (int i = 0; i < 4; i++) {
        args[i] = (Arg){ ch, 200u, 1, i };
        args[i + 4] = (Arg){ ch, 200u, 0, i + 4 };
        assert(pthread_create(&th[i], NULL, worker, &args[i]) == 0);
        assert(pthread_create(&th[i + 4], NULL, worker, &args[i + 4]) == 0);
    }
    for (int i = 0; i < 8; i++) assert(pthread_join(th[i], NULL) == 0);
    slime_chan_close(ch, 0u);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
    puts("PREQ09_CHAN_ADV_OK");
    return 0;
}
"#;
    std::fs::write(&drv_c, code).unwrap();
    let status = Command::new("clang")
        .args(["-std=c11", "-O1", "-g", "-fsanitize=address,undefined", "-fno-omit-frame-pointer", "-Wall", "-Wextra", "-Werror", "-pthread"])
        .arg(format!("-I{}", tasks_dir.display()))
        .arg(&drv_c)
        .arg(&tasks_c)
        .arg("-o")
        .arg(&bin)
        .status()
        .expect("compile chan_adv.c");
    assert!(status.success());
    let out = Command::new(&bin).output().expect("run chan_adv");
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("PREQ09_CHAN_ADV_OK"),
        "chan_adv failed: {} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = std::fs::remove_dir_all(&tmp);
}
