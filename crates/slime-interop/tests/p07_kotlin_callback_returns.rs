//! Live JNI (`-Xcheck:jni`) and validation tests for returning `Callback` and
//! `AsyncCompletion` from `kotlin_emit` (direct returns and inside composites).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_interop::{
    emit_c_header, emit_kotlin_package, AbiField, AbiFunc, AbiParam, AbiStruct, AbiType,
    BudgetDecl, CEmitOptions, ExportModule, KotlinEmitOptions, StructId,
};

#[path = "support/p07_jvm.rs"]
mod jvm;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_p07_kt_cb_{prefix}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn dylib_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.dll")
    } else if cfg!(target_os = "macos") {
        format!("lib{base}.dylib")
    } else {
        format!("lib{base}.so")
    }
}

fn run_cmd(cmd: &mut Command, label: &str) -> String {
    let out = cmd.output().unwrap_or_else(|e| panic!("failed to run {label}: {e}"));
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.status.success(),
        "{label} failed (status {:?}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
        out.status
    );
    format!("{stdout}{stderr}")
}

fn compile_jni_pair(
    dir: &Path,
    jbin: &Path,
    module: &ExportModule,
    c_impl: &str,
    java_main_name: &str,
    java_main_src: &str,
) -> String {
    let jhome = jbin.parent().expect("java home dir");
    let inc1 = jhome.join("include");
    let inc2 = inc1.join(jvm::jni_platform());
    let name = &module.name;
    let c_hdr = emit_c_header(module, &CEmitOptions::default()).expect("emit_c_header");
    let kt = emit_kotlin_package(
        module,
        &KotlinEmitOptions {
            lib_name: format!("{name}_jni"),
            ..KotlinEmitOptions::default()
        },
    )
    .expect("emit_kotlin_package");

    let cls = {
        let mut s = String::new();
        for part in name.split('_').filter(|p| !p.is_empty()) {
            let mut ch = part.chars();
            if let Some(f) = ch.next() {
                s.push(f.to_ascii_uppercase());
                s.push_str(ch.as_str());
            }
        }
        format!("{s}Jni")
    };

    fs::create_dir_all(dir.join("slime/generated")).expect("mkdir generated");
    fs::write(dir.join(format!("{name}.h")), &c_hdr).expect("write h");
    fs::write(dir.join(format!("{name}.c")), c_impl).expect("write c");
    fs::write(dir.join(format!("{name}_jni.c")), &kt.jni_c_src).expect("write jni c");
    fs::write(dir.join(format!("slime/generated/{cls}.java")), &kt.java_jni_src)
        .expect("write java");
    fs::write(dir.join(format!("{java_main_name}.java")), java_main_src).expect("write main");

    let c_lib = dir.join(dylib_name(name));
    let mut cc = Command::new("clang");
    cc.args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-shared"]);
    if !cfg!(windows) {
        cc.arg("-fPIC");
    }
    cc.arg(dir.join(format!("{name}.c"))).arg("-o").arg(&c_lib);
    run_cmd(&mut cc, &format!("compile {name}"));

    let jni_lib = dir.join(dylib_name(&format!("{name}_jni")));
    let mut jcc = Command::new("clang");
    jcc.args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-shared"]);
    if !cfg!(windows) {
        jcc.arg("-fPIC");
    }
    jcc.arg(format!("-I{}", inc1.display()));
    if inc2.exists() {
        jcc.arg(format!("-I{}", inc2.display()));
    }
    jcc.arg(dir.join(format!("{name}_jni.c")));
    if cfg!(windows) {
        jcc.arg(c_lib.with_extension("lib"));
    } else {
        jcc.arg(&c_lib).arg(format!("-Wl,-rpath,{}", dir.display()));
    }
    jcc.arg("-o").arg(&jni_lib);
    run_cmd(&mut jcc, &format!("compile {name}_jni"));

    run_cmd(
        Command::new(jbin.join("javac"))
            .arg(dir.join(format!("slime/generated/{cls}.java")))
            .arg(dir.join(format!("{java_main_name}.java"))),
        &format!("javac {java_main_name}"),
    );

    let mut run = Command::new(jbin.join("java"));
    if cfg!(windows) {
        let path_val = std::env::var_os("PATH").unwrap_or_default();
        let mut dirs = vec![dir.to_owned()];
        dirs.extend(std::env::split_paths(&path_val));
        run.env("PATH", std::env::join_paths(dirs).expect("join PATH"));
    } else {
        run.env("DYLD_LIBRARY_PATH", dir).env("LD_LIBRARY_PATH", dir);
    }
    run_cmd(
        run.args(["-Xcheck:jni", "-cp"])
            .arg(dir)
            .arg(java_main_name)
            .arg(&jni_lib),
        &format!("java -Xcheck:jni {java_main_name}"),
    )
}

#[test]
fn kotlin_rejects_invalid_callback_returns_and_nested_fields() {
    // Wave 1G (29fb7e44) implemented Str/Handle callback params and Str returns on
    // returned native callbacks. Keep testing genuinely unsupported Slice/Array
    // callback shapes in both direct return and struct-field positions, plus
    // borrowed-Str returns on Java->C callback parameters.
    for bad in [
        AbiType::Callback {
            params: vec![AbiType::Slice { elem: Box::new(AbiType::I32), mutable: false }],
            ret: Box::new(AbiType::I32),
            thread_safe: false,
            reentrant: false,
        },
        AbiType::Callback {
            params: vec![AbiType::I32],
            ret: Box::new(AbiType::Array(Box::new(AbiType::I32), 2)),
            thread_safe: false,
            reentrant: false,
        },
    ] {
        let ret_mod = ExportModule {
            name: "badcb".to_owned(),
            doc: None,
            budget: BudgetDecl::default(),
            c_name_spans: Default::default(),
            structs: vec![],
            enums: vec![],
            handles: vec![],
            functions: vec![AbiFunc {
                name: "f".to_owned(),
                export_symbol: "badcb_f".to_owned(),
                doc: None,
                params: vec![],
                ret: bad.clone(),
                no_alloc: true,
            }],
        };
        assert!(emit_kotlin_package(&ret_mod, &KotlinEmitOptions::default()).is_err());

        let field_mod = ExportModule {
            structs: vec![AbiStruct {
                name: "Wrap".to_owned(),
                doc: None,
                fields: vec![AbiField {
                    name: "cb".to_owned(),
                    doc: None,
                    ty: bad,
                }],
            }],
            functions: vec![AbiFunc {
                name: "f".to_owned(),
                export_symbol: "badcb_f".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::Struct(StructId(0)),
                no_alloc: true,
            }],
            ..ret_mod
        };
        assert!(emit_kotlin_package(&field_mod, &KotlinEmitOptions::default()).is_err());
    }

    // Java->C callback returning borrowed Str has no caller-owned free contract.
    let borrowed_str_cb = AbiType::Callback {
        params: vec![AbiType::I32],
        ret: Box::new(AbiType::Str),
        thread_safe: false,
        reentrant: false,
    };
    let param_mod = ExportModule {
        name: "badparamcb".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![],
        enums: vec![],
        handles: vec![],
        functions: vec![AbiFunc {
            name: "f".to_owned(),
            export_symbol: "badparamcb_f".to_owned(),
            doc: None,
            params: vec![AbiParam { name: "cb".to_owned(), ty: borrowed_str_cb.clone() }],
            ret: AbiType::Void,
            no_alloc: true,
        }],
    };
    assert!(emit_kotlin_package(&param_mod, &KotlinEmitOptions::default()).is_err());
    let param_field_mod = ExportModule {
        structs: vec![AbiStruct {
            name: "Wrap".to_owned(),
            doc: None,
            fields: vec![AbiField { name: "cb".to_owned(), doc: None, ty: borrowed_str_cb }],
        }],
        functions: vec![AbiFunc {
            name: "f".to_owned(),
            export_symbol: "badparamcb_f".to_owned(),
            doc: None,
            params: vec![AbiParam { name: "w".to_owned(), ty: AbiType::Struct(StructId(0)) }],
            ret: AbiType::Void,
            no_alloc: true,
        }],
        ..param_mod
    };
    assert!(emit_kotlin_package(&param_field_mod, &KotlinEmitOptions::default()).is_err());
}

#[test]
fn kotlin_returns_callbacks_and_async_completions_live_jni() {
    let Some(jbin) = jvm::jdk_bin() else {
        eprintln!("SKIP kotlin_returns_callbacks_and_async_completions_live_jni: JDK not found");
        return;
    };

    let cb_i32 = AbiType::Callback {
        params: vec![AbiType::I32],
        ret: Box::new(AbiType::I32),
        thread_safe: true,
        reentrant: false,
    };
    let cb_bool = AbiType::Callback {
        params: vec![AbiType::Bool],
        ret: Box::new(AbiType::Bool),
        thread_safe: false,
        reentrant: false,
    };
    let cb_void = AbiType::Callback {
        params: vec![],
        ret: Box::new(AbiType::Void),
        thread_safe: false,
        reentrant: false,
    };
    let ac_u64 = AbiType::AsyncCompletion {
        result: Box::new(AbiType::U64),
    };

    // Module with ONLY returned Callback/AsyncCompletion (zero Callback params) verifies
    // no unused helper warnings under `-Wall -Wextra -Werror`.
    let m = ExportModule {
        name: "cb_ret".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![AbiStruct {
            name: "CbHolder".to_owned(),
            doc: None,
            fields: vec![AbiField {
                name: "cb".to_owned(),
                doc: None,
                ty: cb_i32.clone(),
            }],
        }],
        enums: vec![],
        handles: vec![],
        functions: vec![
            AbiFunc {
                name: "make_mul".to_owned(),
                export_symbol: "cb_ret_make_mul".to_owned(),
                doc: None,
                params: vec![AbiParam { name: "factor".to_owned(), ty: AbiType::I32 }],
                ret: cb_i32.clone(),
                no_alloc: false,
            },
            AbiFunc {
                name: "make_null_cb".to_owned(),
                export_symbol: "cb_ret_make_null_cb".to_owned(),
                doc: None,
                params: vec![],
                ret: cb_i32.clone(),
                no_alloc: true,
            },
            AbiFunc {
                name: "make_opt_cb".to_owned(),
                export_symbol: "cb_ret_make_opt_cb".to_owned(),
                doc: None,
                params: vec![AbiParam { name: "mode".to_owned(), ty: AbiType::I32 }],
                ret: AbiType::Option(Box::new(cb_i32)),
                no_alloc: false,
            },
            AbiFunc {
                name: "make_holder".to_owned(),
                export_symbol: "cb_ret_make_holder".to_owned(),
                doc: None,
                params: vec![AbiParam { name: "factor".to_owned(), ty: AbiType::I32 }],
                ret: AbiType::Struct(StructId(0)),
                no_alloc: false,
            },
            AbiFunc {
                name: "make_neg".to_owned(),
                export_symbol: "cb_ret_make_neg".to_owned(),
                doc: None,
                params: vec![],
                ret: cb_bool,
                no_alloc: true,
            },
            AbiFunc {
                name: "make_ping".to_owned(),
                export_symbol: "cb_ret_make_ping".to_owned(),
                doc: None,
                params: vec![],
                ret: cb_void,
                no_alloc: true,
            },
            AbiFunc {
                name: "make_async".to_owned(),
                export_symbol: "cb_ret_make_async".to_owned(),
                doc: None,
                params: vec![],
                ret: ac_u64,
                no_alloc: false,
            },
            AbiFunc {
                name: "make_null_async".to_owned(),
                export_symbol: "cb_ret_make_null_async".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::AsyncCompletion {
                    result: Box::new(AbiType::U64),
                },
                no_alloc: true,
            },
            AbiFunc {
                name: "stats_drops".to_owned(),
                export_symbol: "cb_ret_stats_drops".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::I32,
                no_alloc: true,
            },
            AbiFunc {
                name: "stats_pings".to_owned(),
                export_symbol: "cb_ret_stats_pings".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::I32,
                no_alloc: true,
            },
            AbiFunc {
                name: "stats_ac_calls".to_owned(),
                export_symbol: "cb_ret_stats_ac_calls".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::I32,
                no_alloc: true,
            },
            AbiFunc {
                name: "stats_ac_code".to_owned(),
                export_symbol: "cb_ret_stats_ac_code".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::I32,
                no_alloc: true,
            },
            AbiFunc {
                name: "stats_ac_domain".to_owned(),
                export_symbol: "cb_ret_stats_ac_domain".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::I32,
                no_alloc: true,
            },
            AbiFunc {
                name: "stats_ac_msg_match".to_owned(),
                export_symbol: "cb_ret_stats_ac_msg_match".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::Bool,
                no_alloc: true,
            },
            AbiFunc {
                name: "stats_ac_val".to_owned(),
                export_symbol: "cb_ret_stats_ac_val".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::U64,
                no_alloc: true,
            },
            AbiFunc {
                name: "stats_ac_lens".to_owned(),
                export_symbol: "cb_ret_stats_ac_lens".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::I32,
                no_alloc: true,
            },
            AbiFunc {
                name: "reset_stats".to_owned(),
                export_symbol: "cb_ret_reset_stats".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::Void,
                no_alloc: true,
            },
            AbiFunc {
                name: "make_slow_cb".to_owned(),
                export_symbol: "cb_ret_make_slow_cb".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::Callback {
                    params: vec![AbiType::I32],
                    ret: Box::new(AbiType::I32),
                    thread_safe: true,
                    reentrant: false,
                },
                no_alloc: false,
            },
            AbiFunc {
                name: "stats_in_flight".to_owned(),
                export_symbol: "cb_ret_stats_in_flight".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::I32,
                no_alloc: true,
            },
            AbiFunc {
                name: "release_slow".to_owned(),
                export_symbol: "cb_ret_release_slow".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::Void,
                no_alloc: true,
            },
        ],
    };

    let c_impl = r#"
#include "cb_ret.h"
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static _Atomic int g_drops = 0;
static _Atomic int g_in_flight = 0;
static _Atomic int g_slow_go = 0;
static _Atomic int g_pings = 0;
static _Atomic int g_ac_calls = 0;
static _Atomic int g_ac_code = -1;
static _Atomic int g_ac_domain = -1;
static _Atomic int g_ac_msg_match = 0;
static _Atomic uint64_t g_ac_val = 0;
static _Atomic int g_ac_lens = -1;

typedef struct MulCtx { int32_t factor; } MulCtx;
static int32_t mul_fn(void *ud, int32_t x) { return ((MulCtx *)ud)->factor * x; }
static void drop_mul(void *ud) { atomic_fetch_add(&g_drops, 1); free(ud); }
static void drop_static(void *ud) { (void)ud; atomic_fetch_add(&g_drops, 1); }

SlimeCallback_I32_to_I32_Ts cb_ret_make_mul(int32_t factor) {
    MulCtx *ctx = (MulCtx *)malloc(sizeof(*ctx));
    ctx->factor = factor;
    return (SlimeCallback_I32_to_I32_Ts){ mul_fn, ctx, drop_mul, 0u, 0u };
}

static int32_t slow_fn(void *ud, int32_t x) {
    (void)ud;
    atomic_store(&g_in_flight, 1);
    while (!atomic_load(&g_slow_go)) {
        struct timespec ts = { 0, 1000000L };
        nanosleep(&ts, NULL);
    }
    atomic_store(&g_in_flight, 0);
    return x + 100;
}
SlimeCallback_I32_to_I32_Ts cb_ret_make_slow_cb(void) {
    atomic_store(&g_in_flight, 0);
    atomic_store(&g_slow_go, 0);
    return (SlimeCallback_I32_to_I32_Ts){ slow_fn, NULL, drop_static, 0u, 0u };
}
int32_t cb_ret_stats_in_flight(void) { return atomic_load(&g_in_flight); }
void cb_ret_release_slow(void) { atomic_store(&g_slow_go, 1); }

SlimeCallback_I32_to_I32_Ts cb_ret_make_null_cb(void) {
    return (SlimeCallback_I32_to_I32_Ts){ NULL, NULL, drop_static, 0u, 0u };
}

SlimeOption_Callback_I32_to_I32_Ts cb_ret_make_opt_cb(int32_t mode) {
    SlimeOption_Callback_I32_to_I32_Ts out;
    memset(&out, 0, sizeof(out));
    if (mode == 1) {
        out.is_some = 1u;
        out.value = cb_ret_make_mul(5);
    } else if (mode == 2) {
        out.is_some = 1u;
        out.value = cb_ret_make_null_cb();
    }
    return out;
}

CbHolder cb_ret_make_holder(int32_t factor) {
    CbHolder h;
    h.cb = cb_ret_make_mul(factor);
    return h;
}

static uint8_t neg_fn(void *ud, uint8_t b) { (void)ud; return b ? 0u : 1u; }
SlimeCallback_Bool_to_Bool cb_ret_make_neg(void) {
    return (SlimeCallback_Bool_to_Bool){ neg_fn, NULL, drop_static, 0u, 0u };
}

static void ping_fn(void *ud) { (void)ud; atomic_fetch_add(&g_pings, 1); }
SlimeCallback_Void_to_Void cb_ret_make_ping(void) {
    return (SlimeCallback_Void_to_Void){ ping_fn, NULL, drop_static, 0u, 0u };
}

static void ac_fn(void *ud, const SlimeAbiError *err, const uint8_t *ptr, size_t len) {
    (void)ud;
    static const char expected[] = "ok-\xf0\x9f\x98\x80\0end";
    atomic_fetch_add(&g_ac_calls, 1);
    atomic_store(&g_ac_code, err ? err->code : -99);
    atomic_store(&g_ac_domain, err ? (int)err->domain : -99);
    int matched = (err && err->message.ptr && err->message.len == sizeof(expected) - 1u
                   && memcmp(err->message.ptr, expected, sizeof(expected) - 1u) == 0);
    atomic_store(&g_ac_msg_match, matched);
    uint64_t val = 0u;
    if (ptr && len == sizeof(val)) memcpy(&val, ptr, sizeof(val));
    atomic_store(&g_ac_val, val);
    atomic_store(&g_ac_lens, (int)((err ? err->message.len : 0u) * 100u + len));
}

SlimeAsyncCompletion_U64 cb_ret_make_async(void) {
    return (SlimeAsyncCompletion_U64){ ac_fn, NULL, drop_static, NULL, 0u, 0u };
}

SlimeAsyncCompletion_U64 cb_ret_make_null_async(void) {
    return (SlimeAsyncCompletion_U64){ NULL, NULL, drop_static, NULL, 0u, 0u };
}

int32_t cb_ret_stats_drops(void) { return atomic_load(&g_drops); }
int32_t cb_ret_stats_pings(void) { return atomic_load(&g_pings); }
int32_t cb_ret_stats_ac_calls(void) { return atomic_load(&g_ac_calls); }
int32_t cb_ret_stats_ac_code(void) { return atomic_load(&g_ac_code); }
int32_t cb_ret_stats_ac_domain(void) { return atomic_load(&g_ac_domain); }
uint8_t cb_ret_stats_ac_msg_match(void) { return atomic_load(&g_ac_msg_match) ? 1u : 0u; }
uint64_t cb_ret_stats_ac_val(void) { return atomic_load(&g_ac_val); }
int32_t cb_ret_stats_ac_lens(void) { return atomic_load(&g_ac_lens); }
void cb_ret_reset_stats(void) {
    atomic_store(&g_drops, 0);
    atomic_store(&g_pings, 0);
    atomic_store(&g_ac_calls, 0);
    atomic_store(&g_ac_code, -1);
    atomic_store(&g_ac_domain, -1);
    atomic_store(&g_ac_msg_match, 0);
    atomic_store(&g_ac_val, 0u);
    atomic_store(&g_ac_lens, -1);
}
"#;

    let java_main = r#"
import slime.generated.CbRetJni;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;

public class RunCbRet {
    static void check(boolean ok, String msg) {
        if (!ok) throw new AssertionError(msg);
    }

    public static void main(String[] args) throws Exception {
        System.load(args[0]);
        CbRetJni.reset_stats();

        // 1. Direct Callback return, repeated calls, explicit double-close, use-after-close.
        var cb = CbRetJni.make_mul(7);
        check(cb.invoke(6) == 42, "cb 6*7");
        check(cb.invoke(-3) == -21, "cb -3*7");
        check(CbRetJni.stats_drops() == 0, "not dropped yet");
        ((AutoCloseable) cb).close();
        ((AutoCloseable) cb).close();
        check(CbRetJni.stats_drops() == 1, "dropped once");
        boolean threw = false;
        try { cb.invoke(1); } catch (IllegalStateException expected) { threw = true; }
        check(threw, "use after close must throw");

        // 2. NULL fn pointer drops context once and returns null.
        check(CbRetJni.make_null_cb() == null, "null cb");
        check(CbRetJni.stats_drops() == 2, "null cb dropped");

        // 3. Option<Callback> (None, Some valid, Some NULL fn) and Struct { cb }.
        var optNone = CbRetJni.make_opt_cb(0);
        check(!optNone.isSome, "opt none");
        var optSome = CbRetJni.make_opt_cb(1);
        check(optSome.isSome && optSome.value.invoke(9) == 45, "opt some");
        ((AutoCloseable) optSome.value).close();
        check(CbRetJni.stats_drops() == 3, "opt some dropped");
        var optNull = CbRetJni.make_opt_cb(2);
        check(optNull.isSome && optNull.value == null, "opt some null");
        check(CbRetJni.stats_drops() == 4, "opt some null dropped");
        var holder = CbRetJni.make_holder(11);
        check(holder.cb.invoke(4) == 44, "holder cb");
        ((AutoCloseable) holder.cb).close();
        check(CbRetJni.stats_drops() == 5, "holder dropped");

        // 4. Bool->Bool and 0-arg Void callbacks.
        var neg = CbRetJni.make_neg();
        check(!neg.invoke(true) && neg.invoke(false), "neg bool");
        ((AutoCloseable) neg).close();
        var ping = CbRetJni.make_ping();
        ping.invoke();
        ping.invoke();
        check(CbRetJni.stats_pings() == 2, "pings");
        ((AutoCloseable) ping).close();
        check(CbRetJni.stats_drops() == 7, "bool+void drops");

        // 5. AsyncCompletion: UTF-8 + embedded NUL + bytes payload + auto drop_ctx once + reject 2nd call.
        var ac = CbRetJni.make_async();
        byte[] payload = ByteBuffer.allocate(8).order(ByteOrder.nativeOrder()).putLong(99887766L).array();
        ac.onComplete(0, "ok-\uD83D\uDE00\0end", payload);
        check(CbRetJni.stats_ac_calls() == 1, "ac call count");
        check(CbRetJni.stats_ac_code() == 0 && CbRetJni.stats_ac_domain() == 0, "ac ok status");
        check(CbRetJni.stats_ac_msg_match(), "ac utf8+nul match");
        check(CbRetJni.stats_ac_val() == 99887766L, "ac payload");
        check(CbRetJni.stats_ac_lens() == 1108, "ac lens=" + CbRetJni.stats_ac_lens());
        check(CbRetJni.stats_drops() == 8, "ac auto dropped once");
        threw = false;
        try { ac.onComplete(1, "dup", null); } catch (IllegalStateException expected) { threw = true; }
        check(threw && CbRetJni.stats_ac_calls() == 1 && CbRetJni.stats_drops() == 8, "ac second call rejected");

        // 6. AsyncCompletion error with null msg and null bytes, plus uncompleted close, plus NULL on_complete.
        var acErr = CbRetJni.make_async();
        acErr.onComplete(18, null, null);
        check(CbRetJni.stats_ac_code() == 18 && CbRetJni.stats_ac_domain() == 2, "ac err status");
        check(CbRetJni.stats_ac_lens() == 0, "ac null lens");
        check(CbRetJni.stats_drops() == 9, "ac err dropped");
        var acUnused = CbRetJni.make_async();
        ((AutoCloseable) acUnused).close();
        check(CbRetJni.stats_drops() == 10, "ac unused dropped");
        threw = false;
        try { acUnused.onComplete(0, null, null); } catch (IllegalStateException expected) { threw = true; }
        check(threw, "ac after close rejected");
        check(CbRetJni.make_null_async() == null, "null async");
        check(CbRetJni.stats_drops() == 11, "null async dropped");

        // 7. Concurrent invoke vs close race (atomic refcount must drop exactly once with no crash).
        int baseDrops = CbRetJni.stats_drops();
        int rounds = 200;
        for (int i = 0; i < rounds; i++) {
            final var raceCb = CbRetJni.make_mul(3);
            Thread t1 = new Thread(() -> {
                try {
                    int v = raceCb.invoke(7);
                    if (v != 21) throw new AssertionError("race v=" + v);
                } catch (IllegalStateException expected) {}
            });
            Thread t2 = new Thread(() -> {
                try { ((AutoCloseable) raceCb).close(); } catch (Exception e) { throw new RuntimeException(e); }
            });
            t1.start(); t2.start();
            t1.join(); t2.join();
        }
        check(CbRetJni.stats_drops() == baseDrops + rounds, "race drops=" + (CbRetJni.stats_drops() - baseDrops));

        // 7b. Deferred close: close() while invoke() is in-flight must NOT drop_ctx until invoke() exits.
        int preSlowDrops = CbRetJni.stats_drops();
        final var slowCb = CbRetJni.make_slow_cb();
        final int[] slowResult = new int[1];
        Thread caller = new Thread(() -> slowResult[0] = slowCb.invoke(7));
        caller.start();
        for (int i = 0; i < 200 && CbRetJni.stats_in_flight() == 0; i++) Thread.sleep(2);
        check(CbRetJni.stats_in_flight() == 1, "slow cb did not enter");
        ((AutoCloseable) slowCb).close();
        check(CbRetJni.stats_drops() == preSlowDrops, "close() dropped ctx while invoke() in flight");
        threw = false;
        try { slowCb.invoke(1); } catch (IllegalStateException expected) { threw = true; }
        check(threw, "new invoke() after closing must reject while old call is in flight");
        CbRetJni.release_slow();
        caller.join();
        check(slowResult[0] == 107, "slow result=" + slowResult[0]);
        check(CbRetJni.stats_drops() == preSlowDrops + 1, "ctx not dropped after in-flight invoke exited");

        // 8. Cleaner fallback drops unclosed callback once reclaimed.
        int preGcDrops = CbRetJni.stats_drops();
        for (int i = 0; i < 4; i++) {
            CbRetJni.make_mul(2).invoke(1);
        }
        for (int i = 0; i < 20 && CbRetJni.stats_drops() < preGcDrops + 4; i++) {
            System.gc();
            Thread.sleep(50);
        }
        check(CbRetJni.stats_drops() == preGcDrops + 4, "cleaner drops=" + (CbRetJni.stats_drops() - preGcDrops));

        System.out.println("P07_KT_CB_RET_OK");
    }
}
"#;

    let dir = TempDir::new("live");
    let out = compile_jni_pair(&dir.0, &jbin, &m, c_impl, "RunCbRet", java_main);
    assert!(
        !out.contains("WARNING in native method"),
        "java -Xcheck:jni warning:\n{out}"
    );
    assert!(out.contains("P07_KT_CB_RET_OK"), "out={out}");

    if Command::new(jvm::kotlin_launcher())
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let kt = emit_kotlin_package(
            &m,
            &KotlinEmitOptions {
                lib_name: "cb_ret_jni".to_owned(),
                ..KotlinEmitOptions::default()
            },
        )
        .expect("emit kt");
        let kt_src = dir.0.join("CbRet.kt");
        let kt_main = dir.0.join("Main.kt");
        let kt_jar = dir.0.join("cb_ret.jar");
        fs::write(&kt_src, &kt.kotlin_src).expect("write CbRet.kt");
        fs::write(
            &kt_main,
            "import slime.generated.CbRet\n\
             fun main(args: Array<String>) {\n\
             \x20   CbRet.load(args[0])\n\
             \x20   val cb = CbRet.make_mul(7)\n\
             \x20   check(cb.invoke(6) == 42)\n\
             \x20   (cb as AutoCloseable).close()\n\
             \x20   println(\"P07_KT_CB_RET_KOTLIN_OK\")\n\
             }\n",
        )
        .expect("write Main.kt");
        run_cmd(
            Command::new(jvm::kotlin_launcher())
                .arg("-cp")
                .arg(&dir.0)
                .arg(&kt_src)
                .arg(&kt_main)
                .arg("-include-runtime")
                .arg("-d")
                .arg(&kt_jar),
            "kotlinc Main.kt",
        );
        let cp = std::env::join_paths([&kt_jar, &dir.0]).expect("cp");
        let mut krun = Command::new(jbin.join("java"));
        if !cfg!(windows) {
            krun.env("DYLD_LIBRARY_PATH", &dir.0)
                .env("LD_LIBRARY_PATH", &dir.0);
        }
        let kout = run_cmd(
            krun.args(["-Xcheck:jni", "-cp"])
                .arg(&cp)
                .arg("MainKt")
                .arg(dir.0.join(dylib_name("cb_ret_jni"))),
            "java -Xcheck:jni MainKt",
        );
        assert!(
            !kout.contains("WARNING in native method"),
            "kotlinc -Xcheck:jni warning:\n{kout}"
        );
        assert!(kout.contains("P07_KT_CB_RET_KOTLIN_OK"), "kout={kout}");
    }
}
