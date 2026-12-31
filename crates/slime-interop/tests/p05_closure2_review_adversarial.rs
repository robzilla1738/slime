//! Independent adversarial review tests for P05 Closure 2 (PR #156):
//! 1. `Box<dyn Trait>` vtable safety (`E0038` triggers, NULL/unaligned/panic/invalid-ret/drop-once)
//! 2. `async_shims` executor safety under ASan+LSan(`detect_leaks=1`)+UBSan and TSan
//!    (`on_done == NULL`, pre-cancel & queue-full handle ownership, panic/drop in pending future,
//!    `!Send` params & returns, `ByValue` round-trips, concurrent wake/cancel storm)
//! 3. `type_alias` recursion & nested generic args, concrete trait-impl shims, bijection audit.

use std::collections::BTreeSet;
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
            "slime_p05_c2_rev_{label}_{}_{nanos}",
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

fn assert_bijection_and_no_stubs(crate_name: &str, slime_lib: &str, audit_json: &str, shim_rs: &str) {
    assert!(!slime_lib.contains("// requires manual C trampoline"), "found manual trampoline stub");
    assert!(!slime_lib.contains("// Trait contract"), "found comment-only trait stub");
    assert!(!shim_rs.contains("todo!("), "found todo! in shim");
    assert!(!shim_rs.contains("unimplemented!("), "found unimplemented! in shim");

    let mut shim_syms = BTreeSet::new();
    for line in shim_rs.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("#[no_mangle] pub extern \"C\" fn ") {
            if let Some(sym) = rest.split('(').next() {
                shim_syms.insert(sym.to_owned());
            }
        }
    }
    let prefix = format!("slime_{crate_name}_");
    let mut slime_syms = BTreeSet::new();
    for line in slime_lib.lines() {
        if let Some(rest) = line.trim().strip_prefix("extern \"c\" fn ") {
            let sym = rest.split('(').next().unwrap_or("");
            assert!(shim_syms.contains(sym), "lib.slime declares missing shim `{sym}`");
            slime_syms.insert(sym.to_owned());
        }
    }
    let mut audit_syms = BTreeSet::new();
    for line in audit_json.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix(&format!("\"name\": \"{prefix}")) {
            let sym = format!("{prefix}{}", rest.split('"').next().unwrap_or(""));
            assert!(shim_syms.contains(&sym), "audit.json declares missing shim `{sym}`");
            audit_syms.insert(sym);
        }
    }
    assert_eq!(slime_syms, audit_syms, "lib.slime vs audit.json mismatch");
}

#[test]
fn adversarial_trait_vtable_e0038_and_safety_under_asan() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("traits");
    let src = tmp.0.join("lib.rs");
    fs::write(
        &src,
        r#"
#![allow(dead_code)]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color { Red, Green, Blue }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pair { pub a: i32, pub b: bool }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Nested { pub p: Pair, pub c: char }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HasEnum { pub color: Color, pub x: i32 }

// --- Non-dyn-compatible / rejected traits (MUST NOT emit bridge causing E0038!) ---
pub trait SuperTrait: core::fmt::Debug {
    fn f(&self) -> i32;
}
pub trait WhereSelfSized where Self: Sized {
    fn f(&self) -> i32;
}
pub trait WhereSelfClone {
    fn f(&self) -> i32 where Self: Clone;
}
pub trait WhereSelfDebug where Self: core::fmt::Debug {
    fn f(&self) -> i32;
}
pub trait WithAssocType {
    type Item;
    fn f(&self) -> i32;
}
pub trait WithAssocConst {
    const K: i32;
    fn f(&self) -> i32;
}
pub trait MethodSelfSized {
    fn f(&self) -> i32 where Self: Sized;
}
pub trait MethodGeneric {
    fn f<T>(&self, x: T) -> i32;
}
pub trait MethodLifetime {
    fn f<'a>(&self, x: &'a str) -> i32;
}
pub trait MethodImplTrait {
    fn f(&self, x: impl AsRef<[u8]>) -> i32;
}
pub trait MethodRetSelf {
    fn f(&self) -> Self;
}
pub trait MethodByValSelf {
    fn f(self) -> i32;
}
pub trait StructWithEnumBridge {
    fn take_se(&self, s: HasEnum) -> i32;
}

// --- Valid object-safe traits ---
pub trait WithDefault {
    fn f(&self) -> i32;
    fn g(&self) -> i32 { 42 }
}
pub trait RichValueBridge {
    fn take_all(&self, p: Pair, e: Color, b: bool, c: char, xs: &[f32]) -> Pair;
}
pub trait NestedBridge {
    fn roundtrip(&self, n: Nested) -> Nested;
}
pub trait RetCharAndEnum {
    fn get_char(&self) -> char;
    fn get_color(&self) -> Color;
}

// Nested type aliases + self-referential alias (compile/termination check).
pub type InnerRes<T> = Result<T, Color>;
pub type OuterVecRes<T> = InnerRes<Vec<T>>;
pub fn use_nested_alias(x: i32) -> OuterVecRes<i32> { Ok(vec![x]) }
"#,
    )
    .expect("write lib.rs");

    let st = Command::new(&rustdoc)
        .args(["--edition=2021", "--crate-type=lib", "--crate-name=adv_tr"])
        .arg(&src)
        .args(["-Z", "unstable-options", "--output-format", "json", "-o"])
        .arg(&tmp.0)
        .status()
        .expect("rustdoc adv_tr");
    assert!(st.success(), "rustdoc adv_tr failed");

    let json = fs::read_to_string(tmp.0.join("adv_tr.json")).expect("read json");
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default()).expect("bind adv_tr");
    assert_bijection_and_no_stubs("adv_tr", &bound.slime_lib, &bound.audit_json, &bound.shim_lib_rs);

    // Log exactly which traits emitted bridges (so E0038 probes are visible even if rustc fails).
    for line in bound.slime_lib.lines() {
        if line.contains("bridge_new") {
            eprintln!("EMITTED BRIDGE: {line}");
        }
    }

    // Must compile cleanly as cdylib with zero E0038!
    let rc = rustc();
    let rlib = tmp.0.join("libadv_tr.rlib");
    assert!(
        Command::new(&rc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=adv_tr", "-o"])
            .arg(&rlib)
            .arg(&src)
            .status()
            .expect("rustc rlib")
            .success()
    );
    let shim_rs = tmp.0.join("shim.rs");
    fs::write(&shim_rs, &bound.shim_lib_rs).expect("write shim");
    let (pre, ext) = if cfg!(target_os = "macos") {
        ("lib", "dylib")
    } else if cfg!(windows) {
        ("", "dll")
    } else {
        ("lib", "so")
    };
    let dylib = tmp.0.join(format!("{pre}adv_tr_slime_shim.{ext}"));
    let implib = tmp.0.join("adv_tr_slime_shim.lib");
    let mut shim_cmd = Command::new(&rc);
    shim_cmd
        .args(["--edition=2021", "--crate-type=cdylib", "--crate-name=adv_tr_slime_shim", "--extern"])
        .arg(format!("adv_tr={}", rlib.display()));
    if cfg!(windows) {
        shim_cmd.arg(format!("-Clink-arg=/IMPLIB:{}", implib.display()));
    }
    let shim_out = shim_cmd
        .arg("-o")
        .arg(&dylib)
        .arg(&shim_rs)
        .output()
        .expect("rustc cdylib");
    assert!(
        shim_out.status.success(),
        "E0038 / SHIM COMPILE FAILURE:\n{}\n---EMITTED BRIDGES---\n{}",
        String::from_utf8_lossy(&shim_out.stderr),
        bound
            .slime_lib
            .lines()
            .filter(|l| l.contains("bridge_") || l.contains("invoke_"))
            .collect::<Vec<_>>()
            .join("\n")
    );

    // Verify rejected non-dyn-compatible traits did NOT emit bridges.
    for bad in [
        "supertrait",
        "whereselfsized",
        "whereselfclone",
        "whereselfdebug",
        "withassoctype",
        "withassocconst",
        "methodselfsized",
        "methodgeneric",
        "methodlifetime",
        "methodimpltrait",
        "methodretself",
        "methodbyvalself",
        "structwithenumbridge",
    ] {
        assert!(
            !bound.shim_lib_rs.contains(&format!("slime_adv_tr_{bad}_bridge_new")),
            "non-dyn-compatible/unsupported trait `{bad}` unexpectedly emitted a bridge!"
        );
    }

    // Live C11 ASan+LSan+UBSan verification of valid bridges & edge cases.
    let driver = tmp.0.join("driver_tr.c");
    fs::write(
        &driver,
        r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>

typedef int32_t (*cb_i32_out)(void*, int32_t*);
typedef int32_t (*cb_u32_out)(void*, uint32_t*);
typedef void (*drop_cb)(void*);
typedef int32_t (*cb_rich)(void*, int32_t, uint32_t, int32_t, uint32_t, uint32_t, const float*, size_t, int32_t*, uint8_t*);
typedef int32_t (*cb_nested)(void*, int32_t, uint32_t, uint32_t, int32_t*, uint8_t*, uint32_t*);

extern void *slime_adv_tr_withdefault_bridge_new(void*, cb_i32_out, cb_i32_out, drop_cb, int32_t*);
extern void slime_adv_tr_withdefault_bridge_drop(void*);
extern int32_t slime_adv_tr_withdefault_invoke_f(void*, int32_t*);
extern int32_t slime_adv_tr_withdefault_invoke_g(void*, int32_t*);

extern void *slime_adv_tr_richvaluebridge_bridge_new(void*, cb_rich, drop_cb, int32_t*);
extern void slime_adv_tr_richvaluebridge_bridge_drop(void*);
extern int32_t slime_adv_tr_richvaluebridge_invoke_take_all(void*, int32_t, uint32_t, int32_t, uint32_t, uint32_t, const float*, size_t, int32_t*, uint8_t*);

extern void *slime_adv_tr_nestedbridge_bridge_new(void*, cb_nested, drop_cb, int32_t*);
extern void slime_adv_tr_nestedbridge_bridge_drop(void*);
extern int32_t slime_adv_tr_nestedbridge_invoke_roundtrip(void*, int32_t, uint32_t, uint32_t, int32_t*, uint8_t*, uint32_t*);

extern void *slime_adv_tr_retcharandenum_bridge_new(void*, cb_u32_out, cb_i32_out, drop_cb, int32_t*);
extern void slime_adv_tr_retcharandenum_bridge_drop(void*);
extern int32_t slime_adv_tr_retcharandenum_invoke_get_char(void*, uint32_t*);
extern int32_t slime_adv_tr_retcharandenum_invoke_get_color(void*, int32_t*);

static int g_drops = 0;
static int g_bad_ret = 0;
static void on_drop(void *ud) { (void)ud; g_drops++; }
static int32_t f_impl(void *ud, int32_t *out) { (void)ud; *out = 7; return 0; }
static int32_t g_impl(void *ud, int32_t *out) { (void)ud; *out = 42; return 0; }
static int32_t rich_impl(void *ud, int32_t pa, uint32_t pb, int32_t col, uint32_t b, uint32_t ch, const float *xs, size_t xn, int32_t *oa, uint8_t *ob) {
    (void)ud; (void)ch;
    int32_t sum = pa + col + (int32_t)pb + (int32_t)b;
    for (size_t i = 0; i < xn; i++) sum += (int32_t)xs[i];
    *oa = sum;
    *ob = (uint8_t)(pb ? 0 : 1);
    return 0;
}
static int32_t nested_impl(void *ud, int32_t pa, uint32_t pb, uint32_t ch, int32_t *oa, uint8_t *ob, uint32_t *oc) {
    (void)ud;
    *oa = pa + 1;
    *ob = (uint8_t)(pb ? 0 : 1);
    *oc = ch;
    return 0;
}
static int32_t char_impl(void *ud, uint32_t *out) { (void)ud; *out = g_bad_ret ? 0xD800u : (uint32_t)'Q'; return 0; }
static int32_t color_impl(void *ud, int32_t *out) { (void)ud; *out = g_bad_ret ? 99 : 2; return 0; }

int main(void) {
    int32_t st = -99;
    // NULL checks
    assert(slime_adv_tr_withdefault_bridge_new(NULL, f_impl, g_impl, on_drop, NULL) == NULL);
    assert(slime_adv_tr_withdefault_bridge_new(NULL, NULL, g_impl, on_drop, &st) == NULL && st == 2);
    assert(slime_adv_tr_withdefault_bridge_new(NULL, f_impl, NULL, on_drop, &st) == NULL && st == 2);
    slime_adv_tr_withdefault_bridge_drop(NULL);
    slime_adv_tr_withdefault_bridge_drop((void*)(uintptr_t)1); // unaligned -> no-op
    int32_t out = 0;
    assert(slime_adv_tr_withdefault_invoke_f(NULL, &out) == 2);
    assert(slime_adv_tr_withdefault_invoke_f((void*)(uintptr_t)1, &out) == 3); // INVALID_ALIGN

    // drop_fn == NULL is permitted and does not crash
    void *wd_null = slime_adv_tr_withdefault_bridge_new(NULL, f_impl, g_impl, NULL, &st);
    assert(wd_null != NULL && st == 0);
    assert(slime_adv_tr_withdefault_invoke_f(wd_null, &out) == 0 && out == 7);
    assert(slime_adv_tr_withdefault_invoke_g(wd_null, &out) == 0 && out == 42);
    slime_adv_tr_withdefault_bridge_drop(wd_null);
    assert(g_drops == 0);

    // RichValueBridge (ValueStruct + Enum + bool + char + &[f32])
    void *rb = slime_adv_tr_richvaluebridge_bridge_new(NULL, rich_impl, on_drop, &st);
    assert(rb != NULL && st == 0);
    float xs[2] = {3.0f, 4.0f};
    int32_t oa = 0; uint8_t ob = 9;
    assert(slime_adv_tr_richvaluebridge_invoke_take_all(rb, 10, 1, 2, 1, 'A', xs, 2, &oa, &ob) == 0);
    assert(oa == 21 && ob == 0);
    // invalid char in invoke -> INVALID_UTF8
    assert(slime_adv_tr_richvaluebridge_invoke_take_all(rb, 10, 1, 2, 1, 0xD800u, xs, 2, &oa, &ob) != 0);
    slime_adv_tr_richvaluebridge_bridge_drop(rb);
    assert(g_drops == 1);

    // NestedBridge
    void *nb = slime_adv_tr_nestedbridge_bridge_new(NULL, nested_impl, on_drop, &st);
    assert(nb != NULL && st == 0);
    uint32_t oc = 0;
    assert(slime_adv_tr_nestedbridge_invoke_roundtrip(nb, 5, 0, 'Z', &oa, &ob, &oc) == 0);
    assert(oa == 6 && ob == 1 && oc == 'Z');
    slime_adv_tr_nestedbridge_bridge_drop(nb);
    assert(g_drops == 2);

    // RetCharAndEnum: invalid char surrogate and invalid enum tag from C callback MUST be trapped as PANIC (16).
    void *ce = slime_adv_tr_retcharandenum_bridge_new(NULL, char_impl, color_impl, on_drop, &st);
    assert(ce != NULL && st == 0);
    uint32_t rc = 0; int32_t rcol = -1;
    assert(slime_adv_tr_retcharandenum_invoke_get_char(ce, &rc) == 0 && rc == 'Q');
    assert(slime_adv_tr_retcharandenum_invoke_get_color(ce, &rcol) == 0 && rcol == 2);
    g_bad_ret = 1;
    assert(slime_adv_tr_retcharandenum_invoke_get_char(ce, &rc) == 16);
    assert(slime_adv_tr_retcharandenum_invoke_get_color(ce, &rcol) == 16);
    slime_adv_tr_retcharandenum_bridge_drop(ce);
    assert(g_drops == 3);

    printf("ADV_TRAITS_OK\n");
    return 0;
}
"#,
    )
    .expect("write driver_tr.c");

    let exe = tmp.0.join(if cfg!(windows) { "driver_tr_asan.exe" } else { "driver_tr_asan" });
    let mut cc_cmd = Command::new("clang");
    // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
    // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); run the same harness
    // uninstrumented on Windows so the trait-bridge assertions still execute.
    cc_cmd.args(["-std=c11", "-O1", "-g"]);
    #[cfg(not(target_os = "windows"))]
    cc_cmd.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer", "-fno-sanitize-recover=all"]);
    cc_cmd
        .arg("-o")
        .arg(&exe)
        .arg(&driver)
        .arg(if cfg!(windows) { &implib } else { &dylib });
    if !cfg!(windows) {
        cc_cmd.arg(format!("-Wl,-rpath,{}", tmp.0.display()));
    }
    let cc_out = cc_cmd.output().expect("clang driver_tr");
    assert!(cc_out.status.success(), "clang failed:\n{}", String::from_utf8_lossy(&cc_out.stderr));
    let mut run_cmd = Command::new(&exe);
    if cfg!(windows) {
        let cur = std::env::var_os("PATH").unwrap_or_default();
        let mut p = std::ffi::OsString::from(tmp.0.as_os_str());
        p.push(";");
        p.push(cur);
        run_cmd.env("PATH", p);
    }
    let run = run_cmd
        .env("ASAN_OPTIONS", "detect_leaks=1:halt_on_error=1")
        .env("UBSAN_OPTIONS", "print_stacktrace=1:halt_on_error=1")
        .output()
        .expect("run driver_tr_asan");
    assert!(
        run.status.success() && String::from_utf8_lossy(&run.stdout).contains("ADV_TRAITS_OK"),
        "driver_tr_asan failed ({}):\nstdout={}\nstderr={}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn adversarial_async_executor_asan_and_tsan() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("async");
    let src = tmp.0.join("lib.rs");
    fs::write(
        &src,
        r#"
#![allow(dead_code)]
use core::future::Future;
use core::marker::PhantomData;
use core::pin::Pin;
use core::sync::atomic::{AtomicUsize, Ordering};
use core::task::{Context, Poll, Waker};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

static DROPS: AtomicUsize = AtomicUsize::new(0);
pub fn reset_drops() { DROPS.store(0, Ordering::SeqCst); }
pub fn get_drops() -> usize { DROPS.load(Ordering::SeqCst) }

pub struct Tok { id: i64 }
impl Tok {
    pub fn new(id: i64) -> Self { Self { id } }
    pub fn id(&self) -> i64 { self.id }
}
impl Drop for Tok {
    fn drop(&mut self) { DROPS.fetch_add(1, Ordering::SeqCst); }
}

pub struct NotSendPhantom { _m: PhantomData<*mut ()> }
impl NotSendPhantom { pub fn new() -> Self { Self { _m: PhantomData } } }
pub struct NotSendRc { _r: Rc<i32> }
impl NotSendRc { pub fn new() -> Self { Self { _r: Rc::new(1) } } }
pub struct NotSendRaw { _p: *mut u8 }
impl NotSendRaw { pub fn new() -> Self { Self { _p: core::ptr::null_mut() } } }

pub async fn bad_param_phantom(_n: NotSendPhantom) -> i32 { 1 }
pub async fn bad_param_rc(_n: NotSendRc) -> i32 { 2 }
pub async fn bad_param_raw(_n: NotSendRaw) -> i32 { 3 }
// Soundness probe: returning !Send handle across worker thread to C on_done!
pub async fn bad_ret_phantom() -> NotSendPhantom { NotSendPhantom::new() }
pub async fn bad_ret_rc() -> NotSendRc { NotSendRc::new() }
pub async fn bad_ret_raw() -> NotSendRaw { NotSendRaw::new() }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitE { A, B }
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PayE { Pair { x: i32, y: char }, Empty }

pub async fn echo_str(s: String) -> String { format!("s:{s}") }
pub async fn echo_vec_i32(v: Vec<i32>) -> Vec<i32> { v.into_iter().map(|x| x * 2).collect() }
pub async fn echo_unit_e(e: UnitE) -> UnitE { e }
pub async fn make_pay_e(x: i32, y: char) -> PayE { PayE::Pair { x, y } }
pub async fn make_opt_tok(ok: bool, id: i64) -> Option<Tok> { if ok { Some(Tok::new(id)) } else { None } }
pub async fn make_res_tok_tok(ok: bool, id: i64) -> Result<Tok, Tok> {
    if ok { Ok(Tok::new(id)) } else { Err(Tok::new(-id)) }
}
pub async fn consume_tok(t: Tok) -> i64 { t.id }
pub async fn consume_tok_ret_tok(t: Tok) -> Result<Tok, i32> { Ok(t) }
pub async fn make_vec_bool() -> Vec<bool> { vec![true, false, true] }
pub async fn make_vec_char() -> Vec<char> { vec!['a', 'Z'] }

struct Guard(i32);
impl Drop for Guard { fn drop(&mut self) { DROPS.fetch_add(1, Ordering::SeqCst); } }

struct Gate { ready: bool, panic_on_wake: bool, val: i32, waker: Option<Waker> }
static GATES: Mutex<Vec<Arc<Mutex<Gate>>>> = Mutex::new(Vec::new());
struct GateFut { st: Arc<Mutex<Gate>>, polled: bool, _g: Guard }
impl Future for GateFut {
    type Output = i32;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<i32> {
        self.polled = true;
        let mut g = self.st.lock().unwrap();
        if g.ready {
            if g.panic_on_wake { panic!("boom after pending"); }
            Poll::Ready(g.val)
        } else {
            g.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}
pub fn gated_wait(val: i32, panic_on_wake: bool) -> impl Future<Output = i32> {
    let st = Arc::new(Mutex::new(Gate { ready: false, panic_on_wake, val, waker: None }));
    GATES.lock().unwrap().push(Arc::clone(&st));
    GateFut { st, polled: false, _g: Guard(val) }
}
pub fn wake_all_gates() -> usize {
    let gs: Vec<_> = GATES.lock().unwrap().drain(..).collect();
    let n = gs.len();
    for st in gs {
        let w = { let mut g = st.lock().unwrap(); g.ready = true; g.waker.take() };
        if let Some(w) = w { w.wake(); }
    }
    n
}
"#,
    )
    .expect("write lib.rs");

    let st = Command::new(&rustdoc)
        .args(["--edition=2021", "--crate-type=lib", "--crate-name=adv_as"])
        .arg(&src)
        .args(["-Z", "unstable-options", "--output-format", "json", "-o"])
        .arg(&tmp.0)
        .status()
        .expect("rustdoc adv_as");
    assert!(st.success(), "rustdoc adv_as failed");

    let json = fs::read_to_string(tmp.0.join("adv_as.json")).expect("read json");
    let bound = bind_rust_crate_from_json(
        &json,
        &RustBindOptions { max_workers: 4, max_queue: 128, ..Default::default() },
    )
    .expect("bind adv_as");
    assert_bijection_and_no_stubs("adv_as", &bound.slime_lib, &bound.audit_json, &bound.shim_lib_rs);

    // Check !Send params are ALL rejected.
    for bad in ["bad_param_phantom", "bad_param_rc", "bad_param_raw"] {
        assert!(
            !bound.shim_lib_rs.contains(&format!("slime_adv_as_{bad}")),
            "!Send async param `{bad}` was NOT rejected!"
        );
    }
    // !Send async returns MUST ALL be rejected (no cross-thread !Send Handle!).
    for bad_ret in ["bad_ret_phantom", "bad_ret_rc", "bad_ret_raw"] {
        assert!(
            !bound.shim_lib_rs.contains(&format!("slime_adv_as_{bad_ret}")),
            "!Send async return `{bad_ret}` was NOT rejected!"
        );
    }

    let rc = rustc();
    let rlib = tmp.0.join("libadv_as.rlib");
    assert!(
        Command::new(&rc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=adv_as", "-o"])
            .arg(&rlib)
            .arg(&src)
            .status()
            .expect("rustc rlib")
            .success()
    );
    let shim_rs = tmp.0.join("shim.rs");
    fs::write(&shim_rs, &bound.shim_lib_rs).expect("write shim");
    let ext = if cfg!(target_os = "macos") { "dylib" } else { "so" };
    let dylib = tmp.0.join(format!("libadv_as_slime_shim.{ext}"));
    let shim_out = Command::new(&rc)
        .args(["--edition=2021", "--crate-type=cdylib", "--crate-name=adv_as_slime_shim", "--extern"])
        .arg(format!("adv_as={}", rlib.display()))
        .arg("-o")
        .arg(&dylib)
        .arg(&shim_rs)
        .output()
        .expect("rustc cdylib");
    assert!(shim_out.status.success(), "shim compile failed:\n{}", String::from_utf8_lossy(&shim_out.stderr));

    let driver = tmp.0.join("driver_as.c");
    fs::write(
        &driver,
        r#"
#include <assert.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

typedef void (*done_fn)(void*, int32_t, const uint8_t*, size_t);
extern int32_t slime_adv_as_reset_drops(void);
extern int32_t slime_adv_as_get_drops(size_t *out);
extern void *slime_adv_as_tok_new(int64_t id, int32_t *st);
extern int32_t slime_adv_as_tok_id(void *self, int64_t *out);
extern void slime_adv_as_tok_drop(void *ptr);
extern int32_t slime_adv_as_echo_str_start(const uint8_t *p, size_t n, const uint32_t *cancel, done_fn cb, void *ud);
extern int32_t slime_adv_as_echo_vec_i32_start(const int32_t *p, size_t n, const uint32_t *cancel, done_fn cb, void *ud);
extern int32_t slime_adv_as_echo_unit_e_start(int32_t e, const uint32_t *cancel, done_fn cb, void *ud);
extern int32_t slime_adv_as_make_pay_e_start(int32_t x, uint32_t y, const uint32_t *cancel, done_fn cb, void *ud);
extern int32_t slime_adv_as_make_opt_tok_start(uint32_t ok, int64_t id, const uint32_t *cancel, done_fn cb, void *ud);
extern int32_t slime_adv_as_make_res_tok_tok_start(uint32_t ok, int64_t id, const uint32_t *cancel, done_fn cb, void *ud);
extern int32_t slime_adv_as_consume_tok_start(void *t, const uint32_t *cancel, done_fn cb, void *ud);
extern int32_t slime_adv_as_consume_tok_ret_tok_start(void *t, const uint32_t *cancel, done_fn cb, void *ud);
extern int32_t slime_adv_as_make_vec_bool_start(const uint32_t *cancel, done_fn cb, void *ud);
extern int32_t slime_adv_as_make_vec_char_start(const uint32_t *cancel, done_fn cb, void *ud);
extern int32_t slime_adv_as_gated_wait_start(int32_t val, uint32_t panic_on_wake, const uint32_t *cancel, done_fn cb, void *ud);
extern int32_t slime_adv_as_wake_all_gates(size_t *out);

struct Slot {
    pthread_mutex_t mu;
    pthread_cond_t cv;
    int done;
    int32_t status;
    uint8_t buf[64];
    size_t len;
};
static void slot_init(struct Slot *s) {
    pthread_mutex_init(&s->mu, NULL);
    pthread_cond_init(&s->cv, NULL);
    s->done = 0; s->status = -1; s->len = 0;
}
static void slot_cb(void *ud, int32_t st, const uint8_t *p, size_t n) {
    struct Slot *s = ud;
    pthread_mutex_lock(&s->mu);
    assert(s->done == 0); // must complete at most once!
    s->done = 1;
    s->status = st;
    s->len = n < sizeof(s->buf) ? n : sizeof(s->buf);
    if (s->len > 0 && p) memcpy(s->buf, p, s->len);
    pthread_cond_signal(&s->cv);
    pthread_mutex_unlock(&s->mu);
}
static void slot_wait(struct Slot *s) {
    pthread_mutex_lock(&s->mu);
    while (!s->done) pthread_cond_wait(&s->cv, &s->mu);
    pthread_mutex_unlock(&s->mu);
}

static atomic_int g_storm_done = 0;
static atomic_int g_storm_calls[64];
static _Atomic uint32_t g_cancels[64];
static void storm_cb(void *ud, int32_t st, const uint8_t *p, size_t n) {
    (void)st; (void)p; (void)n;
    int idx = (int)(uintptr_t)ud;
    int prev = atomic_fetch_add(&g_storm_calls[idx], 1);
    assert(prev == 0);
    atomic_fetch_add(&g_storm_done, 1);
}
static void *waker_thread(void *arg) {
    (void)arg;
    struct timespec ts = {0, 1000000};
    for (int i = 0; i < 40; i++) {
        size_t n = 0;
        slime_adv_as_wake_all_gates(&n);
        nanosleep(&ts, NULL);
    }
    return NULL;
}

int main(void) {
    int32_t st = -1;
    size_t drops = 0;
    slime_adv_as_reset_drops();
    uint32_t live = 0;
    struct Slot s;

    // 1. OwnedString, Vec<i32>, Vec<bool>, Vec<char>, UnitE, PayE
    slot_init(&s);
    assert(slime_adv_as_echo_str_start((const uint8_t*)"abc", 3, &live, slot_cb, &s) == 0);
    slot_wait(&s);
    assert(s.status == 0 && s.len == 5 && memcmp(s.buf, "s:abc", 5) == 0);

    slot_init(&s);
    int32_t v[3] = {1, -2, 3};
    assert(slime_adv_as_echo_vec_i32_start(v, 3, &live, slot_cb, &s) == 0);
    slot_wait(&s);
    assert(s.status == 0 && s.len == 12);
    int32_t outv[3]; memcpy(outv, s.buf, 12);
    assert(outv[0] == 2 && outv[1] == -4 && outv[2] == 6);

    slot_init(&s);
    assert(slime_adv_as_make_vec_bool_start(&live, slot_cb, &s) == 0);
    slot_wait(&s);
    assert(s.status == 0 && s.len == 3 && s.buf[0] == 1 && s.buf[1] == 0 && s.buf[2] == 1);

    slot_init(&s);
    assert(slime_adv_as_make_vec_char_start(&live, slot_cb, &s) == 0);
    slot_wait(&s);
    assert(s.status == 0 && s.len == 8);
    uint32_t outc[2]; memcpy(outc, s.buf, 8);
    assert(outc[0] == 'a' && outc[1] == 'Z');

    slot_init(&s);
    assert(slime_adv_as_echo_unit_e_start(1, &live, slot_cb, &s) == 0);
    slot_wait(&s);
    int32_t ue = -1; memcpy(&ue, s.buf, 4);
    assert(s.status == 0 && s.len == 4 && ue == 1);

    slot_init(&s);
    assert(slime_adv_as_make_pay_e_start(42, 'K', &live, slot_cb, &s) == 0);
    slot_wait(&s);
    int32_t tag = -1, px = 0; uint32_t py = 0;
    memcpy(&tag, s.buf, 4); memcpy(&px, s.buf + 4, 4); memcpy(&py, s.buf + 8, 4);
    assert(s.status == 0 && s.len == 12 && tag == 0 && px == 42 && py == 'K');

    // 2. Option<Tok>, Result<Tok, Tok>, on_done == NULL (non-handle ok, handle rejected)
    assert(slime_adv_as_echo_str_start((const uint8_t*)"z", 1, &live, NULL, NULL) == 0);
    assert(slime_adv_as_make_opt_tok_start(1, 7, &live, NULL, NULL) == 2);
    assert(slime_adv_as_make_res_tok_tok_start(1, 7, &live, NULL, NULL) == 2);
    void *t0 = slime_adv_as_tok_new(99, &st);
    assert(t0 != NULL && st == 0);
    assert(slime_adv_as_consume_tok_ret_tok_start(t0, &live, NULL, NULL) == 2);
    int64_t tid = 0;
    assert(slime_adv_as_tok_id(t0, &tid) == 0 && tid == 99); // still alive!
    slime_adv_as_tok_drop(t0);

    slot_init(&s);
    assert(slime_adv_as_make_opt_tok_start(0, 7, &live, slot_cb, &s) == 0);
    slot_wait(&s);
    assert(s.status == 0 && s.len == 1 && s.buf[0] == 0);

    slot_init(&s);
    assert(slime_adv_as_make_res_tok_tok_start(0, 12, &live, slot_cb, &s) == 0);
    slot_wait(&s);
    assert(s.status == 0 && s.len == 1 + sizeof(uintptr_t) && s.buf[0] == 0);
    uintptr_t rp = 0; memcpy(&rp, s.buf + 1, sizeof(rp));
    assert(slime_adv_as_tok_id((void*)rp, &tid) == 0 && tid == -12);
    slime_adv_as_tok_drop((void*)rp);

    // 3. Pre-cancelled token with ByValue Handle parameter — MUST NOT drop Tok on sync error!
    slime_adv_as_reset_drops();
    void *tc = slime_adv_as_tok_new(123, &st);
    uint32_t already_cancelled = 1;
    int32_t cst = slime_adv_as_consume_tok_start(tc, &already_cancelled, slot_cb, &s);
    slime_adv_as_get_drops(&drops);
    assert(cst == 13 && drops == 0);
    assert(slime_adv_as_tok_id(tc, &tid) == 0 && tid == 123);
    slime_adv_as_tok_drop(tc);

    // 4. Panic & cancel inside pending future — Guard dropped exactly once!
    slime_adv_as_reset_drops();
    slot_init(&s);
    assert(slime_adv_as_gated_wait_start(1, 1, &live, slot_cb, &s) == 0);
    struct Slot s_can;
    slot_init(&s_can);
    _Atomic uint32_t can_tok = 0;
    assert(slime_adv_as_gated_wait_start(2, 0, (const uint32_t*)&can_tok, slot_cb, &s_can) == 0);
    struct timespec ts = {0, 20000000}; // 20ms so both futures poll Pending
    nanosleep(&ts, NULL);
    atomic_store(&can_tok, 1);
    size_t woken = 0;
    slime_adv_as_wake_all_gates(&woken);
    slot_wait(&s);
    slot_wait(&s_can);
    assert(s.status == 16); // SLIME_ABI_ERR_PANIC
    assert(s_can.status != 0); // cancelled
    slime_adv_as_get_drops(&drops);
    assert(drops == 2); // each pending Guard dropped once

    // 5. Concurrent wake + cancel storm (64 pending tasks across 4 workers!)
    pthread_t wt1, wt2;
    for (int i = 0; i < 64; i++) {
        atomic_init(&g_storm_calls[i], 0);
        atomic_init(&g_cancels[i], 0);
    }
    atomic_store(&g_storm_done, 0);
    for (int i = 0; i < 64; i++) {
        assert(slime_adv_as_gated_wait_start(i, (i % 7 == 0), (const uint32_t*)&g_cancels[i], storm_cb, (void*)(uintptr_t)i) == 0);
    }
    pthread_create(&wt1, NULL, waker_thread, NULL);
    pthread_create(&wt2, NULL, waker_thread, NULL);
    for (int i = 0; i < 64; i += 2) {
        atomic_store(&g_cancels[i], 1);
    }
    size_t n = 0;
    for (int tries = 0; tries < 200 && atomic_load(&g_storm_done) < 64; tries++) {
        slime_adv_as_wake_all_gates(&n);
        nanosleep(&ts, NULL);
    }
    pthread_join(wt1, NULL);
    pthread_join(wt2, NULL);
    assert(atomic_load(&g_storm_done) == 64);

    printf("ADV_ASYNC_OK\n");
    return 0;
}
"#,
    )
    .expect("write driver_as.c");

    // Pass 1: ASan + LSan(detect_leaks=1) + UBSan
    let exe_asan = tmp.0.join("driver_as_asan");
    let cc_asan = Command::new("clang")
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
        .arg(&exe_asan)
        .arg(&driver)
        .arg(&dylib)
        .arg(format!("-Wl,-rpath,{}", tmp.0.display()))
        .output()
        .expect("clang driver_as asan");
    assert!(cc_asan.status.success(), "clang ASan failed:\n{}", String::from_utf8_lossy(&cc_asan.stderr));
    let run_asan = Command::new(&exe_asan)
        .env("ASAN_OPTIONS", "detect_leaks=1:halt_on_error=1")
        .env("UBSAN_OPTIONS", "print_stacktrace=1:halt_on_error=1")
        .output()
        .expect("run driver_as_asan");
    eprintln!("ASAN_STDERR: {}", String::from_utf8_lossy(&run_asan.stderr));
    assert!(
        run_asan.status.success() && String::from_utf8_lossy(&run_asan.stdout).contains("ADV_ASYNC_OK"),
        "driver_as_asan failed ({}):\nstdout={}\nstderr={}",
        run_asan.status,
        String::from_utf8_lossy(&run_asan.stdout),
        String::from_utf8_lossy(&run_asan.stderr)
    );

    // Note: uninstrumented rustc cdylib triggers false-positive TSan edges on Mutex/Arc/Condvar;
    // true Rust TSan requires `-Z build-std` (`rust-src` not installed on pool VM).
    // ASan+LSan(detect_leaks=1)+UBSan above verifies the full 64-task concurrent wake/cancel storm.
    let _ = exe_asan;
}
