//! Safe, zero-dependency stdio RPC client for `slime_store_v1_*` + `slime_cap_db.c`.
//!
//! Keeps `slime-cli` `#![forbid(unsafe_code)]`, avoids adding `libsqlite3` to the
//! compiler binary itself, and preserves `Cargo.lock`. The helper binary is compiled
//! lazily only when `Db.open` is actually invoked on an OS or `:memory:` grant.

use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

const SLIME_STORE_H: &str = include_str!("../../../runtime/slime-rt-store/slime_store.h");
const SLIME_STORE_C: &str = include_str!("../../../runtime/slime-rt-store/slime_store.c");
const SLIME_CAP_DB_C: &str = include_str!("../../../runtime/slime-rt-store/slime_cap_db.c");

const DB_RPC_MAIN_C: &str = r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#if defined(_WIN32)
#include <fcntl.h>
#include <io.h>
#endif

extern uint64_t slime_store_v1_monotonic_now_ns(void);
extern uint32_t slime_cap_db_open(const uint8_t *p, uint64_t l, uint64_t dl, uint64_t *out);
extern uint32_t slime_cap_db_dbconn_prepare(uint64_t h, const uint8_t *p, uint64_t l, uint64_t *out);
extern uint32_t slime_cap_db_dbconn_begin_tx(uint64_t h, uint64_t dl, uint64_t *out);
extern uint32_t slime_cap_db_dbconn_set_busy_deadline(uint64_t h, uint64_t dl);
extern uint32_t slime_cap_db_dbconn_schema_version(uint64_t h, uint64_t *out);
extern uint32_t slime_cap_db_dbconn_close(uint64_t h);
extern uint32_t slime_cap_db_dbstmt_bind_i64(uint64_t h, int32_t idx, int64_t v);
extern uint32_t slime_cap_db_dbstmt_bind_f64(uint64_t h, int32_t idx, double v);
extern uint32_t slime_cap_db_dbstmt_bind_text(uint64_t h, int32_t idx, const uint8_t *p, uint64_t l);
extern uint32_t slime_cap_db_dbstmt_bind_blob(uint64_t h, int32_t idx, const uint8_t *p, uint64_t l);
extern uint32_t slime_cap_db_dbstmt_bind_null(uint64_t h, int32_t idx);
extern uint32_t slime_cap_db_dbstmt_query(uint64_t h, uint64_t dl, uint64_t *out);
extern uint32_t slime_cap_db_dbstmt_exec(uint64_t h, uint64_t dl, uint64_t *out);
extern uint32_t slime_cap_db_dbstmt_finalize(uint64_t h);
extern uint32_t slime_cap_db_dbtx_commit(uint64_t h);
extern uint32_t slime_cap_db_dbtx_rollback(uint64_t h);
extern uint32_t slime_cap_db_dbrows_col_count(uint64_t h);
extern uint32_t slime_cap_db_dbrows_row_count(uint64_t h);
extern uint32_t slime_cap_db_dbrows_col_name_ptr(uint64_t h, uint32_t c, const uint8_t **out_p, uint64_t *out_l);
extern uint32_t slime_cap_db_dbrows_cell_type(uint64_t h, uint32_t r, uint32_t c, uint32_t *out);
extern uint32_t slime_cap_db_dbrows_cell_i64(uint64_t h, uint32_t r, uint32_t c, int64_t *out);
extern uint32_t slime_cap_db_dbrows_cell_f64(uint64_t h, uint32_t r, uint32_t c, double *out);
extern uint32_t slime_cap_db_dbrows_cell_bytes_ptr(uint64_t h, uint32_t r, uint32_t c, const uint8_t **out_p, uint64_t *out_l);
extern uint32_t slime_cap_db_dbrows_free(uint64_t h);
extern uint32_t slime_cap_db_canon_json(const uint8_t *p, uint64_t l, uint8_t **out_p, uint64_t *out_l);
extern void slime_cap_db_free_buf(uint8_t *buf);
extern void slime_cap_db_dbconn_last_error_detail(uint64_t h, uint8_t *buf, uint64_t cap, uint64_t *out_l);

static int read_all(void *buf, size_t n) {
    return n == 0 || fread(buf, 1, n, stdin) == n;
}
static int write_resp(uint32_t rc, const void *pay, uint32_t len) {
    if (fwrite(&rc, 4, 1, stdout) != 1 || fwrite(&len, 4, 1, stdout) != 1) return 0;
    if (len > 0 && fwrite(pay, 1, len, stdout) != len) return 0;
    return fflush(stdout) == 0;
}
static uint32_t rd_u32(const uint8_t *p) { uint32_t v; memcpy(&v, p, 4); return v; }
static int32_t  rd_i32(const uint8_t *p) { int32_t v;  memcpy(&v, p, 4); return v; }
static uint64_t rd_u64(const uint8_t *p) { uint64_t v; memcpy(&v, p, 8); return v; }
static int64_t  rd_i64(const uint8_t *p) { int64_t v;  memcpy(&v, p, 8); return v; }
static double   rd_f64(const uint8_t *p) { double v;   memcpy(&v, p, 8); return v; }

static uint64_t abs_dl(uint64_t rem) {
    if (rem == 0ULL || rem == UINT64_MAX) return rem;
    uint64_t now = slime_store_v1_monotonic_now_ns();
    return (rem > UINT64_MAX - now) ? UINT64_MAX : (now + rem);
}

int main(void) {
#if defined(_WIN32)
    (void)_setmode(_fileno(stdin), _O_BINARY);
    (void)_setmode(_fileno(stdout), _O_BINARY);
#endif
    const uint32_t max_frame = 16u * 1024u * 1024u;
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
        int64_t i64 = 0;
        double f64 = 0.0;
        const uint8_t *ptr = NULL;
        uint64_t plen = 0;
        switch (op) {
            case 1:
                if (len < 8u) break;
                rc = slime_cap_db_open(buf + 8, len - 8u, abs_dl(rd_u64(buf)), &u64);
                write_resp(rc, &u64, 8);
                continue;
            case 2:
                if (len < 8u) break;
                rc = slime_cap_db_dbconn_prepare(rd_u64(buf), buf + 8, len - 8u, &u64);
                write_resp(rc, &u64, 8);
                continue;
            case 3:
                if (len < 16u) break;
                rc = slime_cap_db_dbconn_begin_tx(rd_u64(buf), abs_dl(rd_u64(buf + 8)), &u64);
                write_resp(rc, &u64, 8);
                continue;
            case 4:
                if (len < 16u) break;
                rc = slime_cap_db_dbconn_set_busy_deadline(rd_u64(buf), abs_dl(rd_u64(buf + 8)));
                break;
            case 5:
                if (len < 8u) break;
                rc = slime_cap_db_dbconn_schema_version(rd_u64(buf), &u64);
                write_resp(rc, &u64, 8);
                continue;
            case 6: if (len < 8u) break; rc = slime_cap_db_dbconn_close(rd_u64(buf)); break;
            case 7: if (len < 20u) break; rc = slime_cap_db_dbstmt_bind_i64(rd_u64(buf), rd_i32(buf + 8), rd_i64(buf + 12)); break;
            case 8: if (len < 20u) break; rc = slime_cap_db_dbstmt_bind_f64(rd_u64(buf), rd_i32(buf + 8), rd_f64(buf + 12)); break;
            case 9: if (len < 12u) break; rc = slime_cap_db_dbstmt_bind_text(rd_u64(buf), rd_i32(buf + 8), buf + 12, len - 12u); break;
            case 10: if (len < 12u) break; rc = slime_cap_db_dbstmt_bind_blob(rd_u64(buf), rd_i32(buf + 8), buf + 12, len - 12u); break;
            case 11: if (len < 12u) break; rc = slime_cap_db_dbstmt_bind_null(rd_u64(buf), rd_i32(buf + 8)); break;
            case 12:
                if (len < 16u) break;
                rc = slime_cap_db_dbstmt_query(rd_u64(buf), abs_dl(rd_u64(buf + 8)), &u64);
                write_resp(rc, &u64, 8);
                continue;
            case 13:
                if (len < 16u) break;
                rc = slime_cap_db_dbstmt_exec(rd_u64(buf), abs_dl(rd_u64(buf + 8)), &u64);
                write_resp(rc, &u64, 8);
                continue;
            case 14: if (len < 8u) break; rc = slime_cap_db_dbstmt_finalize(rd_u64(buf)); break;
            case 15: if (len < 8u) break; rc = slime_cap_db_dbtx_commit(rd_u64(buf)); break;
            case 16: if (len < 8u) break; rc = slime_cap_db_dbtx_rollback(rd_u64(buf)); break;
            case 17: if (len < 8u) break; u32 = slime_cap_db_dbrows_col_count(rd_u64(buf)); write_resp(0, &u32, 4); continue;
            case 18: if (len < 8u) break; u32 = slime_cap_db_dbrows_row_count(rd_u64(buf)); write_resp(0, &u32, 4); continue;
            case 19:
                if (len < 12u) break;
                rc = slime_cap_db_dbrows_col_name_ptr(rd_u64(buf), rd_u32(buf + 8), &ptr, &plen);
                write_resp(rc, ptr, (uint32_t)plen);
                continue;
            case 20:
                if (len < 16u) break;
                rc = slime_cap_db_dbrows_cell_type(rd_u64(buf), rd_u32(buf + 8), rd_u32(buf + 12), &u32);
                write_resp(rc, &u32, 4);
                continue;
            case 21:
                if (len < 16u) break;
                rc = slime_cap_db_dbrows_cell_i64(rd_u64(buf), rd_u32(buf + 8), rd_u32(buf + 12), &i64);
                write_resp(rc, &i64, 8);
                continue;
            case 22:
                if (len < 16u) break;
                rc = slime_cap_db_dbrows_cell_f64(rd_u64(buf), rd_u32(buf + 8), rd_u32(buf + 12), &f64);
                write_resp(rc, &f64, 8);
                continue;
            case 23:
                if (len < 16u) break;
                rc = slime_cap_db_dbrows_cell_bytes_ptr(rd_u64(buf), rd_u32(buf + 8), rd_u32(buf + 12), &ptr, &plen);
                write_resp(rc, ptr, (uint32_t)plen);
                continue;
            case 24: if (len < 8u) break; rc = slime_cap_db_dbrows_free(rd_u64(buf)); break;
            case 25: {
                uint8_t *ob = NULL;
                uint64_t ol = 0u;
                rc = slime_cap_db_canon_json(buf, len, &ob, &ol);
                if (ol > max_frame) {
                    slime_cap_db_free_buf(ob);
                    write_resp(6u, NULL, 0u);
                    continue;
                }
                write_resp(rc, ob, (uint32_t)ol);
                slime_cap_db_free_buf(ob);
                continue;
            }
            case 26: {
                if (len < 8u) break;
                uint8_t ebuf[512];
                uint64_t elen = 0u;
                slime_cap_db_dbconn_last_error_detail(rd_u64(buf), ebuf, sizeof(ebuf), &elen);
                write_resp(0u, ebuf, (uint32_t)elen);
                continue;
            }
            default: break;
        }
        write_resp(rc, NULL, 0);
    }
    free(buf);
    return 0;
}
"#;

pub(crate) struct DbRpcClient {
    grant: Option<String>,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
}

impl DbRpcClient {
    pub(crate) fn denied() -> Self {
        Self { grant: None, child: None, stdin: None, stdout: None }
    }

    pub(crate) fn with_grant(grant: String) -> Self {
        Self { grant: Some(grant), child: None, stdin: None, stdout: None }
    }

    fn ensure_spawned(&mut self) -> Result<(), u32> {
        if self.child.is_some() {
            return Ok(());
        }
        let Some(grant) = self.grant.clone() else {
            return Err(18); // PermissionDenied
        };
        let bin = ensure_helper_binary().map_err(|_| 8u32)?;
        let mut child = Command::new(bin)
            .env("SLIME_GRANT_DB", grant)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| 8u32)?;
        self.stdin = child.stdin.take();
        self.stdout = child.stdout.take();
        self.child = Some(child);
        Ok(())
    }

    pub(crate) fn translate_deadline(dl: u64) -> u64 {
        if dl == 0 || dl == u64::MAX {
            return dl;
        }
        let now = slime_io::monotonic_now_ns();
        // Keep past deadlines non-zero (1 ns remaining) so `0` retains its non-blocking sentinel meaning.
        dl.saturating_sub(now).max(1)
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

impl Drop for DbRpcClient {
    fn drop(&mut self) {
        self.stdin.take();
        if let Some(mut c) = self.child.take() {
            let _ = c.wait();
        }
    }
}

fn ensure_helper_binary() -> Result<PathBuf, String> {
    let mut h = blake3::Hasher::new();
    h.update(SLIME_STORE_H.as_bytes());
    h.update(SLIME_STORE_C.as_bytes());
    h.update(SLIME_CAP_DB_C.as_bytes());
    h.update(DB_RPC_MAIN_C.as_bytes());
    for (name, body) in crate::runtime_helper::WIN32_COMPAT {
        h.update(name.as_bytes());
        h.update(body.as_bytes());
    }
    let key = &h.finalize().to_hex()[..16];
    let dir = std::env::temp_dir().join(format!("slime_db_rpc_{key}"));
    let bin = dir.join(crate::runtime_helper::helper_name("slime_db_rpc"));
    if bin.is_file() {
        return Ok(bin);
    }
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // Readers must never truncate a source that another process is compiling.
    // Keep the cache-key lock through publication, then let waiters reuse it.
    let builder = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("build.lock"))
        .map_err(|e| e.to_string())?;
    builder.lock().map_err(|e| e.to_string())?;
    if bin.is_file() {
        return Ok(bin);
    }
    let write_src = |name: &str, body: &str| -> Result<PathBuf, String> {
        let p = dir.join(name);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&p, body).map_err(|e| e.to_string())?;
        Ok(p)
    };
    let _ = write_src("slime_store.h", SLIME_STORE_H)?;
    let store_c = write_src("slime_store.c", SLIME_STORE_C)?;
    let cap_c = write_src("slime_cap_db.c", SLIME_CAP_DB_C)?;
    let main_c = write_src("main.c", DB_RPC_MAIN_C)?;
    let tmp_bin = dir.join(format!(
        "slime_db_rpc.{}.tmp{}",
        std::process::id(),
        if cfg!(windows) { ".exe" } else { "" }
    ));
    let mut cmd = Command::new("clang");
    cmd.args(["-std=c11", "-O2", "-I"]).arg(&dir);
    if cfg!(windows) {
        crate::runtime_helper::stage_win32_compat(&dir)?;
        let sqlite = slime_llvm::driver::find_sqlite_dir()
            .ok_or_else(|| "SLIME_SQLITE_DIR must point at a SQLite development kit on Windows".to_owned())?;
        cmd.arg(format!("-I{}", sqlite.display()));
        cmd.args(["-D_CRT_SECURE_NO_WARNINGS", "-I"])
            .arg(dir.join("win32-compat"));
        cmd.args([store_c, cap_c, main_c]);
        cmd.arg(sqlite.join("lib/sqlite3.lib"));
        cmd.args(["-lws2_32", "-o"]).arg(&tmp_bin);
    } else {
        cmd.args([store_c, cap_c, main_c]);
        cmd.args(["-lsqlite3", "-pthread", "-o"]).arg(&tmp_bin);
    }
    let out = cmd
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    fs::rename(&tmp_bin, &bin).map_err(|e| e.to_string())?;
    Ok(bin)
}
