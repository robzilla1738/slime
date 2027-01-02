#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Blind adversarial review tests for Wave 2G PR #576 (helium-maple).
//! Written prior to reading `crates/slime-cli/tests/w2g_s05_r12_y05_e2e.rs`.

use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::process::Command;

use slime_io::grant::NetGrant;
use slime_io::memory::LoopbackNet;
use slime_io::os::OsNet;
use slime_io::IoErrorKind;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

#[test]
fn w2g_adv_s05_resolve_host_grants_and_invalid_inputs() {
    let grant = NetGrant::loopback(8);
    let os_net = OsNet::with_grant(grant.clone());
    let mut mem_net = LoopbackNet::with_grant(grant);
    mem_net.add_dns_ip("evil.internal", IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)));

    for bad in ["", "127.0.0.1\0evil", "localhost\0x"] {
        assert_eq!(
            os_net.resolve_host(bad).unwrap_err().kind,
            IoErrorKind::InvalidInput,
            "os invalid host {bad:?}"
        );
        assert_eq!(
            mem_net.resolve_host(bad).unwrap_err().kind,
            IoErrorKind::InvalidInput,
            "mem invalid host {bad:?}"
        );
    }

    for denied in ["example.com", "8.8.8.8", "evil.internal", "169.254.169.254"] {
        assert_eq!(
            os_net.resolve_host(denied).unwrap_err().kind,
            IoErrorKind::PermissionDenied,
            "os denied host {denied:?}"
        );
        assert_eq!(
            mem_net.resolve_host(denied).unwrap_err().kind,
            IoErrorKind::PermissionDenied,
            "mem denied host {denied:?}"
        );
    }

    for allowed in ["127.0.0.1", "localhost", "LOCALHOST."] {
        let a = os_net.resolve_host(allowed).expect("os allowed loopback");
        assert_eq!(a.ip, [127, 0, 0, 1]);
        assert_eq!(a.port, 0);
        let b = mem_net.resolve_host(allowed).expect("mem allowed loopback");
        assert_eq!(b.ip, [127, 0, 0, 1]);
        assert_eq!(b.port, 0);
    }

    // Even when explicitly granted by hostname, private RFC1918 resolution must be refused.
    let mut mem_priv = LoopbackNet::with_grant(NetGrant::parse("connect:evil.internal:80", 4).unwrap());
    mem_priv.add_dns_ip("evil.internal", IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)));
    assert_eq!(
        mem_priv.resolve_host("evil.internal").unwrap_err().kind,
        IoErrorKind::NotFound
    );
    // IPv6 literal fails closed (IPv4 SockAddr only).
    assert_eq!(
        os_net.resolve_host("::1").unwrap_err().kind,
        IoErrorKind::NotSupported
    );
}

#[test]
fn w2g_adv_y05_ws_frame_scanner_valid_and_malformed_fail_closed() {
    let root = repo_root();
    let rec_c = root.join("runtime/slime-rt-record/slime_runtime_record.c");
    assert!(rec_c.is_file());

    let tmp = std::env::temp_dir().join(format!("slime_w2g_adv_ws_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let drv_c = tmp.join("ws_adv.c");
    let bin = tmp.join("ws_adv");

    // Include slime_runtime_record.c directly to test ws_scan_frames_locked + record_response_locked.
    let code = format!(
        r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#define SLIME_RECORD_HEAP 1
#include "{}"

static int run_case(const uint8_t *ws, size_t n, int is_tx, uint64_t handle) {{
    rec_conn_t c = {{0}};
    c.handle = handle;
    c.ws_upgraded = 1;
    strcpy(c.req_id, "r1");
    uint64_t before_drops = atomic_load(&s_rec_dropped_events);
    ws_scan_frames_locked(&c, ws, n, is_tx, 1000u);
    return (atomic_load(&s_rec_dropped_events) > before_drops) ? -1 : 0;
}}

static int run_eof_case(const uint8_t *ws, size_t n, uint64_t handle) {{
    rec_conn_t *c = find_or_alloc_conn_locked(handle, 1);
    assert(c != NULL);
    c->ws_upgraded = 1;
    strcpy(c->req_id, "r1");
    s_rec_complete = 1;
    uint64_t before_drops = atomic_load(&s_rec_dropped_events);
    ws_scan_frames_locked(c, ws, n, 0, 1000u);
    assert(c->ws[0].have > 0u && atomic_load(&s_rec_dropped_events) == before_drops);
    enc_net_read(handle, NULL, 0, 1001u);
    int failed = (atomic_load(&s_rec_dropped_events) > before_drops && s_rec_complete == 0 && c->ws[0].have == 0u);
    enc_net_close(handle, 1002u);
    return failed ? -1 : 0;
}}

int main(void) {{
    s_rec_enabled = 1;
    s_rec_complete = 1;

    /* Valid unmasked text frame ("hi"). */
    const uint8_t ok_text[] = {{ 0x81, 0x02, 'h', 'i' }};
    assert(run_case(ok_text, sizeof(ok_text), 1, 10u) == 0);

    /* Valid masked binary frame (4-byte mask + 3-byte payload). */
    const uint8_t ok_masked[] = {{ 0x82, 0x83, 1, 2, 3, 4, 0xaa, 0xbb, 0xcc }};
    assert(run_case(ok_masked, sizeof(ok_masked), 0, 11u) == 0);

    /* Invalid RSV bit (0x40). */
    const uint8_t bad_rsv[] = {{ 0xC1, 0x00 }};
    assert(run_case(bad_rsv, sizeof(bad_rsv), 0, 12u) == -1);

    /* Fragmented ping control frame (fin=0, opcode=9). */
    const uint8_t bad_frag_ping[] = {{ 0x09, 0x00 }};
    assert(run_case(bad_frag_ping, sizeof(bad_frag_ping), 0, 13u) == -1);

    /* Oversized control frame (len=126, opcode=9). */
    uint8_t bad_big_ping[4 + 126] = {{ 0x89, 126, 0, 126 }};
    assert(run_case(bad_big_ping, sizeof(bad_big_ping), 0, 14u) == -1);

    /* 64-bit length with MSB set (0x80...). */
    const uint8_t bad_msb[] = {{ 0x82, 127, 0x80, 0, 0, 0, 0, 0, 0, 1 }};
    assert(run_case(bad_msb, sizeof(bad_msb), 0, 15u) == -1);

    /* Truncated prefixes stay buffered mid-stream and fail closed at EOF. */
    const uint8_t bad_t1[] = {{ 0x81 }};
    assert(run_eof_case(bad_t1, sizeof(bad_t1), 16u) == -1);

    /* Truncated 16-bit extended length. */
    const uint8_t bad_t16[] = {{ 0x81, 126, 0x00 }};
    assert(run_eof_case(bad_t16, sizeof(bad_t16), 17u) == -1);

    /* Truncated 64-bit extended length. */
    const uint8_t bad_t64[] = {{ 0x81, 127, 0, 0, 0, 0 }};
    assert(run_eof_case(bad_t64, sizeof(bad_t64), 18u) == -1);

    /* Truncated masked payload. */
    const uint8_t bad_tmask[] = {{ 0x81, 0x84, 1, 2, 3, 4, 'a', 'b' }};
    assert(run_eof_case(bad_tmask, sizeof(bad_tmask), 19u) == -1);

    assert(s_rec_complete == 0);
    puts("WS_ADV_C_OK");
    return 0;
}}
"#,
        rec_c.display()
    );
    std::fs::write(&drv_c, code).unwrap();

    let status = Command::new("clang")
        .args(["-std=c11", "-O1", "-g", "-Wall", "-Wextra", "-Werror", "-Wno-unused-function", "-pthread"])
        .arg(&drv_c)
        .arg("-o")
        .arg(&bin)
        .status()
        .expect("compile ws_adv.c");
    assert!(status.success(), "clang failed on ws_adv.c");

    let out = Command::new(&bin).output().expect("run ws_adv");
    assert!(
        out.status.success(),
        "ws_adv failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("WS_ADV_C_OK"));
    let _ = std::fs::remove_dir_all(&tmp);
}
