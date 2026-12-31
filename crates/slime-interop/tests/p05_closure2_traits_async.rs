//! End-to-end and sanitizer tests for P05 closure2:
//! - real object-safe trait-object vtable bridges (`bridge_new` / `bridge_drop` / `invoke_*`)
//! - real concrete std & crate trait-impl shims (`Display`/`Debug`/`Default`/`Clone`/`PartialEq`/`Ord`)
//! - real `async_shims` with owned `Send` `Handle`, `OwnedString`, `Result<String, Handle>`,
//!   `Result<Handle, Handle>`, `on_done == NULL` leak prevention, and `!Send` rejection
//! - local `type_alias` expansion (`crate::Result<T>`), safe `AsRef<[u8]>`/`Display` monomorphization,
//!   closed struct-variant enums, and deep iterative JSON parsing (`depth > 256`).

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_interop::{bind_rust_crate_from_json, RustBindOptions};

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(label: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime_p05_c2_{label}_{}_{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir tmp");
        Self(dir)
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn rustc() -> String {
    std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned())
}

fn nightly_rustdoc() -> Option<String> {
    let list = Command::new("rustup")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["toolchain", "list"])
        .output()
        .ok()?;
    if !list.status.success()
        || !String::from_utf8_lossy(&list.stdout).lines().any(|l| {
            l.split_whitespace()
                .next()
                .is_some_and(|t| t == "nightly" || t.starts_with("nightly-"))
        })
    {
        return None;
    }
    let out = Command::new("rustup")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["which", "--toolchain", "nightly", "rustdoc"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let p = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !PathBuf::from(&p).is_file() {
        return None;
    }
    let ok_rustdoc = Command::new("rustdoc")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["+nightly", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    let ok_cargo = Command::new("cargo")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["+nightly", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    (ok_rustdoc && ok_cargo).then_some(p)
}

#[test]
fn deep_rustdoc_json_beyond_256_parses_cleanly() {
    // 400 nested arrays previously failed with "JSON nesting depth exceeded 256".
    let depth = 400usize;
    let mut nested = String::with_capacity(depth * 2 + 2);
    for _ in 0..depth {
        nested.push('[');
    }
    nested.push('0');
    for _ in 0..depth {
        nested.push(']');
    }
    let json = format!(
        r#"{{"format_version":62,"root":0,"crate_version":"0.1.0","index":{{"0":{{"name":"deep","visibility":"public","inner":{{"module":{{"items":[]}}}}}}}},"paths":{{}},"extra":{nested}}}"#
    );
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default())
        .expect("deep JSON (>256) must parse iteratively");
    assert_eq!(bound.report.crate_name, "deep");
    assert_eq!(bound.report.status, "diagnostics_only");
}

#[test]
fn live_trait_bridges_trait_impls_async_handles_monomorph_and_struct_enums_under_asan() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("c2_live");
    let src = tmp.0.join("lib.rs");
    fs::write(
        &src,
        r#"
#![allow(dead_code)]
use core::fmt;
use core::marker::PhantomData;

pub type AppResult<T> = Result<T, AppErr>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppErr {
    BadChar { c: char, index: usize },
    Empty,
}
impl fmt::Display for AppErr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppErr::BadChar { c, index } => write!(f, "bad:{c}@{index}"),
            AppErr::Empty => write!(f, "empty"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Score { pub pts: i32 }
impl fmt::Display for Score {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "pts={}", self.pts) }
}

pub trait Accum {
    fn add(&mut self, delta: i32);
    fn total(&self) -> i32;
    fn label_sum(&self, tag: &str, xs: &[i32]) -> i32;
}

pub trait Feedable {
    fn feed(&mut self, data: impl AsRef<[u8]>);
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DigestBox { bytes: usize }
impl Feedable for DigestBox {
    fn feed(&mut self, data: impl AsRef<[u8]>) {
        self.bytes += data.as_ref().len();
    }
}
impl DigestBox {
    pub fn count(&self) -> usize { self.bytes }
}

pub fn encode_bytes<T: AsRef<[u8]>>(data: T) -> String {
    let mut out = String::new();
    for b in data.as_ref() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub fn make_err_bad(c: char, index: usize) -> AppErr {
    AppErr::BadChar { c, index }
}
pub fn inspect_err(e: AppErr) -> usize {
    match e {
        AppErr::BadChar { c, index } => (c as usize) + index,
        AppErr::Empty => 0,
    }
}

pub struct Msg { body: String }
impl Msg {
    pub fn new(s: String) -> Self { Self { body: s } }
    pub async fn fetch_text(self) -> AppResult<String> {
        if self.body.is_empty() { Err(AppErr::Empty) } else { Ok(format!("ok:{}", self.body)) }
    }
}
impl fmt::Display for Msg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{}", self.body) }
}

pub struct Tok { id: i64 }
impl Tok {
    pub fn new(id: i64) -> Self { Self { id } }
    pub fn id(&self) -> i64 { self.id }
}
pub async fn make_tok_async(ok: bool, id: i64) -> Result<Tok, AppErr> {
    if ok { Ok(Tok::new(id)) } else { Err(AppErr::Empty) }
}
pub async fn consume_tok_async(t: Tok) -> Result<String, Tok> {
    if t.id >= 0 { Ok(format!("t:{}", t.id)) } else { Err(t) }
}

pub struct NotSend { _m: PhantomData<*mut ()> }
impl NotSend {
    pub fn new() -> Self { Self { _m: PhantomData } }
}
pub async fn bad_not_send(_n: NotSend) -> i32 { 1 }
pub fn unmapped_display<T: fmt::Debug>(_x: T) -> i32 { 0 }
"#,
    )
    .expect("write lib.rs");

    let st = Command::new(&rustdoc)
        .args(["--edition=2021", "--crate-type=lib", "--crate-name=c2_demo"])
        .arg(&src)
        .args(["-Z", "unstable-options", "--output-format", "json", "-o"])
        .arg(&tmp.0)
        .status()
        .expect("rustdoc c2_demo");
    assert!(st.success(), "rustdoc c2_demo failed");

    let json = fs::read_to_string(tmp.0.join("c2_demo.json")).expect("read json");
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default()).expect("bind c2_demo");
    let r = &bound.report;
    assert_eq!(r.wrapped_traits, 1, "expected Accum vtable bridge:\n{}", r.to_human());
    assert!(r.wrapped_trait_methods >= 10, "expected std+crate trait impls:\n{}", r.to_human());
    assert!(r.wrapped_async_fns >= 3, "expected fetch_text/make_tok_async/consume_tok_async:\n{}", r.to_human());
    assert!(!bound.shim_lib_rs.contains("slime_c2_demo_bad_not_send"), "!Send async handle must be rejected:\n{}", bound.shim_lib_rs);
    assert!(bound.report.skipped.iter().any(|s| s.name == "bad_not_send"), "{:?}", bound.report.skipped);
    assert!(bound.report.skipped.iter().any(|s| s.name == "unmapped_display"), "{:?}", bound.report.skipped);
    assert!(!bound.slime_lib.contains("// requires manual C trampoline"));
    assert!(!bound.slime_lib.contains("// Trait contract"));

    // Verify exact symbol bijection across lib.slime, audit.json, and shim_lib_rs.
    let mut shim_syms = std::collections::BTreeSet::new();
    for line in bound.shim_lib_rs.lines() {
        if let Some(rest) = line.trim().strip_prefix("#[no_mangle] pub extern \"C\" fn ") {
            if let Some(sym) = rest.split('(').next() {
                shim_syms.insert(sym.to_owned());
            }
        }
    }
    for line in bound.slime_lib.lines() {
        if let Some(rest) = line.trim().strip_prefix("extern \"c\" fn ") {
            let sym = rest.split('(').next().unwrap_or("");
            assert!(shim_syms.contains(sym), "lib.slime declares missing shim `{sym}`");
        }
    }
    for line in bound.audit_json.lines() {
        if let Some(rest) = line.trim().strip_prefix("\"name\": \"slime_c2_demo_") {
            let sym = format!("slime_c2_demo_{}", rest.split('"').next().unwrap_or(""));
            assert!(shim_syms.contains(&sym), "audit.json lists missing shim `{sym}`");
        }
    }

    // Syntax-check emitted Slime wrapper.
    let parsed = slime_syntax::parse(slime_diagnostics::FileId(0), &bound.slime_lib);
    assert!(parsed.diagnostics.is_empty(), "Slime syntax errors: {:?}", parsed.diagnostics);

    // Compile rlib + cdylib shim.
    let rc = rustc();
    let rlib = tmp.0.join("libc2_demo.rlib");
    assert!(
        Command::new(&rc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=c2_demo", "-o"])
            .arg(&rlib)
            .arg(&src)
            .status()
            .expect("rustc rlib")
            .success()
    );
    let shim_rs = tmp.0.join("shim.rs");
    fs::write(&shim_rs, &bound.shim_lib_rs).expect("write shim");
    let ext = if cfg!(target_os = "macos") { "dylib" } else { "so" };
    let dylib = tmp.0.join(format!("libc2_demo_slime_shim.{ext}"));
    let shim_out = Command::new(&rc)
        .args(["--edition=2021", "--crate-type=cdylib", "--crate-name=c2_demo_slime_shim", "--extern"])
        .arg(format!("c2_demo={}", rlib.display()))
        .arg("-o")
        .arg(&dylib)
        .arg(&shim_rs)
        .output()
        .expect("rustc cdylib");
    assert!(
        shim_out.status.success(),
        "c2_demo shim failed:\n{}\n---SHIM---\n{}",
        String::from_utf8_lossy(&shim_out.stderr),
        bound.shim_lib_rs
    );

    // Execute every new capability from C11 under ASan + LSan + UBSan (when clang/cc supports it).
    let driver = tmp.0.join("driver.c");
    fs::write(
        &driver,
        r#"
#include <assert.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

typedef void (*done_fn)(void*, int32_t, const uint8_t*, size_t);
typedef int32_t (*add_cb)(void*, int32_t);
typedef int32_t (*total_cb)(void*, int32_t*);
typedef int32_t (*label_cb)(void*, const uint8_t*, size_t, const int32_t*, size_t, int32_t*);
typedef void (*drop_cb)(void*);

extern void *slime_c2_demo_accum_bridge_new(void *ud, add_cb f0, total_cb f1, label_cb f2, drop_cb d, int32_t *st);
extern void slime_c2_demo_accum_bridge_drop(void *ptr);
extern int32_t slime_c2_demo_accum_invoke_add(void *obj, int32_t delta);
extern int32_t slime_c2_demo_accum_invoke_total(void *obj, int32_t *out);
extern int32_t slime_c2_demo_accum_invoke_label_sum(void *obj, const uint8_t *p, size_t n, const int32_t *xp, size_t xn, int32_t *out);

extern void *slime_c2_demo_digestbox_default(int32_t *st);
extern int32_t slime_c2_demo_digestbox_feed(void *self, const uint8_t *p, size_t n);
extern int32_t slime_c2_demo_digestbox_count(void *self, size_t *out);
extern void *slime_c2_demo_digestbox_clone(void *self, int32_t *st);
extern uint8_t *slime_c2_demo_digestbox_debug(void *self, size_t *olen, int32_t *st);
extern void slime_c2_demo_digestbox_drop(void *ptr);

extern int32_t slime_c2_demo_score_cmp(int32_t a, int32_t b, int32_t *out);
extern uint8_t *slime_c2_demo_score_display(int32_t a, size_t *olen, int32_t *st);

extern uint8_t *slime_c2_demo_encode_bytes(const uint8_t *p, size_t n, size_t *olen, int32_t *st);
extern int32_t slime_c2_demo_make_err_bad(uint32_t c, size_t idx, int32_t *tag, uint8_t *buf, size_t cap, size_t *len);
extern int32_t slime_c2_demo_inspect_err(int32_t tag, const uint8_t *ptr, size_t len, size_t *out);
extern uint8_t *slime_c2_demo_apperr_display(int32_t tag, const uint8_t *ptr, size_t len, size_t *olen, int32_t *st);
extern void slime_c2_demo_bytes_free(uint8_t *p, size_t n);

extern void *slime_c2_demo_msg_new(const uint8_t *p, size_t n, int32_t *st);
extern void slime_c2_demo_msg_drop(void *ptr);
extern int32_t slime_c2_demo_msg_fetch_text_start(void *self, const uint32_t *cancel, done_fn cb, void *ud);
extern void *slime_c2_demo_tok_new(int64_t id, int32_t *st);
extern int32_t slime_c2_demo_tok_id(void *self, int64_t *out);
extern void slime_c2_demo_tok_drop(void *ptr);
extern int32_t slime_c2_demo_make_tok_async_start(uint32_t ok, int64_t id, const uint32_t *cancel, done_fn cb, void *ud);
extern int32_t slime_c2_demo_consume_tok_async_start(void *t, const uint32_t *cancel, done_fn cb, void *ud);

struct AccumState { int32_t sum; int drops; int fail_next; };
static int32_t cb_add(void *ud, int32_t d) {
    struct AccumState *s = ud;
    if (s->fail_next) return 1;
    s->sum += d;
    return 0;
}
static int32_t cb_total(void *ud, int32_t *out) {
    struct AccumState *s = ud;
    *out = s->sum;
    return 0;
}
static int32_t cb_label(void *ud, const uint8_t *p, size_t n, const int32_t *xp, size_t xn, int32_t *out) {
    (void)ud; (void)p;
    int32_t acc = (int32_t)n;
    for (size_t i = 0; i < xn; i++) acc += xp[i];
    *out = acc;
    return 0;
}
static void cb_drop(void *ud) { ((struct AccumState*)ud)->drops++; }

static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t cv = PTHREAD_COND_INITIALIZER;
static int done_count = 0;
static int32_t last_status = -1;
static uint8_t last_buf[64];
static size_t last_len = 0;

static void on_done(void *ud, int32_t st, const uint8_t *p, size_t n) {
    (void)ud;
    pthread_mutex_lock(&mu);
    last_status = st;
    last_len = n < sizeof(last_buf) ? n : sizeof(last_buf);
    if (last_len > 0 && p) memcpy(last_buf, p, last_len);
    done_count++;
    pthread_cond_broadcast(&cv);
    pthread_mutex_unlock(&mu);
}
static void wait_for(int target) {
    pthread_mutex_lock(&mu);
    while (done_count < target) pthread_cond_wait(&cv, &mu);
    pthread_mutex_unlock(&mu);
}

int main(void) {
    int32_t st = -1;
    // 1. Trait-object vtable bridge (null-reject, dynamic invoke, panic containment, drop once).
    assert(slime_c2_demo_accum_bridge_new(NULL, NULL, cb_total, cb_label, cb_drop, &st) == NULL && st == 2);
    struct AccumState as = {0, 0, 0};
    void *acc = slime_c2_demo_accum_bridge_new(&as, cb_add, cb_total, cb_label, cb_drop, &st);
    assert(acc != NULL && st == 0);
    assert(slime_c2_demo_accum_invoke_add(acc, 10) == 0);
    assert(slime_c2_demo_accum_invoke_add(acc, 32) == 0);
    int32_t tot = 0;
    assert(slime_c2_demo_accum_invoke_total(acc, &tot) == 0 && tot == 42);
    int32_t vals[3] = {1, 2, 3};
    assert(slime_c2_demo_accum_invoke_label_sum(acc, (const uint8_t*)"hi", 2, vals, 3, &tot) == 0 && tot == 8);
    as.fail_next = 1;
    assert(slime_c2_demo_accum_invoke_add(acc, 5) == 16); // callback error trapped as SLIME_ABI_ERR_PANIC
    slime_c2_demo_accum_bridge_drop(acc);
    assert(as.drops == 1);

    // 2. Std + crate trait impl shims (Default, Feedable::feed(impl AsRef<[u8]>), Clone, Debug, Ord, Display).
    void *db = slime_c2_demo_digestbox_default(&st);
    assert(db != NULL && st == 0);
    assert(slime_c2_demo_digestbox_feed(db, (const uint8_t*)"hello", 5) == 0);
    void *db2 = slime_c2_demo_digestbox_clone(db, &st);
    assert(db2 != NULL && st == 0);
    size_t cnt = 0;
    assert(slime_c2_demo_digestbox_count(db2, &cnt) == 0 && cnt == 5);
    size_t olen = 0;
    uint8_t *dbg = slime_c2_demo_digestbox_debug(db2, &olen, &st);
    assert(st == 0 && olen > 0 && dbg != NULL);
    slime_c2_demo_bytes_free(dbg, olen);
    slime_c2_demo_digestbox_drop(db);
    slime_c2_demo_digestbox_drop(db2);

    int32_t ord = 99;
    assert(slime_c2_demo_score_cmp(1, 2, &ord) == 0 && ord == -1);
    assert(slime_c2_demo_score_cmp(5, 5, &ord) == 0 && ord == 0);
    assert(slime_c2_demo_score_cmp(9, 3, &ord) == 0 && ord == 1);
    uint8_t *sdisp = slime_c2_demo_score_display(7, &olen, &st);
    assert(st == 0 && olen == 5 && memcmp(sdisp, "pts=7", 5) == 0);
    slime_c2_demo_bytes_free(sdisp, olen);

    // 3. Monomorphized generic AsRef<[u8]> + closed struct-variant enum + Display.
    uint8_t *hx = slime_c2_demo_encode_bytes((const uint8_t*)"\x0a\xff", 2, &olen, &st);
    assert(st == 0 && olen == 4 && memcmp(hx, "0aff", 4) == 0);
    slime_c2_demo_bytes_free(hx, olen);
    int32_t tag = -1; uint8_t ebuf[32]; size_t elen = 0;
    assert(slime_c2_demo_make_err_bad('Z', 3, &tag, ebuf, sizeof(ebuf), &elen) == 0 && tag == 0);
    assert(slime_c2_demo_inspect_err(tag, ebuf, elen, &cnt) == 0 && cnt == ('Z' + 3));
    uint8_t *edisp = slime_c2_demo_apperr_display(tag, ebuf, elen, &olen, &st);
    assert(st == 0 && olen == 7 && memcmp(edisp, "bad:Z@3", 7) == 0);
    slime_c2_demo_bytes_free(edisp, olen);

    // 4. Async handle params, type_alias Result<String, AppErr>, Result<Handle, AppErr>, on_done == NULL safety.
    uint32_t live = 0;
    void *m = slime_c2_demo_msg_new((const uint8_t*)"hi", 2, &st);
    assert(m != NULL && st == 0);
    assert(slime_c2_demo_msg_fetch_text_start(m, &live, on_done, NULL) == 0);
    wait_for(1);
    assert(last_status == 0 && last_len == 6 && last_buf[0] == 1 && memcmp(last_buf + 1, "ok:hi", 5) == 0);

    // Handle-bearing async returns MUST reject on_done == NULL without consuming/leaking inputs.
    assert(slime_c2_demo_make_tok_async_start(1, 55, &live, NULL, NULL) == 2);
    // Result<Tok, AppErr> Ok -> extract Box<Tok>, verify on_done == NULL keeps tok alive, then consume.
    assert(slime_c2_demo_make_tok_async_start(1, 55, &live, on_done, NULL) == 0);
    wait_for(2);
    assert(last_status == 0 && last_len == 1 + sizeof(uintptr_t) && last_buf[0] == 1);
    uintptr_t raw_tok = 0;
    memcpy(&raw_tok, last_buf + 1, sizeof(raw_tok));
    void *tok = (void*)raw_tok;
    int64_t tid = 0;
    assert(slime_c2_demo_tok_id(tok, &tid) == 0 && tid == 55);
    assert(slime_c2_demo_consume_tok_async_start(tok, &live, NULL, NULL) == 2);
    assert(slime_c2_demo_tok_id(tok, &tid) == 0 && tid == 55);
    assert(slime_c2_demo_consume_tok_async_start(tok, &live, on_done, NULL) == 0);
    wait_for(3);
    assert(last_status == 0 && last_len == 5 && last_buf[0] == 1 && memcmp(last_buf + 1, "t:55", 4) == 0);

    // Result<String, Tok> Err -> extract returned Tok and drop cleanly (zero leak!).
    void *neg = slime_c2_demo_tok_new(-9, &st);
    assert(neg != NULL && st == 0);
    assert(slime_c2_demo_consume_tok_async_start(neg, &live, on_done, NULL) == 0);
    wait_for(4);
    assert(last_status == 0 && last_len == 1 + sizeof(uintptr_t) && last_buf[0] == 0);
    memcpy(&raw_tok, last_buf + 1, sizeof(raw_tok));
    slime_c2_demo_tok_drop((void*)raw_tok);

    printf("P05_C2_LIVE_OK\n");
    return 0;
}
"#,
    )
    .expect("write driver.c");

    let exe = tmp.0.join("driver_asan");
    let cc_out = Command::new("clang")
        .args([
            "-std=c11",
            "-O1",
            "-g",
            "-pthread",
            "-fsanitize=address,undefined",
            "-fno-omit-frame-pointer",
            "-fno-sanitize-recover=all",
            "-o",
        ])
        .arg(&exe)
        .arg(&driver)
        .arg(&dylib)
        .arg(format!("-Wl,-rpath,{}", tmp.0.display()))
        .output()
        .expect("clang driver");
    assert!(
        cc_out.status.success(),
        "clang ASan build failed:\n{}",
        String::from_utf8_lossy(&cc_out.stderr)
    );
    let run = Command::new(&exe)
        .env("ASAN_OPTIONS", "detect_leaks=1:halt_on_error=1")
        .env("UBSAN_OPTIONS", "print_stacktrace=1:halt_on_error=1")
        .output()
        .expect("run driver_asan");
    assert!(
        run.status.success() && String::from_utf8_lossy(&run.stdout).contains("P05_C2_LIVE_OK"),
        "driver_asan failed ({}):\nstdout={}\nstderr={}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn round1_review_regressions_where_predicates_not_send_ret_and_handle_preservation() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("c2_r1_rev");
    let src = tmp.0.join("lib.rs");
    fs::write(
        &src,
        r#"
#![allow(dead_code)]
use core::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

// Defect #1: non-dyn-compatible / bounded `where` traits must NOT emit vtable bridges.
pub trait WhereSelfSized where Self: Sized { fn f(&self) -> i32; }
pub trait WhereSelfClone { fn f(&self) -> i32 where Self: Clone; }
pub trait WhereSelfDebug where Self: core::fmt::Debug { fn f(&self) -> i32; }
pub trait OkTrait { fn ping(&self) -> i32; }

// Defect #2: `!Send` async return handles must NOT be emitted across threads.
pub struct NotSendPhantom { _m: PhantomData<*mut ()> }
pub struct NotSendRc { _r: Rc<i32> }
pub struct NotSendRaw { _p: *mut u8 }
pub async fn bad_ret_phantom() -> NotSendPhantom { NotSendPhantom { _m: PhantomData } }
pub async fn bad_ret_rc() -> NotSendRc { NotSendRc { _r: Rc::new(1) } }
pub async fn bad_ret_raw() -> NotSendRaw { NotSendRaw { _p: core::ptr::null_mut() } }
pub async fn bad_ret_res_rc() -> Result<i32, NotSendRc> { Ok(1) }
pub async fn bad_ret_opt_phantom() -> Option<NotSendPhantom> { None }

// Defect #3: pre-cancelled and queue-full sync errors must NOT consume/drop `ByValue` handles.
pub static DROPS: AtomicUsize = AtomicUsize::new(0);
pub struct TrackTok { id: i64 }
impl TrackTok {
    pub fn new(id: i64) -> Self { Self { id } }
    pub fn id(&self) -> i64 { self.id }
}
impl Drop for TrackTok {
    fn drop(&mut self) { DROPS.fetch_add(1, Ordering::AcqRel); }
}
pub fn drops_count() -> usize { DROPS.load(Ordering::Acquire) }
pub async fn consume_track(t: TrackTok) -> i64 { t.id }
pub fn hold_worker_gate() -> usize {
    static GATE: std::sync::OnceLock<Arc<Barrier>> = std::sync::OnceLock::new();
    let b = GATE.get_or_init(|| Arc::new(Barrier::new(2)));
    let _ = b.wait();
    1
}
pub async fn slow_block() -> i32 {
    let _ = hold_worker_gate();
    thread::yield_now();
    7
}
"#,
    )
    .expect("write lib.rs");

    assert!(
        Command::new(&rustdoc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=c2_r1"])
            .arg(&src)
            .args(["-Z", "unstable-options", "--output-format", "json", "-o"])
            .arg(&tmp.0)
            .status()
            .expect("rustdoc c2_r1")
            .success()
    );
    let json = fs::read_to_string(tmp.0.join("c2_r1.json")).expect("read json");
    let bound = bind_rust_crate_from_json(
        &json,
        &RustBindOptions { max_workers: 1, max_queue: 1, ..Default::default() },
    )
    .expect("bind c2_r1");

    // #1: only OkTrait gets a bridge.
    assert_eq!(bound.report.wrapped_traits, 1, "{}", bound.report.to_human());
    for bad in ["WhereSelfSized", "WhereSelfClone", "WhereSelfDebug"] {
        assert!(
            !bound.shim_lib_rs.contains(&format!("dyn c2_r1::{bad}")),
            "non-dyn-compatible trait `{bad}` leaked:\n{}",
            bound.shim_lib_rs
        );
    }

    // #2: all `!Send` async returns rejected.
    for bad in [
        "bad_ret_phantom",
        "bad_ret_rc",
        "bad_ret_raw",
        "bad_ret_res_rc",
        "bad_ret_opt_phantom",
    ] {
        assert!(
            !bound.shim_lib_rs.contains(&format!("slime_c2_r1_{bad}")),
            "`!Send` async return `{bad}` leaked:\n{}",
            bound.shim_lib_rs
        );
    }

    // Compile rlib + cdylib shim (fails with E0038/E0277 if #1 regressed).
    let rc = rustc();
    let rlib = tmp.0.join("libc2_r1.rlib");
    assert!(
        Command::new(&rc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=c2_r1", "-o"])
            .arg(&rlib)
            .arg(&src)
            .status()
            .expect("rustc rlib")
            .success()
    );
    let shim_rs = tmp.0.join("shim.rs");
    fs::write(&shim_rs, &bound.shim_lib_rs).expect("write shim");
    let ext = if cfg!(target_os = "macos") { "dylib" } else { "so" };
    let dylib = tmp.0.join(format!("libc2_r1_slime_shim.{ext}"));
    let shim_out = Command::new(&rc)
        .args(["--edition=2021", "--crate-type=cdylib", "--crate-name=c2_r1_slime_shim", "--extern"])
        .arg(format!("c2_r1={}", rlib.display()))
        .arg("-o")
        .arg(&dylib)
        .arg(&shim_rs)
        .output()
        .expect("rustc cdylib");
    assert!(
        shim_out.status.success(),
        "c2_r1 shim failed:\n{}",
        String::from_utf8_lossy(&shim_out.stderr)
    );

    // #3: live C11 ASan/LSan check that pre-cancelled & queue-full return error WITHOUT dropping TrackTok!
    let driver = tmp.0.join("driver.c");
    fs::write(
        &driver,
        r#"
#include <assert.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <time.h>

typedef void (*done_fn)(void*, int32_t, const uint8_t*, size_t);
extern void *slime_c2_r1_tracktok_new(int64_t id, int32_t *st);
extern int32_t slime_c2_r1_tracktok_id(void *self, int64_t *out);
extern void slime_c2_r1_tracktok_drop(void *ptr);
extern int32_t slime_c2_r1_drops_count(size_t *out);
extern int32_t slime_c2_r1_consume_track_start(void *t, const uint32_t *cancel, done_fn cb, void *ud);
extern int32_t slime_c2_r1_slow_block_start(const uint32_t *cancel, done_fn cb, void *ud);
extern int32_t slime_c2_r1_hold_worker_gate(size_t *out);

static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t cv = PTHREAD_COND_INITIALIZER;
static int done_cnt = 0;
static void on_done(void *ud, int32_t st, const uint8_t *p, size_t n) {
    (void)ud; (void)st; (void)p; (void)n;
    pthread_mutex_lock(&mu); done_cnt++; pthread_cond_broadcast(&cv); pthread_mutex_unlock(&mu);
}

int main(void) {
    int32_t st = -1; size_t drops = 0; int64_t id = 0;
    uint32_t cancelled = 1, live = 0;

    // Pre-cancelled must return SLIME_ABI_ERR_CANCELLED (13) with drops == 0 and tok still valid!
    void *tok = slime_c2_r1_tracktok_new(42, &st);
    assert(tok && st == 0);
    assert(slime_c2_r1_consume_track_start(tok, &cancelled, on_done, NULL) == 13);
    assert(slime_c2_r1_drops_count(&drops) == 0 && drops == 0);
    assert(slime_c2_r1_tracktok_id(tok, &id) == 0 && id == 42);

    // Hold the single worker at the barrier, fill max_queue=1, verify QueueFull (15) preserves tok!
    assert(slime_c2_r1_slow_block_start(&live, on_done, NULL) == 0);
    struct timespec ts = { 0, 50000000L };
    nanosleep(&ts, NULL);
    void *filler = slime_c2_r1_tracktok_new(1, &st);
    assert(filler && st == 0);
    assert(slime_c2_r1_consume_track_start(filler, &live, on_done, NULL) == 0);
    // Queue is now full (cap=1): sync error 15 MUST NOT consume/drop tok!
    assert(slime_c2_r1_consume_track_start(tok, &live, on_done, NULL) == 15);
    assert(slime_c2_r1_drops_count(&drops) == 0 && drops == 0);
    assert(slime_c2_r1_tracktok_id(tok, &id) == 0 && id == 42);

    // Release gate and wait for slow_block + filler to drain, then consume tok cleanly once!
    size_t gate_out = 0;
    assert(slime_c2_r1_hold_worker_gate(&gate_out) == 0 && gate_out == 1);
    pthread_mutex_lock(&mu);
    while (done_cnt < 2) pthread_cond_wait(&cv, &mu);
    pthread_mutex_unlock(&mu);
    assert(slime_c2_r1_consume_track_start(tok, &live, on_done, NULL) == 0);
    pthread_mutex_lock(&mu);
    while (done_cnt < 3) pthread_cond_wait(&cv, &mu);
    pthread_mutex_unlock(&mu);
    assert(slime_c2_r1_drops_count(&drops) == 0 && drops == 2);
    printf("C2_R1_REV_OK\n");
    return 0;
}
"#,
    )
    .expect("write driver.c");
    let exe = tmp.0.join("driver_asan");
    assert!(
        Command::new("clang")
            .args([
                "-std=c11", "-O1", "-g", "-pthread",
                "-fsanitize=address,undefined", "-fno-omit-frame-pointer", "-fno-sanitize-recover=all",
                "-o",
            ])
            .arg(&exe)
            .arg(&driver)
            .arg(&dylib)
            .arg(format!("-Wl,-rpath,{}", tmp.0.display()))
            .status()
            .expect("clang driver")
            .success()
    );
    let run = Command::new(&exe)
        .env("ASAN_OPTIONS", "detect_leaks=1:halt_on_error=1")
        .env("UBSAN_OPTIONS", "print_stacktrace=1:halt_on_error=1")
        .output()
        .expect("run driver_asan");
    assert!(
        run.status.success() && String::from_utf8_lossy(&run.stdout).contains("C2_R1_REV_OK"),
        "c2_r1 driver_asan failed ({}):\nstdout={}\nstderr={}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}
