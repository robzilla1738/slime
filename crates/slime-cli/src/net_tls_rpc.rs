//! Safe, zero-dependency stdio RPC client for `slime_net_v1_*` + `slime_cap_net.c`
//! and `slime_tls_*` + `slime_cap_tls.c`.
//!
//! Mirrors `db_rpc.rs`: keeps `slime-cli` `#![forbid(unsafe_code)]`, avoids linking
//! `libssl`/`libcrypto` into the compiler binary itself, and compiles the helper lazily
//! only when a program run in VM/JIT invokes `Tls`. All Ticket 20 grant checks, DNS
//! pinning, IPv6 handling, anti-SSRF filtering, and strict OpenSSL verification run
//! through the exact same C11 runtime used by `--backend native`.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use slime_llvm::runtime_embeds::blobs;

use crate::runtime_helper::{gunzip_bytes, hash_win32_compat};

const NET_TLS_RPC_MAIN_C: &str = r#"
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#if defined(_WIN32)
#include "slime_win32.h"
#endif

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#if defined(_WIN32)
#include <fcntl.h>
#include <io.h>
#endif
#include <time.h>

extern uint32_t slime_cap_net_tcp_listen(uint32_t ip_be, uint32_t port, uint64_t *out_h);
extern uint32_t slime_cap_net_tcp_listen_addr(const uint8_t *addr, uint64_t len, uint64_t *out_h);
extern uint32_t slime_cap_net_tcp_connect(uint32_t ip_be, uint32_t port, uint64_t dl, uint64_t *out_h);
extern uint32_t slime_cap_net_tcp_connect_host(
    const uint8_t *host, uint64_t host_len, uint32_t port, uint64_t dl, uint64_t *out_h);
extern uint32_t slime_cap_net_tcp_connect_host_phased(
    const uint8_t *host, uint64_t host_len, uint32_t port,
    uint64_t dns_dl, uint64_t conn_timeout_ns, uint64_t *out_h);
extern uint32_t slime_cap_net_tcplistener_local_addr(uint64_t h, uint32_t out_addr[2]);
extern uint32_t slime_cap_net_tcpstream_peer_addr(uint64_t h, uint32_t out_addr[2]);
extern uint32_t slime_cap_net_tcplistener_accept(
    uint64_t h, uint64_t dl, uint64_t *out_stream, uint32_t out_addr[2]);
extern uint32_t slime_cap_net_tcplistener_close(uint64_t h);
extern uint32_t slime_cap_net_tcpstream_read(
    uint64_t h, uint8_t *buf, uint64_t cap, uint64_t dl, uint64_t *out_n);
extern uint32_t slime_cap_net_tcpstream_write(
    uint64_t h, const uint8_t *buf, uint64_t len, uint64_t dl, uint64_t *out_n);
extern uint32_t slime_cap_net_tcpstream_poll_ready(
    uint64_t h, uint32_t interest, uint64_t dl, uint32_t *out_events);
extern uint32_t slime_cap_net_tcpstream_shutdown_write(uint64_t h);
extern uint32_t slime_cap_net_tcpstream_close(uint64_t h);

extern int32_t slime_cap_tls_server_ctx(
    const uint8_t *cert, uint64_t cert_len, const uint8_t *key, uint64_t key_len,
    uint32_t min_version, const uint8_t *alpn_csv, uint64_t alpn_len, uint64_t *out_h);
extern int32_t slime_cap_tls_tlsserverctx_rotate(
    uint64_t h, const uint8_t *cert, uint64_t cert_len, const uint8_t *key, uint64_t key_len);
extern uint64_t slime_cap_tls_tlsserverctx_epoch(uint64_t h);
extern int32_t slime_cap_tls_tlsserverctx_accept(
    uint64_t ctx_h, uint64_t net_stream, uint32_t timeout_ms, uint64_t *out_h);
extern int32_t slime_cap_tls_tlsserverctx_free(uint64_t h);
extern int32_t slime_cap_tls_client_ctx(
    const uint8_t *ca, uint64_t ca_len, uint8_t use_system_roots,
    uint32_t min_version, const uint8_t *alpn_csv, uint64_t alpn_len, uint64_t *out_h);
extern int32_t slime_cap_tls_tlsclientctx_connect(
    uint64_t ctx_h, uint64_t net_stream, const uint8_t *server_name, uint64_t sni_len,
    uint32_t timeout_ms, uint64_t *out_h);
extern int32_t slime_cap_tls_tlsclientctx_free(uint64_t h);
extern int32_t slime_cap_tls_tlsstream_read(uint64_t h, uint8_t *buf, uint64_t cap, uint64_t *out_n);
extern int32_t slime_cap_tls_tlsstream_write(uint64_t h, const uint8_t *buf, uint64_t len, uint64_t *out_n);
extern int32_t slime_cap_tls_tlsstream_set_timeout(uint64_t h, uint32_t read_ms, uint32_t write_ms);
extern int32_t slime_cap_tls_tlsstream_poll_ready(
    uint64_t h, uint32_t interest, uint64_t deadline_ns, uint32_t *out_events);
extern int32_t slime_cap_tls_tlsstream_shutdown(uint64_t h);
extern uint32_t slime_cap_tls_tlsstream_version(uint64_t h);
extern void slime_cap_tls_tlsstream_alpn(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len);
extern int32_t slime_cap_tls_tlsstream_close(uint64_t h);

static int read_all(void *buf, size_t n) {
    return n == 0 || fread(buf, 1, n, stdin) == n;
}
static int write_resp(uint32_t rc, const void *pay, uint32_t len) {
    if (fwrite(&rc, 4, 1, stdout) != 1 || fwrite(&len, 4, 1, stdout) != 1) return 0;
    if (len > 0 && fwrite(pay, 1, len, stdout) != len) return 0;
    return fflush(stdout) == 0;
}
static uint32_t rd_u32(const uint8_t *p) { uint32_t v; memcpy(&v, p, 4); return v; }
static uint64_t rd_u64(const uint8_t *p) { uint64_t v; memcpy(&v, p, 8); return v; }

static uint64_t mono_now_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0;
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static uint64_t abs_dl(uint64_t rem) {
    if (rem == 0ULL || rem == UINT64_MAX) return rem;
    uint64_t now = mono_now_ns();
    return (rem > UINT64_MAX - now) ? UINT64_MAX : (now + rem);
}

int main(void) {
#if defined(_WIN32)
    (void)_setmode(_fileno(stdin), _O_BINARY);
    (void)_setmode(_fileno(stdout), _O_BINARY);
#endif
    const uint32_t max_frame = 32u * 1024u * 1024u;
    const uint32_t max_read_cap = 1024u * 1024u;
    uint8_t *buf = NULL;
    size_t cap = 0;
    for (;;) {
        uint8_t hdr[5];
        if (!read_all(hdr, 5)) break;
        uint8_t op = hdr[0];
        uint32_t len = rd_u32(hdr + 1);
        if (len > max_frame) {
            write_resp(255u, NULL, 0);
            break;
        }
        if (len > cap) {
            uint8_t *nb = (uint8_t *)realloc(buf, len ? len : 1);
            if (!nb) break;
            buf = nb;
            cap = len ? len : 1;
        }
        if (len > 0 && !read_all(buf, len)) break;
        uint32_t rc = 255u;
        uint64_t u64 = 0;
        uint32_t u32 = 0;
        uint32_t pair[2] = {0, 0};
        switch (op) {
            case 1:
                if (len < 8u) break;
                rc = slime_cap_net_tcp_listen(rd_u32(buf), rd_u32(buf + 4), &u64);
                write_resp(rc, &u64, 8);
                continue;
            case 2:
                rc = slime_cap_net_tcp_listen_addr(buf, len, &u64);
                write_resp(rc, &u64, 8);
                continue;
            case 3:
                if (len < 16u) break;
                rc = slime_cap_net_tcp_connect(rd_u32(buf), rd_u32(buf + 4), abs_dl(rd_u64(buf + 8)), &u64);
                write_resp(rc, &u64, 8);
                continue;
            case 4:
                if (len < 12u) break;
                rc = slime_cap_net_tcp_connect_host(buf + 12, len - 12u, rd_u32(buf), abs_dl(rd_u64(buf + 4)), &u64);
                write_resp(rc, &u64, 8);
                continue;
            case 5:
                if (len < 8u) break;
                rc = slime_cap_net_tcplistener_local_addr(rd_u64(buf), pair);
                write_resp(rc, pair, 8);
                continue;
            case 6: {
                if (len < 16u) break;
                uint8_t out[16];
                rc = slime_cap_net_tcplistener_accept(rd_u64(buf), abs_dl(rd_u64(buf + 8)), &u64, pair);
                memcpy(out, &u64, 8);
                memcpy(out + 8, pair, 8);
                write_resp(rc, out, 16);
                continue;
            }
            case 7:
                if (len < 8u) break;
                rc = slime_cap_net_tcplistener_close(rd_u64(buf));
                break;
            case 8: {
                if (len < 20u) break;
                uint32_t rcap = rd_u32(buf + 8);
                if (rcap > max_read_cap) rcap = max_read_cap;
                uint8_t *rb = (uint8_t *)malloc(rcap ? rcap : 1u);
                if (!rb) { write_resp(8u, NULL, 0); continue; }
                uint64_t rn = 0u;
                rc = slime_cap_net_tcpstream_read(rd_u64(buf), rb, rcap, abs_dl(rd_u64(buf + 12)), &rn);
                write_resp(rc, rb, (rc == 0u) ? (uint32_t)rn : 0u);
                free(rb);
                continue;
            }
            case 9:
                if (len < 16u) break;
                rc = slime_cap_net_tcpstream_write(rd_u64(buf), buf + 16, len - 16u, abs_dl(rd_u64(buf + 8)), &u64);
                write_resp(rc, &u64, 8);
                continue;
            case 10:
                if (len < 20u) break;
                rc = slime_cap_net_tcpstream_poll_ready(rd_u64(buf), rd_u32(buf + 8), abs_dl(rd_u64(buf + 12)), &u32);
                write_resp(rc, &u32, 4);
                continue;
            case 11:
                if (len < 8u) break;
                rc = slime_cap_net_tcpstream_shutdown_write(rd_u64(buf));
                break;
            case 12:
                if (len < 8u) break;
                rc = slime_cap_net_tcpstream_close(rd_u64(buf));
                break;
            case 13:
                if (len < 8u) break;
                rc = slime_cap_net_tcpstream_peer_addr(rd_u64(buf), pair);
                write_resp(rc, pair, 8);
                continue;
            case 14:
                if (len < 20u) break;
                rc = slime_cap_net_tcp_connect_host_phased(
                    buf + 20, len - 20u, rd_u32(buf), abs_dl(rd_u64(buf + 4)), rd_u64(buf + 12), &u64);
                write_resp(rc, &u64, 8);
                continue;
            case 20: {
                if (len < 12u) break;
                uint32_t min_v = rd_u32(buf);
                uint32_t clen = rd_u32(buf + 4);
                uint32_t klen = rd_u32(buf + 8);
                if (12u + (size_t)clen + (size_t)klen > len) break;
                size_t alen = (size_t)len - 12u - (size_t)clen - (size_t)klen;
                const uint8_t *cert = buf + 12u;
                const uint8_t *key = cert + clen;
                const uint8_t *alpn = key + klen;
                rc = (uint32_t)slime_cap_tls_server_ctx(cert, clen, key, klen, min_v, alpn, alen, &u64);
                write_resp(rc, &u64, 8);
                continue;
            }
            case 21: {
                if (len < 9u) break;
                uint32_t min_v = rd_u32(buf);
                uint8_t use_sys = buf[4];
                uint32_t calen = rd_u32(buf + 5);
                if (9u + (size_t)calen > len) break;
                size_t alen = (size_t)len - 9u - (size_t)calen;
                const uint8_t *ca = buf + 9u;
                const uint8_t *alpn = ca + calen;
                rc = (uint32_t)slime_cap_tls_client_ctx(ca, calen, use_sys, min_v, alpn, alen, &u64);
                write_resp(rc, &u64, 8);
                continue;
            }
            case 22: {
                if (len < 12u) break;
                uint32_t clen = rd_u32(buf + 8);
                if (12u + (size_t)clen > len) break;
                size_t klen = (size_t)len - 12u - (size_t)clen;
                rc = (uint32_t)slime_cap_tls_tlsserverctx_rotate(rd_u64(buf), buf + 12u, clen, buf + 12u + clen, klen);
                break;
            }
            case 23:
                if (len < 8u) break;
                u64 = slime_cap_tls_tlsserverctx_epoch(rd_u64(buf));
                write_resp(0u, &u64, 8);
                continue;
            case 24:
                if (len < 20u) break;
                rc = (uint32_t)slime_cap_tls_tlsserverctx_accept(rd_u64(buf), rd_u64(buf + 8), rd_u32(buf + 16), &u64);
                write_resp(rc, &u64, 8);
                continue;
            case 25:
                if (len < 8u) break;
                rc = (uint32_t)slime_cap_tls_tlsserverctx_free(rd_u64(buf));
                break;
            case 26:
                if (len < 20u) break;
                rc = (uint32_t)slime_cap_tls_tlsclientctx_connect(
                    rd_u64(buf), rd_u64(buf + 8), buf + 20u, len - 20u, rd_u32(buf + 16), &u64);
                write_resp(rc, &u64, 8);
                continue;
            case 27:
                if (len < 8u) break;
                rc = (uint32_t)slime_cap_tls_tlsclientctx_free(rd_u64(buf));
                break;
            case 28: {
                if (len < 12u) break;
                uint32_t rcap = rd_u32(buf + 8);
                if (rcap > max_read_cap) rcap = max_read_cap;
                uint8_t *rb = (uint8_t *)malloc(rcap ? rcap : 1u);
                if (!rb) { write_resp((uint32_t)(-4), NULL, 0); continue; }
                uint64_t rn = 0u;
                rc = (uint32_t)slime_cap_tls_tlsstream_read(rd_u64(buf), rb, rcap, &rn);
                write_resp(rc, rb, (rc == 0u) ? (uint32_t)rn : 0u);
                free(rb);
                continue;
            }
            case 29:
                if (len < 8u) break;
                rc = (uint32_t)slime_cap_tls_tlsstream_write(rd_u64(buf), buf + 8u, len - 8u, &u64);
                write_resp(rc, &u64, 8);
                continue;
            case 30:
                if (len < 16u) break;
                rc = (uint32_t)slime_cap_tls_tlsstream_set_timeout(rd_u64(buf), rd_u32(buf + 8), rd_u32(buf + 12));
                break;
            case 31:
                if (len < 8u) break;
                rc = (uint32_t)slime_cap_tls_tlsstream_shutdown(rd_u64(buf));
                break;
            case 32:
                if (len < 8u) break;
                u32 = slime_cap_tls_tlsstream_version(rd_u64(buf));
                write_resp(0u, &u32, 4);
                continue;
            case 33: {
                if (len < 8u) break;
                const uint8_t *ap = NULL;
                uint64_t al = 0u;
                slime_cap_tls_tlsstream_alpn(rd_u64(buf), &ap, &al);
                write_resp(0u, ap, (uint32_t)al);
                continue;
            }
            case 34:
                if (len < 8u) break;
                rc = (uint32_t)slime_cap_tls_tlsstream_close(rd_u64(buf));
                break;
            case 35:
                if (len < 20u) break;
                rc = (uint32_t)slime_cap_tls_tlsstream_poll_ready(
                    rd_u64(buf), rd_u32(buf + 8), abs_dl(rd_u64(buf + 12)), &u32);
                write_resp(rc, &u32, 4);
                continue;
            default:
                break;
        }
        write_resp(rc, NULL, 0);
    }
    free(buf);
    return 0;
}
"#;

pub(crate) struct NetTlsRpcClient {
    net_grant: Vec<String>,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
}

impl NetTlsRpcClient {
    pub(crate) fn new(net_grant: Vec<String>) -> Self {
        Self { net_grant, child: None, stdin: None, stdout: None }
    }

    fn ensure_spawned(&mut self) -> Result<(), u32> {
        if self.child.is_some() {
            return Ok(());
        }
        let bin = ensure_helper_binary().map_err(|_| 8u32)?;
        let mut cmd = Command::new(bin);
        cmd.env_remove("SLIME_GRANT_NET")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if !self.net_grant.is_empty() {
            cmd.env("SLIME_GRANT_NET", self.net_grant.join(","));
        }
        let mut child = cmd.spawn().map_err(|_| 8u32)?;
        self.stdin = child.stdin.take();
        self.stdout = child.stdout.take();
        self.child = Some(child);
        Ok(())
    }

    pub(crate) fn call(&mut self, op: u8, payload: &[u8]) -> Result<(u32, Vec<u8>), u32> {
        self.ensure_spawned()?;
        let (Some(sin), Some(sout)) = (self.stdin.as_mut(), self.stdout.as_mut()) else {
            return Err(8);
        };
        let mut hdr = [0u8; 5];
        hdr[0] = op;
        hdr[1..5].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        sin.write_all(&hdr).map_err(|_| 8u32)?;
        if !payload.is_empty() {
            sin.write_all(payload).map_err(|_| 8u32)?;
        }
        sin.flush().map_err(|_| 8u32)?;
        let mut rhdr = [0u8; 8];
        sout.read_exact(&mut rhdr).map_err(|_| 8u32)?;
        let rc = u32::from_le_bytes([rhdr[0], rhdr[1], rhdr[2], rhdr[3]]);
        let rlen = u32::from_le_bytes([rhdr[4], rhdr[5], rhdr[6], rhdr[7]]) as usize;
        let mut rbuf = vec![0u8; rlen];
        if rlen > 0 {
            sout.read_exact(&mut rbuf).map_err(|_| 8u32)?;
        }
        Ok((rc, rbuf))
    }
}

impl Drop for NetTlsRpcClient {
    fn drop(&mut self) {
        self.stdin.take();
        if let Some(mut c) = self.child.take() {
            let _ = c.wait();
        }
    }
}

fn ensure_helper_binary() -> Result<PathBuf, String> {
    let prefix = slime_llvm::driver::find_openssl_prefix()
        .ok_or_else(|| "OpenSSL headers not found; TLS is unavailable".to_owned())?;
    let io_h = gunzip_bytes(blobs::SLIME_IO_H_GZ);
    let io_v1_h = gunzip_bytes(blobs::SLIME_IO_V1_H_GZ);
    let net_v1_bytes = gunzip_bytes(blobs::SLIME_NET_V1_C_GZ);
    let cap_net_bytes = gunzip_bytes(blobs::SLIME_CAP_NET_C_GZ);
    let tls_h = gunzip_bytes(blobs::SLIME_TLS_H_GZ);
    let tls_bytes = gunzip_bytes(blobs::SLIME_TLS_C_GZ);
    let cap_tls_bytes = gunzip_bytes(blobs::SLIME_CAP_TLS_C_GZ);
    let mut h = blake3::Hasher::new();
    for s in [
        io_h.as_slice(),
        io_v1_h.as_slice(),
        net_v1_bytes.as_slice(),
        cap_net_bytes.as_slice(),
        tls_h.as_slice(),
        tls_bytes.as_slice(),
        cap_tls_bytes.as_slice(),
        NET_TLS_RPC_MAIN_C.as_bytes(),
        prefix.as_bytes(),
    ] {
        h.update(s);
    }
    hash_win32_compat(&mut h);
    let key = &h.finalize().to_hex()[..16];
    let dir = std::env::temp_dir().join(format!("slime_net_tls_rpc_{key}"));
    let bin = dir.join(crate::runtime_helper::helper_name("slime_net_tls_rpc"));
    if bin.exists() {
        return Ok(bin);
    }
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let write_src = |name: &str, body: &[u8]| -> Result<PathBuf, String> {
        let p = dir.join(name);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&p, body).map_err(|e| e.to_string())?;
        Ok(p)
    };
    let _ = write_src("slime_io.h", &io_h)?;
    let _ = write_src("slime_io_v1.h", &io_v1_h)?;
    let _ = write_src("slime_tls.h", &tls_h)?;
    let net_v1_c = write_src("slime_net_v1.c", &net_v1_bytes)?;
    let cap_net_c = write_src("slime_cap_net.c", &cap_net_bytes)?;
    let tls_c = write_src("slime_tls.c", &tls_bytes)?;
    let cap_tls_c = write_src("slime_cap_tls.c", &cap_tls_bytes)?;
    let main_c = write_src("main.c", NET_TLS_RPC_MAIN_C.as_bytes())?;
    let tmp_bin = dir.join(format!(
        "slime_net_tls_rpc.{}.tmp{}",
        std::process::id(),
        if cfg!(windows) { ".exe" } else { "" }
    ));
    let mut cmd = slime_llvm::compiler::command("clang")?;
    cmd.args(["-std=c11", "-O2", "-DSLIME_IO_NO_RECORD", "-DSLIME_USE_OPENSSL", "-I"])
        .arg(&dir)
        .arg(format!("-I{prefix}/include"));
    if cfg!(windows) {
        crate::runtime_helper::stage_win32_compat(&dir)?;
        let (ssl, crypto) = slime_llvm::driver::find_openssl_libs(&prefix)
            .ok_or_else(|| "OpenSSL import libraries not found; TLS is unavailable".to_owned())?;
        cmd.args(["-D_CRT_SECURE_NO_WARNINGS", "-I"])
            .arg(dir.join("win32-compat"));
        cmd.args([net_v1_c, cap_net_c, tls_c, cap_tls_c, main_c]);
        cmd.arg(&ssl).arg(&crypto);
        cmd.args(["-lws2_32", "-lcrypt32", "-ladvapi32", "-luser32", "-lbcrypt", "-o"])
            .arg(&tmp_bin);
    } else {
        cmd.args([net_v1_c, cap_net_c, tls_c, cap_tls_c, main_c]);
        cmd.arg(format!("-L{prefix}/lib"));
        cmd.args(["-lssl", "-lcrypto", "-pthread", "-o"]).arg(&tmp_bin);
    }
    let out = cmd
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    let _ = fs::rename(&tmp_bin, &bin);
    Ok(Path::new(&bin).to_path_buf())
}
