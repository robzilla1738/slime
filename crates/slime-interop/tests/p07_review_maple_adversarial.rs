//! Blind adversarial review tests for P07 PR #519 (Kotlin Callback/AsyncCompletion returns & sandbox).

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_interop::c_emit::{emit_c_header, CEmitOptions};
use slime_interop::kotlin_emit::{emit_kotlin_package, KotlinEmitOptions};
use slime_interop::{AbiFunc, AbiType, ExportModule};

fn make_temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_p07_maple_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp");
    dir
}

fn jni_include_dirs() -> (PathBuf, PathBuf) {
    let base = PathBuf::from("/opt/homebrew/opt/openjdk@21/include");
    (base.clone(), base.join("darwin"))
}

fn java_bin(tool: &str) -> PathBuf {
    let p = PathBuf::from(format!("/opt/homebrew/opt/openjdk@21/bin/{tool}"));
    if p.exists() {
        p
    } else {
        PathBuf::from(tool)
    }
}

fn make_cb_ac_module() -> ExportModule {
    let mut m = ExportModule::new("maplecb");
    m.functions.push(AbiFunc {
        name: "make_cb".to_owned(),
        export_symbol: "maple_make_cb".to_owned(),
        doc: None,
        params: vec![],
        ret: AbiType::Callback {
            params: vec![AbiType::I32],
            ret: Box::new(AbiType::I32),
            thread_safe: true,
            reentrant: false,
        },
        no_alloc: true,
    });
    m.functions.push(AbiFunc {
        name: "make_null_cb".to_owned(),
        export_symbol: "maple_make_null_cb".to_owned(),
        doc: None,
        params: vec![],
        ret: AbiType::Callback {
            params: vec![AbiType::I32],
            ret: Box::new(AbiType::I32),
            thread_safe: true,
            reentrant: false,
        },
        no_alloc: true,
    });
    m.functions.push(AbiFunc {
        name: "make_ac".to_owned(),
        export_symbol: "maple_make_ac".to_owned(),
        doc: None,
        params: vec![],
        ret: AbiType::AsyncCompletion {
            result: Box::new(AbiType::U64),
        },
        no_alloc: true,
    });
    m.functions.push(AbiFunc {
        name: "stats_dropped".to_owned(),
        export_symbol: "maple_stats_dropped".to_owned(),
        doc: None,
        params: vec![],
        ret: AbiType::I32,
        no_alloc: true,
    });
    m.functions.push(AbiFunc {
        name: "stats_nul_err".to_owned(),
        export_symbol: "maple_stats_nul_err".to_owned(),
        doc: None,
        params: vec![],
        ret: AbiType::I32,
        no_alloc: true,
    });
    m
}

#[test]
fn p07_kotlin_non_scalar_callback_rejected() {
    // Wave 1G (29fb7e44) implemented Str/Handle callback params via slime_jni_str_to_c
    // + slime_jni_tmp_free. Verify that path succeeds and genuinely unsupported
    // non-scalar params (Slice/Array) and Java->C borrowed-Str returns remain rejected.
    let mut supported = ExportModule::new("strcb");
    supported.functions.push(AbiFunc {
        name: "ret_str_cb".to_owned(),
        export_symbol: "strcb_ret".to_owned(),
        doc: None,
        params: vec![],
        ret: AbiType::Callback {
            params: vec![AbiType::Str],
            ret: Box::new(AbiType::I32),
            thread_safe: false,
            reentrant: false,
        },
        no_alloc: true,
    });
    let pkg = emit_kotlin_package(&supported, &KotlinEmitOptions::default()).expect("Wave 1G Str cb");
    assert!(pkg.jni_c_src.contains("slime_jni_str_to_c"));
    assert!(pkg.jni_c_src.contains("slime_jni_tmp_free"));

    for bad_param in [
        AbiType::Slice { elem: Box::new(AbiType::I32), mutable: false },
        AbiType::Array(Box::new(AbiType::I32), 4),
    ] {
        let mut m = ExportModule::new("badcb");
        m.functions.push(AbiFunc {
            name: "ret_bad".to_owned(),
            export_symbol: "bad_ret".to_owned(),
            doc: None,
            params: vec![],
            ret: AbiType::Callback {
                params: vec![bad_param.clone()],
                ret: Box::new(AbiType::I32),
                thread_safe: false,
                reentrant: false,
            },
            no_alloc: true,
        });
        assert!(
            emit_kotlin_package(&m, &KotlinEmitOptions::default()).is_err(),
            "unsupported Callback parameter {bad_param:?} must remain rejected"
        );
    }

    let mut bad_ret = ExportModule::new("badcbret");
    bad_ret.functions.push(AbiFunc {
        name: "set_bad".to_owned(),
        export_symbol: "bad_set".to_owned(),
        doc: None,
        params: vec![slime_interop::abi::AbiParam {
            name: "cb".to_owned(),
            ty: AbiType::Callback {
                params: vec![AbiType::I32],
                ret: Box::new(AbiType::Str),
                thread_safe: false,
                reentrant: false,
            },
        }],
        ret: AbiType::Void,
        no_alloc: true,
    });
    assert!(
        emit_kotlin_package(&bad_ret, &KotlinEmitOptions::default()).is_err(),
        "Java->C Callback returning borrowed Str must remain rejected"
    );
}

#[test]
fn p07_kotlin_cb_and_ac_lifecycle_under_xcheck_jni() {
    let m = make_cb_ac_module();
    let header = emit_c_header(&m, &CEmitOptions::default()).expect("c header");
    let pkg = emit_kotlin_package(
        &m,
        &KotlinEmitOptions {
            jvm_package: "com.slime.maple".to_owned(),
            ..KotlinEmitOptions::default()
        },
    )
    .expect("kotlin pkg");

    let dir = make_temp_dir("jni_life");
    let pkg_dir = dir.join("com/slime/maple");
    fs::create_dir_all(&pkg_dir).expect("mkdir pkg");
    fs::write(dir.join("maplecb.h"), &header).expect("write h");
    fs::write(dir.join("maplecb_jni.c"), &pkg.jni_c_src).expect("write jni c");
    fs::write(pkg_dir.join("MaplecbJni.java"), &pkg.java_jni_src).expect("write java");

    let native_c = r#"
#include "maplecb.h"
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

static _Atomic int g_dropped = 0;
static _Atomic int g_nul_ok = 0;

static void drop_one(void *ud) {
    int *p = (int *)ud;
    if (p) {
        free(p);
        atomic_fetch_add(&g_dropped, 1);
    }
}

static int32_t cb_impl(void *ud, int32_t x) {
    int *bias = (int *)ud;
    return (*bias) + x * 2;
}

static void ac_impl(void *ud, const SlimeAbiError *err, const uint8_t *ptr, size_t len) {
    (void)ud;
    if (err && err->code == 7 && err->message.ptr && err->message.len == 3u
        && err->message.ptr[0] == 'a' && err->message.ptr[1] == '\0' && err->message.ptr[2] == 'b'
        && ptr && len == 2u && ptr[0] == 9u && ptr[1] == 8u) {
        atomic_store(&g_nul_ok, 1);
    }
}

SlimeCbI32ToI32 maple_make_cb(void) {
    int *bias = (int *)malloc(sizeof(int));
    *bias = 100;
    SlimeCbI32ToI32 cb;
    cb.fn = cb_impl;
    cb.user_data = bias;
    cb.drop_ctx = drop_one;
    return cb;
}

SlimeCbI32ToI32 maple_make_null_cb(void) {
    int *bias = (int *)malloc(sizeof(int));
    *bias = 1;
    SlimeCbI32ToI32 cb;
    cb.fn = NULL;
    cb.user_data = bias;
    cb.drop_ctx = drop_one;
    return cb;
}

SlimeAsyncCompletionU64 maple_make_ac(void) {
    int *tag = (int *)malloc(sizeof(int));
    *tag = 42;
    SlimeAsyncCompletionU64 ac;
    ac.on_complete = ac_impl;
    ac.user_data = tag;
    ac.drop_ctx = drop_one;
    return ac;
}

int32_t maple_stats_dropped(void) { return atomic_load(&g_dropped); }
int32_t maple_stats_nul_err(void) { return atomic_load(&g_nul_ok); }
"#;
    let cb_name = extract_typedef_name(&header, "fn;");
    let ac_name = extract_typedef_name(&header, "on_complete;");
    let native_c = native_c
        .replace("SlimeCbI32ToI32", &cb_name)
        .replace("SlimeAsyncCompletionU64", &ac_name);
    fs::write(dir.join("native.c"), native_c).expect("write native.c");

    let driver = format!(
        r#"
package com.slime.maple;
public class Driver {{
    public static void main(String[] args) {{
        System.load(args[0]);
        if (MaplecbJni.make_null_cb() != null) throw new AssertionError("null fn must yield null");
        if (MaplecbJni.stats_dropped() != 1) throw new AssertionError("null fn must drop ctx");

        var cb = (AutoCloseable & MaplecbJni.{cb_name}) MaplecbJni.make_cb();
        int v = ((MaplecbJni.{cb_name})cb).invoke(5);
        if (v != 110) throw new AssertionError("unexpected cb result: " + v);
        try {{
            cb.close();
            cb.close(); // idempotent double close
        }} catch (Exception e) {{
            throw new AssertionError(e);
        }}
        if (MaplecbJni.stats_dropped() != 2) throw new AssertionError("double close must drop once");
        boolean threw = false;
        try {{
            ((MaplecbJni.{cb_name})cb).invoke(1);
        }} catch (IllegalStateException expected) {{
            threw = true;
        }}
        if (!threw) throw new AssertionError("invoke after close must throw");

        var ac = (AutoCloseable & MaplecbJni.{ac_name}) MaplecbJni.make_ac();
        ((MaplecbJni.{ac_name})ac).onComplete(7, "a\0b", new byte[]{{9, 8}});
        if (MaplecbJni.stats_nul_err() != 1) throw new AssertionError("embedded NUL err mismatch");
        boolean acThrew = false;
        try {{
            ((MaplecbJni.{ac_name})ac).onComplete(7, "x", null);
        }} catch (IllegalStateException expected) {{
            acThrew = true;
        }}
        if (!acThrew) throw new AssertionError("second onComplete must throw");
        try {{
            ac.close();
        }} catch (Exception e) {{
            throw new AssertionError(e);
        }}
        if (MaplecbJni.stats_dropped() != 3) throw new AssertionError("ac drop count mismatch");
        System.out.println("JNI_LIFE_OK");
    }}
}}
"#
    );
    fs::write(pkg_dir.join("Driver.java"), driver).expect("write Driver.java");

    let (inc, inc_os) = jni_include_dirs();
    let dylib = dir.join("libmaplecb.dylib");
    let cc = Command::new("clang")
        .args([
            "-std=c11",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-shared",
            "-fPIC",
            &format!("-I{}", inc.display()),
            &format!("-I{}", inc_os.display()),
            &format!("-I{}", dir.display()),
        ])
        .arg(dir.join("native.c"))
        .arg(dir.join("maplecb_jni.c"))
        .arg("-o")
        .arg(&dylib)
        .output()
        .expect("clang");
    assert!(
        cc.status.success(),
        "clang failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&cc.stdout),
        String::from_utf8_lossy(&cc.stderr)
    );

    let jc = Command::new(java_bin("javac"))
        .arg("-d")
        .arg(&dir)
        .arg(pkg_dir.join("MaplecbJni.java"))
        .arg(pkg_dir.join("Driver.java"))
        .output()
        .expect("javac");
    assert!(
        jc.status.success(),
        "javac failed:\n{}",
        String::from_utf8_lossy(&jc.stderr)
    );

    let jr = Command::new(java_bin("java"))
        .args(["-Xcheck:jni", "-cp"])
        .arg(&dir)
        .arg("com.slime.maple.Driver")
        .arg(&dylib)
        .output()
        .expect("java");
    let _ = fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&jr.stdout);
    let stderr = String::from_utf8_lossy(&jr.stderr);
    assert!(jr.status.success(), "java failed: stdout={stdout} stderr={stderr}");
    assert!(stdout.contains("JNI_LIFE_OK"), "missing ok: {stdout}");
    assert!(!stderr.contains("WARNING"), "JNI warnings: {stderr}");
}

#[test]
fn p07_kotlin_native_cb_guards_close_against_in_flight_invoke() {
    // Regression guard against UAF when Thread A passes `closed.get() == false`
    // and is preempted before entering `invokeNative_*` while Thread B executes
    // `close()` -> `cleanable.clean()` -> `dropNative_*` -> `free(c)`.
    let m = make_cb_ac_module();
    let pkg = emit_kotlin_package(
        &m,
        &KotlinEmitOptions {
            jvm_package: "com.slime.maple".to_owned(),
            ..KotlinEmitOptions::default()
        },
    )
    .expect("kotlin pkg");
    let java = &pkg.java_jni_src;
    assert!(
        !java.contains("if (closed.get()) throw new IllegalStateException")
            || !java.contains("if (closed.compareAndSet(false, true)) cleanable.clean();"),
        "Generated Native Callback/AsyncCompletion checks `closed.get()` without \
         tracking in-flight callers before calling `cleanable.clean()` (free(c)), \
         allowing a heap-use-after-free in `slime_jni_ref_enter(&c->dropped, &c->refs)` \
         when Thread B closes between Thread A's `closed.get()` and `invokeNative_*`/`completeNative_*`."
    );
}

#[cfg(target_os = "macos")]
#[test]
fn p07_sandbox_seatbelt_denies_metadata_and_xattr_and_seccomp_fits() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let sandbox_c = repo_root.join("runtime/slime-rt-abi/slime_sandbox.c");
    let sb_src = fs::read_to_string(&sandbox_c).expect("read slime_sandbox.c");
    // Verify seccomp BPF budget cannot silently drop DENY_NR rules (max 2 instrs each + header + allow).
    let deny_calls = sb_src.matches("DENY_NR(").count().saturating_sub(1); // exclude #define
    let max_bpf = 6 + deny_calls * 2 + 1;
    assert!(
        max_bpf <= 200,
        "Linux seccomp filter worst-case {max_bpf} instructions exceeds f[200]"
    );
    for required in [
        "SYS_newfstatat",
        "SYS_faccessat",
        "SYS_readlinkat",
        "SYS_getdents64",
        "SYS_getxattr",
        "SYS_lgetxattr",
        "SYS_listxattr",
        "SYS_llistxattr",
        "SYS_stat",
        "SYS_lstat",
        "SYS_access",
        "SYS_readlink",
        "SYS_getdents",
        "SYS_statx",
        "SYS_faccessat2",
    ] {
        assert!(sb_src.contains(required), "missing seccomp rule for {required}");
    }

    let dir = make_temp_dir("seatbelt");
    let probe_src = r#"
#include "slime_sandbox.h"
#include <assert.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/xattr.h>
#include <unistd.h>

static int32_t probe_handler(
    void *ctx, uint32_t op, const uint8_t *req_ptr, size_t req_len,
    uint8_t *resp_buf, size_t resp_cap, size_t *out_resp_len
) {
    (void)ctx; (void)op; (void)req_len;
    const char *path = (const char *)req_ptr;
    const char *sep = strchr(path, '|');
    char file_p[256], link_p[256], dir_p[256];
    const char *sep2 = sep ? strchr(sep + 1, '|') : NULL;
    assert(sep && sep2);
    size_t n1 = (size_t)(sep - path);
    size_t n2 = (size_t)(sep2 - (sep + 1));
    memcpy(file_p, path, n1); file_p[n1] = '\0';
    memcpy(link_p, sep + 1, n2); link_p[n2] = '\0';
    strncpy(dir_p, sep2 + 1, sizeof(dir_p) - 1); dir_p[sizeof(dir_p) - 1] = '\0';

    int res[7];
    struct stat st;
    errno = 0; res[0] = (stat(file_p, &st) == 0) ? 0 : errno;
    errno = 0; res[1] = (lstat(link_p, &st) == 0) ? 0 : errno;
    errno = 0; res[2] = (access(file_p, F_OK) == 0) ? 0 : errno;
    errno = 0; res[3] = (faccessat(AT_FDCWD, file_p, F_OK, 0) == 0) ? 0 : errno;
    char lbuf[64];
    errno = 0; res[4] = (readlink(link_p, lbuf, sizeof(lbuf)) >= 0) ? 0 : errno;
    errno = 0; DIR *d = opendir(dir_p); res[5] = d ? 0 : errno; if (d) closedir(d);
    char xbuf[64];
    errno = 0; res[6] = (getxattr(file_p, "user.slime_p07", xbuf, sizeof(xbuf), 0, 0) >= 0) ? 0 : errno;

    if (sizeof(res) > resp_cap) return SLIME_ABI_ERR_BUFFER_TOO_SMALL;
    memcpy(resp_buf, res, sizeof(res));
    *out_resp_len = sizeof(res);
    return SLIME_ABI_OK;
}

int main(int argc, char **argv) {
    assert(argc == 4);
    const char *file_p = argv[1];
    const char *link_p = argv[2];
    const char *dir_p = argv[3];
    /* Control: all probes succeed outside sandbox. */
    struct stat st;
    assert(stat(file_p, &st) == 0);
    assert(lstat(link_p, &st) == 0);
    assert(access(file_p, F_OK) == 0);
    assert(faccessat(AT_FDCWD, file_p, F_OK, 0) == 0);
    char lbuf[64];
    assert(readlink(link_p, lbuf, sizeof(lbuf)) > 0);
    DIR *d = opendir(dir_p); assert(d != NULL); closedir(d);
    char xbuf[64];
    assert(getxattr(file_p, "user.slime_p07", xbuf, sizeof(xbuf), 0, 0) >= 0);

    char payload[768];
    snprintf(payload, sizeof(payload), "%s|%s|%s", file_p, link_p, dir_p);
    SlimeSandbox sb; SlimeAbiError err = {0};
    SlimeSandboxLimits lim = { 0, 3u, 0, 500u, 4096u, SLIME_SANDBOX_CONFINE_FS | SLIME_SANDBOX_CONFINE_NET | SLIME_SANDBOX_CONFINE_STRICT };
    assert(slime_sandbox_spawn(&sb, &lim, probe_handler, NULL, &err) == SLIME_ABI_OK);
    assert(sb.applied_confinement != 0u);
    int res[7] = {0};
    size_t out_len = 0;
    assert(slime_sandbox_call(&sb, 1u, (const uint8_t *)payload, strlen(payload) + 1u,
                              (uint8_t *)res, sizeof(res), &out_len, NULL, &err) == SLIME_ABI_OK);
    assert(out_len == sizeof(res));
    for (int i = 0; i < 7; i++) {
        if (!(res[i] == EACCES || res[i] == EPERM)) {
            fprintf(stderr, "probe[%d] leaked errno=%d\n", i, res[i]);
            return 1;
        }
    }
    assert(slime_sandbox_destroy(&sb, &err) == SLIME_ABI_OK);
    puts("SEATBELT_META_OK");
    return 0;
}
"#;
    let probe_c = dir.join("probe.c");
    let exe = dir.join("probe");
    let target_file = dir.join("secret.txt");
    let target_link = dir.join("secret.lnk");
    fs::write(&target_file, "topsecret").expect("write secret");
    std::os::unix::fs::symlink(&target_file, &target_link).expect("symlink");
    // Set an xattr so control succeeds outside sandbox.
    let sx = Command::new("xattr")
        .args(["-w", "user.slime_p07", "val"])
        .arg(&target_file)
        .output()
        .expect("xattr");
    assert!(sx.status.success(), "xattr failed");
    fs::write(&probe_c, probe_src).expect("write probe.c");

    let inc_abi = repo_root.join("runtime/slime-rt-abi");
    let inc_c = repo_root.join("runtime/slime-rt-c");
    let abi_c = repo_root.join("runtime/slime-rt-abi/slime_abi_v1.c");
    let own_c = repo_root.join("runtime/slime-rt-abi/slime_ownership_debug.c");
    let cc = Command::new("clang")
        .args([
            "-std=c11",
            "-O1",
            "-g",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-fsanitize=address,undefined",
            &format!("-I{}", inc_abi.display()),
            &format!("-I{}", inc_c.display()),
        ])
        .arg(&probe_c)
        .arg(&sandbox_c)
        .arg(&abi_c)
        .arg(&own_c)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("clang sandbox");
    assert!(
        cc.status.success(),
        "clang sandbox failed:\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );
    let run = Command::new(&exe)
        .env("ASAN_OPTIONS", "detect_leaks=0:halt_on_error=1")
        .arg(&target_file)
        .arg(&target_link)
        .arg(&dir)
        .output()
        .expect("run sandbox probe");
    let _ = fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "sandbox probe failed: stdout={stdout} stderr={stderr}");
    assert!(stdout.contains("SEATBELT_META_OK"), "missing ok: {stdout}");
}

fn extract_typedef_name(header: &str, field_suffix: &str) -> String {
    let lines: Vec<&str> = header.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        if line.trim().ends_with(field_suffix) {
            for next in &lines[i..] {
                if let Some(rest) = next.trim().strip_prefix("} ") {
                    return rest.trim_end_matches(';').trim().to_owned();
                }
            }
        }
    }
    panic!("could not find typedef containing {field_suffix} in header:\n{header}");
}
