//! Wave 2G focused tests for `S05` (`Net.resolve_host`, `TcpStream.peer_addr`),
//! `R12` (`PickedFile.display_name`), and `Y05` (RFC 6455 WS frame recording).

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime_w2g_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

#[test]
fn s05_resolve_host_and_peer_addr_vm_jit_native() {
    let dir = TempDir::new("s05");
    let src = dir.0.join("main.slime");
    fs::write(
        &src,
        r#"pub fn main() uses { Net, Clock, Console } {
    match Net.resolve_host("127.0.0.1") {
        Ok(a1) => {
            if a1.ip() != 2130706433u32 || a1.port() != 0u32 { Console.eprintln("FAIL_IP4"); return }
        },
        Err(_) => { Console.eprintln("FAIL_RES_IP4"); return },
    }
    match Net.resolve_host("localhost") {
        Ok(a2) => {
            if a2.ip() != 2130706433u32 || a2.port() != 0u32 { Console.eprintln("FAIL_LH"); return }
        },
        Err(_) => { Console.eprintln("FAIL_RES_LH"); return },
    }
    match Net.resolve_host("ungranted.invalid") {
        Ok(_) => { Console.eprintln("FAIL_DENY_OK"); return },
        Err(e) => {
            if e != IoError.PermissionDenied { Console.eprintln("FAIL_DENY_KIND"); return }
        },
    }
    match Net.tcp_listen(SockAddr.loopback(0u32)) {
        Ok(l) => {
            match l.local_addr() {
                Ok(local) => {
                    match Net.tcp_connect(local, Clock.deadline_after_ns(2000000000u64)) {
                        Ok(c) => {
                            match c.peer_addr() {
                                Ok(peer) => {
                                    if peer.ip() == 2130706433u32 && peer.port() == local.port() {
                                        Console.eprintln("W2G_S05_OK")
                                    } else {
                                        Console.eprintln("FAIL_PEER_MISMATCH")
                                    }
                                },
                                Err(_) => Console.eprintln("FAIL_PEER_ERR"),
                            }
                            let _ = c.close()
                        },
                        Err(_) => Console.eprintln("FAIL_CONNECT"),
                    }
                },
                Err(_) => Console.eprintln("FAIL_LOCAL"),
            }
            let _ = l.close()
        },
        Err(_) => Console.eprintln("FAIL_LISTEN"),
    }
}
"#,
    )
    .expect("write src");
    for engine in ["vm", "jit"] {
        let out = Command::new(slime_bin())
            .args([
                "run",
                "--backend",
                engine,
                "--grant-net",
                "loopback",
                "--no-record",
                src.to_str().expect("src"),
            ])
            .output()
            .expect("run slime");
        assert!(
            out.status.success(),
            "engine={engine} failed:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("W2G_S05_OK"),
            "engine={engine} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let nat_dir = dir.0.join("nat");
    let b = Command::new(slime_bin())
        .args([
            "build",
            src.to_str().expect("src"),
            "--target",
            "native",
            "--no-record",
            "-o",
            nat_dir.to_str().expect("nat"),
        ])
        .output()
        .expect("build native");
    assert!(
        b.status.success(),
        "build failed:\n{}{}",
        String::from_utf8_lossy(&b.stdout),
        String::from_utf8_lossy(&b.stderr)
    );
    let exe = nat_dir.join(if cfg!(windows) { "main.exe" } else { "main" });
    let run = Command::new(&exe)
        .env("SLIME_GRANT_NET", "loopback")
        .output()
        .expect("run native");
    assert!(
        run.status.success(),
        "native failed:\n{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("W2G_S05_OK"),
        "native stderr={}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn r12_picked_file_display_name_typechecks_and_runs_headless() {
    let dir = TempDir::new("r12");
    let src = dir.0.join("main.slime");
    fs::write(
        &src,
        r#"pub fn check_name() -> bool uses { Desktop } {
    match Desktop.open("w2g", 160u32, 120u32) {
        Ok(mut w) => {
            let ok = match w.open_file_dialog("/tmp/dir/report.txt", "*") {
                Ok(f) => {
                    let s = match f.display_name() {
                        Ok(name) => name == "report.txt",
                        Err(_) => false,
                    }
                    let _ = f.close()
                    s
                },
                Err(_) => false,
            }
            let _ = w.close()
            ok
        },
        Err(_) => false,
    }
}
"#,
    )
    .expect("write src");
    let out = Command::new(slime_bin())
        .args([
            "run",
            "--backend",
            "vm",
            "--io-mode",
            "memory",
            "--fn",
            "check_name",
            "--no-record",
            src.to_str().expect("src"),
        ])
        .output()
        .expect("run r12");
    assert!(
        out.status.success(),
        "r12 failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("true"),
        "r12 stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let chk = Command::new(slime_bin())
        .args(["check", src.to_str().expect("src")])
        .output()
        .expect("check r12");
    assert!(chk.status.success(), "{}", String::from_utf8_lossy(&chk.stderr));
}

#[test]
fn y05_ws_frame_recording_valid_and_invalid_controls() {
    let dir = TempDir::new("y05");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let c_path = dir.0.join("ws_rec_test.c");
    fs::write(
        &c_path,
        r#"#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "slime_record.h"
extern void slime_runtime_record_init(int argc, char **argv);
extern void slime_runtime_record_finish(void);
extern void slime_runtime_record_net_accept(uint64_t handle);
extern void slime_runtime_record_net_read(uint64_t handle, const uint8_t *buf, size_t n);
extern void slime_runtime_record_net_write(uint64_t handle, const uint8_t *buf, size_t n);
extern void slime_runtime_record_net_close(uint64_t handle);
int main(int argc, char **argv) {
    assert(argc == 3);
    slime_runtime_record_init(argc, argv);
    slime_runtime_record_net_accept(7u);
    const char *req = "GET /ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n";
    slime_runtime_record_net_read(7u, (const uint8_t *)req, strlen(req));
    const char *resp = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n";
    slime_runtime_record_net_write(7u, (const uint8_t *)resp, strlen(resp));
    /* Valid masked text frame (FIN=1, op=1, masked=1, len=2, "hi") */
    const uint8_t ok_rx[8] = { 0x81, 0x82, 0x01, 0x02, 0x03, 0x04, 'h'^1, 'i'^2 };
    slime_runtime_record_net_read(7u, ok_rx, sizeof(ok_rx));
    /* Valid unmasked server binary frame (FIN=1, op=2, len=3) */
    const uint8_t ok_tx[5] = { 0x82, 0x03, 1, 2, 3 };
    slime_runtime_record_net_write(7u, ok_tx, sizeof(ok_tx));
    /* Invalid RSV1 bit -> RecordGap("invalid_ws_rsv") */
    const uint8_t bad_rsv[2] = { 0xC1, 0x00 };
    slime_runtime_record_net_write(7u, bad_rsv, sizeof(bad_rsv));
    /* Invalid fragmented control frame -> RecordGap("invalid_ws_control") */
    const uint8_t bad_ctl[2] = { 0x09, 0x00 };
    slime_runtime_record_net_write(7u, bad_ctl, sizeof(bad_ctl));
    slime_runtime_record_net_close(7u);
    /* Coalesced HTTP 101 + WS binary frame in one write must still scan the WS frame. */
    slime_runtime_record_net_accept(9u);
    slime_runtime_record_net_read(9u, (const uint8_t *)req, strlen(req));
    size_t rl = strlen(resp);
    uint8_t coal[128];
    memcpy(coal, resp, rl);
    const uint8_t coal_tx[5] = { 0x82, 0x03, 7, 8, 9 };
    memcpy(coal + rl, coal_tx, sizeof(coal_tx));
    slime_runtime_record_net_write(9u, coal, rl + sizeof(coal_tx));
    slime_runtime_record_net_close(9u);
    slime_runtime_record_finish();
    puts("W2G_Y05_OK");
    return 0;
}
"#,
    )
    .expect("write ws_rec_test.c");
    let exe = dir.0.join("ws_rec_test");
    let rec = dir.0.join("ws.slmrec");
    let cc = Command::new("clang")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-DSLIME_STORE_RECORDING"])
        .arg(format!("-I{}", root.join("runtime/slime-rt-record").display()))
        .arg(format!("-I{}", root.join("runtime/slime-rt-c").display()))
        .arg(&c_path)
        .arg(root.join("runtime/slime-rt-record/slime_runtime_record.c"))
        .arg("-lpthread")
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("compile ws_rec_test");
    assert!(cc.status.success(), "{}", String::from_utf8_lossy(&cc.stderr));
    let run = Command::new(&exe)
        .args(["--record-out"])
        .arg(&rec)
        .output()
        .expect("run ws_rec_test");
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let bytes = fs::read(&rec).expect("read ws.slmrec");
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("\"ws\":true"), "missing ws marker in recording: {text}");
    assert!(text.contains("\"opcode\":1"), "missing text frame opcode=1: {text}");
    assert!(text.contains("\"opcode\":2"), "missing binary frame opcode=2: {text}");
    assert!(text.contains("invalid_ws_rsv"), "missing invalid_ws_rsv gap: {text}");
    assert!(
        text.matches("\"opcode\":2").count() >= 2,
        "coalesced 101+WS binary frame was dropped: {text}"
    );
    assert!(
        !text.contains("ambiguous_response_framing"),
        "coalesced 101+WS frame raised framing gap: {text}"
    );
}
