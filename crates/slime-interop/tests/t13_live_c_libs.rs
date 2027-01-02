//! T13 Phase B live C library binding, `@linear` lifecycle enforcement, `E0221` trust gating,
//! `dlopen`/`dlsym` execution (system `libsqlite3`, system `zlib`, C11-compiled SDL3 ABI fixture),
//! and `.slimerun` `boundary_tainted` fidelity verification.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_interop::{bind_header_to_package, AuditFidelity, BindOptions};

fn temp_dir(label: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!(
        "slime_t13b_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct CleanDir(PathBuf);
impl Drop for CleanDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slime_bin() -> Option<PathBuf> {
    if let Some(p) = env::var_os("SLIME_BIN") {
        let path = PathBuf::from(p);
        if path.is_file() {
            return Some(path);
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for rel in ["target/release/slime", "target/debug/slime"] {
        let p = root.join(rel);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

fn macos_sdk_include(name: &str) -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = Command::new("xcrun").arg("--show-sdk-path").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let sdk = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let p = PathBuf::from(sdk).join("usr/include").join(name);
    p.exists().then_some(p)
}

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

fn run_c11_dlopen_harness(label: &str, c_src: &str, extra_flags: &[&str]) {
    let dir = CleanDir(temp_dir(label));
    let src = dir.0.join("harness.c");
    let bin = dir.0.join(if cfg!(windows) { "harness.exe" } else { "harness" });
    fs::write(&src, c_src).expect("write harness.c");
    let mut cmd = Command::new("clang");
    cmd.args(["-Wall", "-Wextra", "-Werror", "-std=c11", "-O2"]);
    cmd.args(extra_flags);
    cmd.arg(&src).arg("-o").arg(&bin);
    let comp = cmd.output().expect("run clang");
    assert!(
        comp.status.success(),
        "{label} clang failed:\n{}",
        String::from_utf8_lossy(&comp.stderr)
    );
    let run = Command::new(&bin).output().expect("run harness");
    assert!(
        run.status.success(),
        "{label} harness failed (rc={:?}):\nstdout={}\nstderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

fn run_slime_check(pkg_or_file: &Path) -> (bool, String) {
    let Some(bin) = slime_bin() else {
        panic!("slime binary missing; build `cargo build --release -p slime-cli` first");
    };
    let out = Command::new(bin)
        .arg("check")
        .arg(pkg_or_file)
        .output()
        .expect("run slime check");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), combined)
}

#[test]
fn t13_live_sqlite3_bind_linear_e0221_and_dlopen_lifecycle() {
    let Some(header) = macos_sdk_include("sqlite3.h") else {
        eprintln!("skipping live sqlite3 test: SDK header unavailable");
        return;
    };
    let dir = CleanDir(temp_dir("sqlite3"));
    let pkg_dir = dir.0.join("sqlite3_sys");
    let mut opts = BindOptions::new(&header, "sqlite3_sys", &pkg_dir);
    opts.link_lib = Some("sqlite3".to_owned());
    let res = bind_header_to_package(&opts).expect("bind sqlite3.h");

    // #105 fix: @linear wrappers emit view self, mut self, and take self destructuring.
    assert!(res.slime_source.contains("pub fn from_raw(raw: MutPtr<sqlite3>) -> Sqlite3Handle"));
    assert!(res.slime_source.contains("pub fn as_ptr(self) -> MutPtr<sqlite3>"));
    assert!(res.slime_source.contains("pub fn replace_raw(mut self, next: MutPtr<sqlite3>) -> MutPtr<sqlite3>"));
    assert!(res.slime_source.contains("let Sqlite3Handle { raw } = self"));
    assert!(res.slime_source.contains("let Sqlite3StmtHandle { raw } = self"));
    assert!(res.slime_source.contains("sqlite3_finalize(raw)"));

    // .slimerun fidelity classification on MutPtr<T> C APIs.
    let pkg_audit = &res.audit.trusted_packages[0];
    let open_sym = pkg_audit
        .symbols
        .iter()
        .find(|s| s.name == "sqlite3_open")
        .expect("sqlite3_open in audit");
    assert_eq!(open_sym.fidelity, AuditFidelity::BoundaryTainted);
    assert_eq!(open_sym.fidelity.as_str(), "boundary_tainted");

    // Prove generated @linear handle pattern passes slime check when consumed and triggers
    // E_LINEAR_UNCONSUMED when a statement handle is abandoned on early return.
    let ok_src = r#"
@linear
pub struct Sqlite3StmtHandle { raw: i64 }
impl Sqlite3StmtHandle {
    pub fn from_raw(raw: i64) -> Sqlite3StmtHandle { Sqlite3StmtHandle { raw } }
    pub fn as_ptr(self) -> i64 { self.raw }
    pub fn replace_raw(mut self, next: i64) -> i64 { let prev = self.raw; self.raw = next; prev }
    pub fn close(take self) -> i32 {
        let Sqlite3StmtHandle { raw } = self
        let _ = raw
        0
    }
}
pub fn ok_flow() -> i32 {
    let mut s = Sqlite3StmtHandle.from_raw(42i64)
    let _p = s.as_ptr()
    let _old = s.replace_raw(43i64)
    s.close()
}
"#;
    let ok_file = dir.0.join("stmt_ok.slime");
    fs::write(&ok_file, ok_src).expect("write ok");
    let (ok, diag) = run_slime_check(&ok_file);
    assert!(ok, "expected @linear wrapper to pass slime check:\n{diag}");

    let leak_src = format!(
        "{ok_src}\npub fn bad_leak(abort: bool) -> i32 {{\n    let s = Sqlite3StmtHandle.from_raw(7i64)\n    if abort {{ return -1 }}\n    s.close()\n}}\n"
    );
    let leak_file = dir.0.join("stmt_leak.slime");
    fs::write(&leak_file, leak_src).expect("write leak");
    let (leak_ok, leak_diag) = run_slime_check(&leak_file);
    assert!(!leak_ok, "expected unfinalized sqlite3_stmt to fail");
    assert!(
        leak_diag.contains("E_LINEAR_UNCONSUMED"),
        "expected E_LINEAR_UNCONSUMED, got:\n{leak_diag}"
    );

    // Prove untrusted consumer depending on trusted sqlite3_sys fails with E0221.
    let consumer = dir.0.join("consumer");
    fs::create_dir_all(consumer.join("src")).expect("mkdir consumer");
    fs::write(
        consumer.join("slime.toml"),
        format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[lib]\npath = \"src/lib.slime\"\n[dependencies]\nsqlite3_sys = {{ path = \"{}\", capabilities = [] }}\n",
            pkg_dir.display().to_string().replace('\\', "/")
        ),
    )
    .expect("write consumer toml");
    fs::write(consumer.join("src/lib.slime"), "pub fn ok() -> i32 { 0 }\n").expect("write lib");
    let (c_ok, c_diag) = run_slime_check(&consumer);
    assert!(!c_ok, "untrusted consumer must be blocked from trusted sqlite3_sys");
    assert!(
        c_diag.contains("E0221") || c_diag.contains("trusted"),
        "expected E0221/trusted error, got:\n{c_diag}"
    );

    // Live dlopen/dlsym execution against system libsqlite3.dylib.
    let c_harness = r#"
#include <assert.h>
#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

typedef struct sqlite3 sqlite3;
typedef struct sqlite3_stmt sqlite3_stmt;

int main(void) {
    void *lib = dlopen("/usr/lib/libsqlite3.dylib", RTLD_LAZY);
    assert(lib != NULL);
    int (*open_fn)(const char *, sqlite3 **) = NULL;
    int (*exec_fn)(sqlite3 *, const char *, void *, void *, char **) = NULL;
    int (*prep_fn)(sqlite3 *, const char *, int, sqlite3_stmt **, const char **) = NULL;
    int (*step_fn)(sqlite3_stmt *) = NULL;
    int (*col_int_fn)(sqlite3_stmt *, int) = NULL;
    const unsigned char *(*col_txt_fn)(sqlite3_stmt *, int) = NULL;
    int (*fin_fn)(sqlite3_stmt *) = NULL;
    int (*close_fn)(sqlite3 *) = NULL;
    *(void **)(&open_fn) = dlsym(lib, "sqlite3_open");
    *(void **)(&exec_fn) = dlsym(lib, "sqlite3_exec");
    *(void **)(&prep_fn) = dlsym(lib, "sqlite3_prepare_v2");
    *(void **)(&step_fn) = dlsym(lib, "sqlite3_step");
    *(void **)(&col_int_fn) = dlsym(lib, "sqlite3_column_int");
    *(void **)(&col_txt_fn) = dlsym(lib, "sqlite3_column_text");
    *(void **)(&fin_fn) = dlsym(lib, "sqlite3_finalize");
    *(void **)(&close_fn) = dlsym(lib, "sqlite3_close");
    assert(open_fn && exec_fn && prep_fn && step_fn && col_int_fn && col_txt_fn && fin_fn && close_fn);

    sqlite3 *db = NULL;
    assert(open_fn(":memory:", &db) == 0 && db != NULL);
    assert(exec_fn(db, "CREATE TABLE items(id INTEGER, name TEXT); INSERT INTO items VALUES(42, 'slime');", NULL, NULL, NULL) == 0);
    sqlite3_stmt *stmt = NULL;
    assert(prep_fn(db, "SELECT id, name FROM items;", -1, &stmt, NULL) == 0 && stmt != NULL);
    assert(step_fn(stmt) == 100); /* SQLITE_ROW */
    assert(col_int_fn(stmt, 0) == 42);
    assert(strcmp((const char *)col_txt_fn(stmt, 1), "slime") == 0);
    assert(fin_fn(stmt) == 0);
    assert(close_fn(db) == 0);
    dlclose(lib);
    printf("SQLITE3_DLOPEN_OK\n");
    return 0;
}
"#;
    run_c11_dlopen_harness("sqlite3_dlopen", c_harness, &[]);
}

#[test]
fn t13_live_zlib_bind_and_dlopen_round_trip() {
    let Some(header) = macos_sdk_include("zlib.h") else {
        eprintln!("skipping live zlib test: SDK header unavailable");
        return;
    };
    let dir = CleanDir(temp_dir("zlib"));
    let pkg_dir = dir.0.join("zlib_sys");
    let mut opts = BindOptions::new(&header, "zlib_sys", &pkg_dir);
    opts.link_lib = Some("z".to_owned());
    let res = bind_header_to_package(&opts).expect("bind zlib.h");
    assert!(res.slime_source.contains("pub fn compress2("));
    assert!(res.slime_source.contains("pub fn uncompress("));
    assert!(res.slime_source.contains("pub fn crc32("));

    let pkg_audit = &res.audit.trusted_packages[0];
    let comp_sym = pkg_audit
        .symbols
        .iter()
        .find(|s| s.name == "compress2")
        .expect("compress2 audit");
    assert_eq!(comp_sym.fidelity, AuditFidelity::BoundaryTainted);

    let c_harness = r#"
#include <assert.h>
#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

int main(void) {
    void *lib = dlopen("/usr/lib/libz.dylib", RTLD_LAZY);
    assert(lib != NULL);
    int (*compress2_fn)(uint8_t *, unsigned long *, const uint8_t *, unsigned long, int) = NULL;
    int (*uncompress_fn)(uint8_t *, unsigned long *, const uint8_t *, unsigned long) = NULL;
    unsigned long (*crc32_fn)(unsigned long, const uint8_t *, unsigned int) = NULL;
    *(void **)(&compress2_fn) = dlsym(lib, "compress2");
    *(void **)(&uncompress_fn) = dlsym(lib, "uncompress");
    *(void **)(&crc32_fn) = dlsym(lib, "crc32");
    assert(compress2_fn && uncompress_fn && crc32_fn);

    const uint8_t *vec = (const uint8_t *)"123456789";
    assert(crc32_fn(0UL, vec, 9U) == 0xcbf43926UL);

    const char *msg = "slime-v0.5-live-zlib-compress2-uncompress-round-trip-payload!";
    unsigned long msg_len = (unsigned long)strlen(msg);
    uint8_t zbuf[256];
    unsigned long zlen = sizeof(zbuf);
    assert(compress2_fn(zbuf, &zlen, (const uint8_t *)msg, msg_len, 6) == 0);
    uint8_t out[256];
    unsigned long out_len = sizeof(out);
    assert(uncompress_fn(out, &out_len, zbuf, zlen) == 0);
    assert(out_len == msg_len && memcmp(out, msg, msg_len) == 0);
    dlclose(lib);
    printf("ZLIB_DLOPEN_OK\n");
    return 0;
}
"#;
    run_c11_dlopen_harness("zlib_dlopen", c_harness, &[]);
}

#[test]
fn t13_live_sdl3_abi_fixture_linear_and_dlopen() {
    let dir = CleanDir(temp_dir("sdl3_fixture"));
    let hdr = dir.0.join("SDL3_fixture.h");
    let cfile = dir.0.join("SDL3_fixture.c");
    let dylib = dir.0.join(if cfg!(target_os = "macos") {
        "libSDL3_fixture.dylib"
    } else if cfg!(windows) {
        "SDL3_fixture.dll"
    } else {
        "libSDL3_fixture.so"
    });
    let hdr_src = r#"
#ifndef SDL3_FIXTURE_H
#define SDL3_FIXTURE_H
#include <stdint.h>
typedef struct SDL_Window SDL_Window;
typedef struct SDL_Renderer SDL_Renderer;
SDL_Window *SDL_CreateWindow(const char *title, int w, int h, uint64_t flags);
SDL_Renderer *SDL_CreateRenderer(SDL_Window *win, const char *name);
int SDL_RenderClear(SDL_Renderer *ren);
void SDL_DestroyRenderer(SDL_Renderer *ren);
void SDL_DestroyWindow(SDL_Window *win);
int SDL_FixtureActiveCount(void);
#endif
"#;
    let c_src = r#"
#include "SDL3_fixture.h"
#include <stdlib.h>
struct SDL_Window { int w; int h; };
struct SDL_Renderer { SDL_Window *win; int clears; };
static int g_active = 0;
SDL_Window *SDL_CreateWindow(const char *title, int w, int h, uint64_t flags) {
    (void)title; (void)flags;
    SDL_Window *win = (SDL_Window *)calloc(1, sizeof(SDL_Window));
    if (!win) return NULL;
    win->w = w; win->h = h; g_active++;
    return win;
}
SDL_Renderer *SDL_CreateRenderer(SDL_Window *win, const char *name) {
    (void)name;
    SDL_Renderer *r = (SDL_Renderer *)calloc(1, sizeof(SDL_Renderer));
    if (!r) return NULL;
    r->win = win; g_active++;
    return r;
}
int SDL_RenderClear(SDL_Renderer *ren) {
    if (!ren || !ren->win) return -1;
    ren->clears++;
    return ren->clears;
}
void SDL_DestroyRenderer(SDL_Renderer *ren) {
    if (ren) { free(ren); g_active--; }
}
void SDL_DestroyWindow(SDL_Window *win) {
    if (win) { free(win); g_active--; }
}
int SDL_FixtureActiveCount(void) { return g_active; }
"#;
    fs::write(&hdr, hdr_src).expect("write hdr");
    fs::write(&cfile, c_src).expect("write c");
    let mut build_cmd = Command::new("clang");
    build_cmd.args(["-Wall", "-Wextra", "-Werror", "-std=c11", "-shared"]);
    if !cfg!(windows) {
        build_cmd.arg("-fPIC");
    } else {
        for export in [
            "SDL_CreateWindow",
            "SDL_CreateRenderer",
            "SDL_RenderClear",
            "SDL_DestroyRenderer",
            "SDL_DestroyWindow",
            "SDL_FixtureActiveCount",
        ] {
            build_cmd.arg(format!("-Wl,/export:{export}"));
        }
        let implib = dir.0.join("SDL3_fixture.lib");
        build_cmd.arg(format!("-Wl,/implib:{}", implib.display()));
    }
    let build = build_cmd
        .arg(&cfile)
        .arg("-o")
        .arg(&dylib)
        .output()
        .expect("build sdl3 dylib");
    assert!(
        build.status.success(),
        "build sdl3 fixture failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );

    let pkg_dir = dir.0.join("sdl3_sys");
    let mut opts = BindOptions::new(&hdr, "sdl3_sys", &pkg_dir);
    opts.link_lib = Some("SDL3_fixture".to_owned());
    let res = bind_header_to_package(&opts).expect("bind SDL3_fixture.h");
    let win_h = res
        .header
        .linear_handles
        .iter()
        .find(|h| h.handle_type == "SDL_Window" && h.destructor == "SDL_DestroyWindow")
        .expect("SDL_Window linear handle");
    let ren_h = res
        .header
        .linear_handles
        .iter()
        .find(|h| h.handle_type == "SDL_Renderer" && h.destructor == "SDL_DestroyRenderer")
        .expect("SDL_Renderer linear handle");
    assert!(res.slime_source.contains(&format!("let {} {{ raw }} = self", win_h.wrapper_name)));
    assert!(res.slime_source.contains(&format!("let {} {{ raw }} = self", ren_h.wrapper_name)));

    let ren_clear = res.audit.trusted_packages[0]
        .symbols
        .iter()
        .find(|s| s.name == "SDL_RenderClear")
        .expect("SDL_RenderClear audit");
    assert_eq!(ren_clear.fidelity, AuditFidelity::BoundaryTainted);

    let c_harness = format!(
        r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#if defined(_WIN32)
#include <windows.h>
typedef HMODULE slime_dso_t;
static slime_dso_t slime_dso_open(const char *path) {{ return LoadLibraryA(path); }}
static void *slime_dso_symbol(slime_dso_t lib, const char *name) {{ return (void *)GetProcAddress(lib, name); }}
static void slime_dso_close(slime_dso_t lib) {{ FreeLibrary(lib); }}
#else
#include <dlfcn.h>
typedef void *slime_dso_t;
static slime_dso_t slime_dso_open(const char *path) {{ return dlopen(path, RTLD_LAZY); }}
static void *slime_dso_symbol(slime_dso_t lib, const char *name) {{ return dlsym(lib, name); }}
static void slime_dso_close(slime_dso_t lib) {{ dlclose(lib); }}
#endif
typedef struct SDL_Window SDL_Window;
typedef struct SDL_Renderer SDL_Renderer;
int main(void) {{
    slime_dso_t lib = slime_dso_open("{}");
    assert(lib != NULL);
    SDL_Window *(*create_win)(const char *, int, int, uint64_t) = NULL;
    SDL_Renderer *(*create_ren)(SDL_Window *, const char *) = NULL;
    int (*clear_fn)(SDL_Renderer *) = NULL;
    void (*destroy_ren)(SDL_Renderer *) = NULL;
    void (*destroy_win)(SDL_Window *) = NULL;
    int (*active_fn)(void) = NULL;
    *(void **)(&create_win) = slime_dso_symbol(lib, "SDL_CreateWindow");
    *(void **)(&create_ren) = slime_dso_symbol(lib, "SDL_CreateRenderer");
    *(void **)(&clear_fn) = slime_dso_symbol(lib, "SDL_RenderClear");
    *(void **)(&destroy_ren) = slime_dso_symbol(lib, "SDL_DestroyRenderer");
    *(void **)(&destroy_win) = slime_dso_symbol(lib, "SDL_DestroyWindow");
    *(void **)(&active_fn) = slime_dso_symbol(lib, "SDL_FixtureActiveCount");
    assert(create_win && create_ren && clear_fn && destroy_ren && destroy_win && active_fn);
    SDL_Window *w = create_win("slime", 800, 600, 0);
    SDL_Renderer *r = create_ren(w, "metal");
    assert(active_fn() == 2);
    assert(clear_fn(r) == 1);
    assert(clear_fn(r) == 2);
    destroy_ren(r);
    destroy_win(w);
    assert(active_fn() == 0);
    slime_dso_close(lib);
    printf("SDL3_FIXTURE_OK\n");
    return 0;
}}
"#,
        c_string(&dylib.to_string_lossy())
    );
    run_c11_dlopen_harness("sdl3_dlopen", &c_harness, &[]);
}
