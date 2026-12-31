//! Independent blind adversarial review tests for P07 closure PR #124:
//! - `kotlin_emit.rs`: nested `Struct` JNI marshaling, all scalar types, `String`/nulls,
//!   buffer lifetime, local-ref & byte-array leak audit under `-Xcheck:jni` and ASan/UBSan
//!   mock `JNIEnv`, cycle/invalid-field rejection.
//! - `ts_emit.rs`: 1,000,000-element `Int32Array` zero-copy (including negative values),
//!   aligned subarrays, `U64` unsigned returns, external fallback copy/writeback,
//!   two-slice grow during marshaling, `WebAssembly.Memory.grow()` before and inside calls.
//! - `cpp_bind.rs`: `Calc` const/mut methods, template specializations, `std::string_view`,
//!   `const std::vector<T> &`, C++20 `std::span<T>`, constness, exception containment,
//!   null guards, ASan/UBSan lifetime, and real-world C++ header hazards.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use slime_interop::cpp_bind::is_zero_copy_cpp_container;
use slime_interop::{
    bind_cpp_header, emit_c_header, emit_kotlin_package, emit_mjs_wrapper, AbiEnum,
    AbiEnumVariant, AbiField, AbiFunc, AbiParam, AbiStruct, AbiType, BudgetDecl, CEmitOptions,
    CppBindOptions, EnumId, ExportModule, HandleId, KotlinEmitOptions, OpaqueHandle, StructId,
    TsEmitOptions, MILLION_ELEM_LEN,
};

struct CleanDir(PathBuf);

impl CleanDir {
    fn new(label: &str) -> Self {
        let dir = env::temp_dir().join(format!(
            "slime_p07_closure_rev_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for CleanDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn has_tool(name: &str) -> bool {
    Command::new(if cfg!(windows) { "where" } else { "which" })
        .arg(name)
        .output()
        .is_ok_and(|o| o.status.success())
}

fn run_raw(cmd: &mut Command) -> Output {
    cmd.output().expect("spawn command")
}

fn run_ok(cmd: &mut Command, label: &str) -> String {
    let out = cmd.output().unwrap_or_else(|e| panic!("{label}: failed to spawn: {e}"));
    assert!(
        out.status.success(),
        "{label} failed (status {:?}):\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn dylib_name(stem: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("lib{stem}.dylib")
    } else if cfg!(windows) {
        format!("{stem}.dll")
    } else {
        format!("lib{stem}.so")
    }
}

fn find_jdk_bin() -> Option<PathBuf> {
    let path_javac = Command::new("which")
        .arg("javac")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            let p = PathBuf::from(String::from_utf8_lossy(&o.stdout).trim());
            let resolved = fs::canonicalize(&p).unwrap_or(p);
            resolved.parent().map(Path::to_path_buf)
        });
    let mut cands = Vec::new();
    if let Some(jh) = env::var_os("JAVA_HOME") {
        cands.push(PathBuf::from(jh).join("bin"));
    }
    cands.push(PathBuf::from("/opt/homebrew/opt/openjdk@21/bin"));
    cands.push(PathBuf::from("/usr/lib/jvm/java-21-openjdk-amd64/bin"));
    cands.push(PathBuf::from("/usr/lib/jvm/default-java/bin"));
    if let Some(p) = path_javac {
        cands.push(p);
    }
    cands
        .into_iter()
        .find(|p| p.join("javac").exists() && p.join("java").exists())
}

fn jni_include_args(jbin: &Path) -> Option<Vec<String>> {
    let home = jbin.parent()?;
    let inc1 = home.join("include");
    let inc2 = if cfg!(target_os = "macos") {
        inc1.join("darwin")
    } else {
        inc1.join("linux")
    };
    if !inc1.join("jni.h").exists() || !(inc2.exists() || inc1.join("jni_md.h").exists()) {
        return None;
    }
    let mut args = vec![format!("-I{}", inc1.display())];
    if inc2.exists() {
        args.push(format!("-I{}", inc2.display()));
    }
    Some(args)
}

fn nested_kotlin_module() -> ExportModule {
    ExportModule {
        name: "kt_adv".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        // Deliberately ordered Outer (0) -> Mid (1) -> Inner (2) to stress topological sorting.
        structs: vec![
            AbiStruct {
                name: "Outer".to_owned(),
                doc: None,
                fields: vec![
                    AbiField { name: "mid".to_owned(), doc: None, ty: AbiType::Struct(StructId(1)) },
                    AbiField { name: "flag".to_owned(), doc: None, ty: AbiType::Bool },
                    AbiField { name: "u64_v".to_owned(), doc: None, ty: AbiType::U64 },
                ],
            },
            AbiStruct {
                name: "Mid".to_owned(),
                doc: None,
                fields: vec![
                    AbiField { name: "inner".to_owned(), doc: None, ty: AbiType::Struct(StructId(2)) },
                    AbiField { name: "i8_v".to_owned(), doc: None, ty: AbiType::I8 },
                    AbiField { name: "u8_v".to_owned(), doc: None, ty: AbiType::U8 },
                    AbiField { name: "i16_v".to_owned(), doc: None, ty: AbiType::I16 },
                    AbiField { name: "u16_v".to_owned(), doc: None, ty: AbiType::U16 },
                    AbiField { name: "u32_v".to_owned(), doc: None, ty: AbiType::U32 },
                    AbiField { name: "i64_v".to_owned(), doc: None, ty: AbiType::I64 },
                    AbiField { name: "isz_v".to_owned(), doc: None, ty: AbiType::Isize },
                    AbiField { name: "usz_v".to_owned(), doc: None, ty: AbiType::Usize },
                    AbiField { name: "f32_v".to_owned(), doc: None, ty: AbiType::F32 },
                    AbiField { name: "f64_v".to_owned(), doc: None, ty: AbiType::F64 },
                ],
            },
            AbiStruct {
                name: "Inner".to_owned(),
                doc: None,
                fields: vec![AbiField { name: "x".to_owned(), doc: None, ty: AbiType::I32 }],
            },
        ],
        enums: vec![],
        handles: vec![],
        functions: vec![
            AbiFunc {
                name: "roundtrip".to_owned(),
                export_symbol: "kt_adv_roundtrip".to_owned(),
                doc: None,
                params: vec![
                    AbiParam { name: "tag".to_owned(), ty: AbiType::Str },
                    AbiParam { name: "o".to_owned(), ty: AbiType::Struct(StructId(0)) },
                    AbiParam {
                        name: "buf".to_owned(),
                        ty: AbiType::Slice { elem: Box::new(AbiType::I32), mutable: true },
                    },
                ],
                ret: AbiType::Struct(StructId(0)),
                no_alloc: false,
            },
            AbiFunc {
                name: "non_canon_bool".to_owned(),
                export_symbol: "kt_adv_non_canon_bool".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::Struct(StructId(0)),
                no_alloc: true,
            },
            AbiFunc {
                name: "slice_len".to_owned(),
                export_symbol: "kt_adv_slice_len".to_owned(),
                doc: None,
                params: vec![AbiParam {
                    name: "buf".to_owned(),
                    ty: AbiType::Slice { elem: Box::new(AbiType::I32), mutable: false },
                }],
                ret: AbiType::U64,
                no_alloc: true,
            },
        ],
    }
}

#[test]
fn adv_kotlin_nested_struct_live_jni_and_xcheck() {
    let Some(jbin) = find_jdk_bin() else {
        eprintln!("SKIP adv_kotlin_nested_struct_live_jni_and_xcheck: JDK not found");
        return;
    };
    let Some(inc_args) = jni_include_args(&jbin) else {
        eprintln!("SKIP adv_kotlin_nested_struct_live_jni_and_xcheck: JNI headers not found");
        return;
    };
    let dir = CleanDir::new("kt_live");
    let m = nested_kotlin_module();
    let pkg_opts = KotlinEmitOptions {
        jvm_package: "com.my_pkg.p07_adv".to_owned(),
        lib_name: "kt_adv".to_owned(),
        version: "0.1.0".to_owned(),
    };
    let kt_pkg = emit_kotlin_package(&m, &pkg_opts).expect("emit_kotlin_package");
    let c_hdr = emit_c_header(&m, &CEmitOptions::default()).expect("emit_c_header");

    let c_impl = r#"
#include "kt_adv.h"
#include <string.h>

Outer kt_adv_roundtrip(SlimeStr tag, Outer o, SlimeMutSlice_I32 buf) {
    /* Fold string byte sum (including embedded NUL / UTF-8) and buffer[0] into result. */
    int32_t acc = 0;
    if (tag.ptr != NULL) {
        for (size_t i = 0; i < tag.len; i++) acc += (uint8_t)tag.ptr[i];
    } else if (tag.len != 0) {
        acc = -999999; /* BUG: NULL ptr with non-zero len */
    }
    if (buf.ptr != NULL && buf.len > 0) {
        buf.ptr[0] = buf.ptr[0] + acc;
    }
    o.mid.inner.x = o.mid.inner.x + acc;
    return o;
}

Outer kt_adv_non_canon_bool(void) {
    Outer o;
    memset(&o, 0, sizeof(o));
    o.flag = 2; /* Non-canonical uint8_t bool */
    o.mid.inner.x = 7;
    return o;
}

uint64_t kt_adv_slice_len(SlimeSlice_I32 buf) {
    if (buf.ptr == NULL && buf.len != 0) return UINT64_MAX;
    if (buf.ptr == NULL) return 0xfeed0000ULL;
    return (uint64_t)buf.len;
}
"#;
    fs::write(dir.0.join("kt_adv.h"), &c_hdr).expect("write h");
    fs::write(dir.0.join("kt_adv.c"), c_impl).expect("write c");
    fs::write(dir.0.join("kt_adv_jni.c"), &kt_pkg.jni_c_src).expect("write jni c");
    let pkg_dir = dir.0.join("com/my_pkg/p07_adv");
    fs::create_dir_all(&pkg_dir).expect("mkdir pkg");
    fs::write(pkg_dir.join("KtAdvJni.java"), &kt_pkg.java_jni_src).expect("write java");
    fs::write(pkg_dir.join("KtAdv.kt"), &kt_pkg.kotlin_src).expect("write kt");

    let lib = dir.0.join(dylib_name("kt_adv"));
    let mut cc = Command::new("clang");
    cc.args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-shared"]);
    if !cfg!(windows) {
        cc.arg("-fPIC");
    }
    cc.args(&inc_args)
        .arg(format!("-I{}", dir.0.display()))
        .arg(dir.0.join("kt_adv.c"))
        .arg(dir.0.join("kt_adv_jni.c"))
        .arg("-o")
        .arg(&lib);
    run_ok(&mut cc, "compile libkt_adv");

    let java_driver = r#"
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.IntBuffer;
import java.nio.charset.StandardCharsets;
import com.my_pkg.p07_adv.KtAdvJni;

public class AdvRun {
    static int byteSum(String s) {
        if (s == null) return 0;
        int acc = 0;
        for (byte b : s.getBytes(StandardCharsets.UTF_8)) acc += (b & 0xff);
        return acc;
    }
    static void check(boolean ok, String msg) {
        if (!ok) throw new AssertionError("DEFECT: " + msg);
    }
    public static void main(String[] args) {
        System.load(args[0]);
        ByteBuffer db = ByteBuffer.allocateDirect(16).order(ByteOrder.nativeOrder());
        IntBuffer ib = db.asIntBuffer();

        // 1. All scalar types + boundary values + 3-level nested struct + UTF-8 emoji + embedded NUL.
        String tag = "h\u00e9llo\0\ud83d\ude80";
        int expectedAcc = byteSum(tag);
        KtAdvJni.Inner inner = new KtAdvJni.Inner(100);
        KtAdvJni.Mid mid = new KtAdvJni.Mid(
            inner, Byte.MIN_VALUE, (byte)0xff, Short.MIN_VALUE, (short)0xffff,
            -1, Long.MIN_VALUE, Long.MAX_VALUE, -1L, Float.NaN, Double.NEGATIVE_INFINITY
        );
        KtAdvJni.Outer outer = new KtAdvJni.Outer(mid, true, -1L);
        ib.put(0, 10);
        KtAdvJni.Outer out = KtAdvJni.roundtrip(tag, outer, db);
        check(out != null, "roundtrip returned null");
        check(out.flag, "bool field lost");
        check(out.u64_v == -1L, "u64 max lost: " + out.u64_v);
        check(out.mid.inner.x == 100 + expectedAcc, "inner.x mismatch: " + out.mid.inner.x);
        check(out.mid.i8_v == Byte.MIN_VALUE && out.mid.u8_v == (byte)0xff, "i8/u8 mismatch");
        check(out.mid.i16_v == Short.MIN_VALUE && out.mid.u16_v == (short)0xffff, "i16/u16 mismatch");
        check(out.mid.u32_v == -1 && out.mid.i64_v == Long.MIN_VALUE, "u32/i64 mismatch");
        check(out.mid.isz_v == Long.MAX_VALUE && out.mid.usz_v == -1L, "isize/usize mismatch");
        check(Float.isNaN(out.mid.f32_v) && Double.isInfinite(out.mid.f64_v) && out.mid.f64_v < 0, "float/double mismatch");
        check(ib.get(0) == 10 + expectedAcc, "direct buffer in-place mutation failed");

        // 2. Null String, empty String, null Outer, null nested Mid, null nested Inner, non-direct ByteBuffer.
        ib.put(0, 0);
        KtAdvJni.Outer nullTagOut = KtAdvJni.roundtrip(null, outer, db);
        check(nullTagOut != null && nullTagOut.mid.inner.x == 100, "null String failed");
        KtAdvJni.Outer emptyTagOut = KtAdvJni.roundtrip("", outer, db);
        check(emptyTagOut != null && emptyTagOut.mid.inner.x == 100, "empty String failed");

        boolean caught;
        caught = false;
        try { KtAdvJni.roundtrip("cleanup-check", null, db); } catch (IllegalArgumentException e) { caught = true; }
        check(caught, "null Outer must throw IAE");

        caught = false;
        try { KtAdvJni.roundtrip("cleanup-check", new KtAdvJni.Outer(null, false, 0L), db); } catch (IllegalArgumentException e) { caught = true; }
        check(caught, "null Mid must throw IAE");

        caught = false;
        try {
            KtAdvJni.Mid badMid = new KtAdvJni.Mid(null, (byte)0, (byte)0, (short)0, (short)0, 0, 0L, 0L, 0L, 0f, 0d);
            KtAdvJni.roundtrip("cleanup-check", new KtAdvJni.Outer(badMid, false, 0L), db);
        } catch (IllegalArgumentException e) { caught = true; }
        check(caught, "null Inner must throw IAE");

        caught = false;
        try { KtAdvJni.roundtrip("cleanup-check", outer, ByteBuffer.allocate(16)); } catch (IllegalArgumentException e) { caught = true; }
        check(caught, "heap ByteBuffer must throw IAE");

        // 3. Direct ByteBuffer slice() with non-zero position (8 bytes skipped -> len should be 2 i32s, not 4!).
        ByteBuffer sliced = db.duplicate();
        sliced.position(8);
        ByteBuffer sub = sliced.slice().order(ByteOrder.nativeOrder());
        long subLen = KtAdvJni.slice_len(sub);
        System.out.println("SUB_SLICE_LEN=" + subLen);

        // 4. Zero-length direct ByteBuffer.
        try {
            long zeroLen = KtAdvJni.slice_len(ByteBuffer.allocateDirect(0));
            System.out.println("ZERO_DIRECT_LEN=" + zeroLen);
        } catch (Throwable t) {
            System.out.println("ZERO_DIRECT_ERR=" + t);
        }

        // 5. Non-canonical bool returned from C (uint8_t value 2).
        KtAdvJni.Outer ncb = KtAdvJni.non_canon_bool();
        check(ncb.flag, "non-canonical uint8_t bool (2) must marshal to true");
        System.out.println("NON_CANON_BOOL=" + ncb.flag);

        // 6. 5,000-iteration nested struct + UTF-8 string + direct buffer loop (local-ref / leak stress).
        for (int i = 0; i < 5000; i++) {
            ib.put(0, 0);
            KtAdvJni.Outer r = KtAdvJni.roundtrip("loop", outer, db);
            if (r == null || r.mid.inner.x != 100 + byteSum("loop")) {
                throw new AssertionError("loop mismatch at " + i);
            }
        }
        System.out.println("ADV_KT_JAVA_OK");
    }
}
"#;
    let classes = dir.0.join("classes");
    fs::create_dir_all(&classes).expect("mkdir classes");
    fs::write(dir.0.join("AdvRun.java"), java_driver).expect("write AdvRun.java");
    run_ok(
        Command::new(jbin.join("javac"))
            .arg("-d")
            .arg(&classes)
            .arg(pkg_dir.join("KtAdvJni.java"))
            .arg(dir.0.join("AdvRun.java")),
        "javac AdvRun",
    );
    let out = run_raw(
        Command::new(jbin.join("java"))
            .arg("-Xcheck:jni")
            .arg("-cp")
            .arg(&classes)
            .arg("AdvRun")
            .arg(&lib),
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let combined = format!("{stdout}\n{stderr}");
    eprintln!("KT_XCHECK_STDOUT_HEAD:\n{}", stdout.lines().take(20).collect::<Vec<_>>().join("\n"));
    eprintln!("KT_XCHECK_WARN_COUNT={}", combined.matches("WARNING in native method").count());
    assert!(
        out.status.success() && stdout.contains("ADV_KT_JAVA_OK"),
        "java -Xcheck:jni failed:\nstatus={:?}\nstdout_head={}\nstderr={stderr}",
        out.status,
        stdout.lines().take(20).collect::<Vec<_>>().join("\n"),
    );
    assert!(
        !combined.contains("WARNING in native method") && !combined.contains("FATAL ERROR in native method"),
        "DEFECT: java -Xcheck:jni reported {} native JNI warnings/errors (first={})",
        combined.matches("WARNING in native method").count(),
        combined.lines().find(|l| l.contains("WARNING") || l.contains("FATAL")).unwrap_or("")
    );

    if has_tool("kotlinc") {
        let kt_main = r#"
import com.my_pkg.p07_adv.KtAdv
import com.my_pkg.p07_adv.Inner
import com.my_pkg.p07_adv.Mid
import com.my_pkg.p07_adv.Outer

fun main(args: Array<String>) {
    KtAdv.load(args[0])
    val db = KtAdv.allocateDirect(16)
    val mid = Mid(Inner(5), -1, 0xff.toByte(), -2, 0xffff.toShort(), -1, Long.MIN_VALUE, 123L, -1L, 1.5f, 2.5)
    val out: Outer = KtAdv.roundtrip("ok", Outer(mid, true, -1L), db)
    check(out.mid.inner.x == 5 + 'o'.code + 'k'.code) { "kt nested mismatch: ${out.mid.inner.x}" }
    check(out.flag && out.u64_v == -1L)
    println("ADV_KT_KOTLIN_OK")
}
"#;
        let kt_main_path = dir.0.join("AdvMain.kt");
        let kt_jar = dir.0.join("kt_adv.jar");
        fs::write(&kt_main_path, kt_main).expect("write AdvMain.kt");
        run_ok(
            Command::new("kotlinc")
                .arg("-cp")
                .arg(&classes)
                .arg(pkg_dir.join("KtAdv.kt"))
                .arg(&kt_main_path)
                .arg("-include-runtime")
                .arg("-d")
                .arg(&kt_jar),
            "kotlinc AdvMain.kt",
        );
        let cp = format!("{}:{}", kt_jar.display(), classes.display());
        let kt_out = run_raw(
            Command::new(jbin.join("java"))
                .arg("-Xcheck:jni")
                .arg("-cp")
                .arg(&cp)
                .arg("AdvMainKt")
                .arg(&lib),
        );
        let kt_stdout = String::from_utf8_lossy(&kt_out.stdout);
        let kt_stderr = String::from_utf8_lossy(&kt_out.stderr);
        assert!(
            kt_out.status.success() && kt_stdout.contains("ADV_KT_KOTLIN_OK"),
            "kotlinc run failed:\nstdout:\n{kt_stdout}\nstderr:\n{kt_stderr}"
        );
        assert!(
            !kt_stderr.contains("WARNING in native method"),
            "DEFECT: kotlinc -Xcheck:jni warning:\n{kt_stderr}"
        );
    }
}

#[test]
fn adv_kotlin_rejections_cycles_and_mock_jni_leak_audit() {
    let dir = CleanDir::new("kt_mock_jni");

    // 1. Validate nested struct field types (Outer -> Mid -> Bad): PR #228 added
    // Str, scalar Slice, Handle, and Array; keep rejecting genuinely unsupported shapes.
    let nested_types = vec![
        (AbiType::Str, true),
        (AbiType::Slice { elem: Box::new(AbiType::I32), mutable: false }, true),
        (AbiType::Handle(HandleId(0)), true),
        (AbiType::Enum(EnumId(0)), true),
        (AbiType::Array(Box::new(AbiType::I32), 2), true),
        (AbiType::Tuple(vec![AbiType::I32, AbiType::I32]), true),
        (AbiType::Option(Box::new(AbiType::I32)), true),
        (AbiType::Result { ok: Box::new(AbiType::I32), err: Box::new(AbiType::Void) }, true),
        (AbiType::Slice { elem: Box::new(AbiType::Str), mutable: false }, false),
        (AbiType::Option(Box::new(AbiType::Void)), false),
        (AbiType::Tuple(vec![]), false),
        (AbiType::Array(Box::new(AbiType::I32), (i32::MAX as usize) + 1), false),
    ];
    for (bad, expect_ok) in nested_types {
        let bm = ExportModule {
            name: "ktbad".to_owned(),
            doc: None,
            budget: BudgetDecl::default(),
            c_name_spans: Default::default(),
            structs: vec![
                AbiStruct {
                    name: "Outer".to_owned(),
                    doc: None,
                    fields: vec![AbiField { name: "m".to_owned(), doc: None, ty: AbiType::Struct(StructId(1)) }],
                },
                AbiStruct {
                    name: "Mid".to_owned(),
                    doc: None,
                    fields: vec![AbiField { name: "b".to_owned(), doc: None, ty: AbiType::Struct(StructId(2)) }],
                },
                AbiStruct {
                    name: "Bad".to_owned(),
                    doc: None,
                    fields: vec![AbiField { name: "bad".to_owned(), doc: None, ty: bad.clone() }],
                },
            ],
            enums: vec![AbiEnum {
                name: "E".to_owned(),
                doc: None,
                variants: vec![AbiEnumVariant { name: "A".to_owned(), tag: 0, payload: None }],
            }],
            handles: vec![OpaqueHandle {
                name: "H".to_owned(),
                doc: None,
                destroy_symbol: "ktbad_h_destroy".to_owned(),
            }],
            functions: vec![AbiFunc {
                name: "take".to_owned(),
                export_symbol: "ktbad_take".to_owned(),
                doc: None,
                params: vec![AbiParam { name: "o".to_owned(), ty: AbiType::Struct(StructId(0)) }],
                ret: AbiType::Void,
                no_alloc: true,
            }],
        };
        if expect_ok {
            let ok_pkg = emit_kotlin_package(&bm, &KotlinEmitOptions::default())
                .unwrap_or_else(|e| panic!("kotlin_emit should support nested {bad:?}: {e}"));
            assert!(ok_pkg.java_jni_src.contains("public static final class Bad"));
            match &bad {
                AbiType::Str => {
                    assert!(ok_pkg.jni_c_src.contains("SlimeJniTmpList"));
                    assert!(ok_pkg.jni_c_src.contains("slime_jni_str_to_c("));
                    assert!(ok_pkg.jni_c_src.contains("slime_jni_tmp_free(&_tmp)"));
                }
                AbiType::Slice { .. } => {
                    assert!(ok_pkg.jni_c_src.contains("slime_jni_slice_to_c("));
                }
                AbiType::Handle(_) => {
                    assert!(ok_pkg.jni_c_src.contains("GetLongField(env, obj, fid)"));
                    assert!(ok_pkg.jni_c_src.contains("out->bad.id"));
                }
                AbiType::Array(..) => {
                    assert!(ok_pkg.jni_c_src.contains("GetIntArrayRegion("));
                }
                _ => {}
            }
        } else {
            assert!(
                emit_kotlin_package(&bm, &KotlinEmitOptions::default()).is_err(),
                "DEFECT: kotlin_emit accepted unsupported nested field type {bad:?}"
            );
        }
    }

    // 2. Reject cyclic structs without stack overflow.
    let cyc = ExportModule {
        name: "ktcyc".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![
            AbiStruct {
                name: "A".to_owned(),
                doc: None,
                fields: vec![AbiField { name: "b".to_owned(), doc: None, ty: AbiType::Struct(StructId(1)) }],
            },
            AbiStruct {
                name: "B".to_owned(),
                doc: None,
                fields: vec![AbiField { name: "a".to_owned(), doc: None, ty: AbiType::Struct(StructId(0)) }],
            },
        ],
        enums: vec![],
        handles: vec![],
        functions: vec![AbiFunc {
            name: "f".to_owned(),
            export_symbol: "ktcyc_f".to_owned(),
            doc: None,
            params: vec![AbiParam { name: "a".to_owned(), ty: AbiType::Struct(StructId(0)) }],
            ret: AbiType::Void,
            no_alloc: true,
        }],
    };
    assert!(
        emit_kotlin_package(&cyc, &KotlinEmitOptions::default()).is_err(),
        "DEFECT: kotlin_emit accepted cyclic structs"
    );

    // 3. Deterministic C11 mock JNIEnv refcount & byte-array release & OOM/NULL-path audit under ASan+UBSan.
    let m = nested_kotlin_module();
    let kt_pkg = emit_kotlin_package(&m, &KotlinEmitOptions::default()).expect("emit_kotlin_package");
    let c_hdr = emit_c_header(&m, &CEmitOptions::default()).expect("emit_c_header");
    let mock_jni_h = r#"
#pragma once
#include <stddef.h>
#include <stdint.h>
#define JNIEXPORT
#define JNICALL
#define JNI_FALSE 0
#define JNI_TRUE 1
#define JNI_ABORT 2
typedef uint8_t jboolean;
typedef int8_t jbyte;
typedef int16_t jshort;
typedef int32_t jint;
typedef int64_t jlong;
typedef float jfloat;
typedef double jdouble;
typedef jint jsize;
typedef void *jobject;
typedef jobject jclass;
typedef jobject jstring;
typedef jobject jbyteArray;
typedef void *jfieldID;
typedef void *jmethodID;
struct JNINativeInterface_;
typedef const struct JNINativeInterface_ *JNIEnv;
struct JNINativeInterface_ {
    jclass (*FindClass)(JNIEnv *, const char *);
    jclass (*GetObjectClass)(JNIEnv *, jobject);
    jmethodID (*GetMethodID)(JNIEnv *, jclass, const char *, const char *);
    jobject (*NewObject)(JNIEnv *, jclass, jmethodID, ...);
    jfieldID (*GetFieldID)(JNIEnv *, jclass, const char *, const char *);
    jobject (*GetObjectField)(JNIEnv *, jobject, jfieldID);
    jboolean (*GetBooleanField)(JNIEnv *, jobject, jfieldID);
    jbyte (*GetByteField)(JNIEnv *, jobject, jfieldID);
    jshort (*GetShortField)(JNIEnv *, jobject, jfieldID);
    jint (*GetIntField)(JNIEnv *, jobject, jfieldID);
    jlong (*GetLongField)(JNIEnv *, jobject, jfieldID);
    jfloat (*GetFloatField)(JNIEnv *, jobject, jfieldID);
    jdouble (*GetDoubleField)(JNIEnv *, jobject, jfieldID);
    void (*SetObjectField)(JNIEnv *, jobject, jfieldID, jobject);
    void (*SetBooleanField)(JNIEnv *, jobject, jfieldID, jboolean);
    void (*SetByteField)(JNIEnv *, jobject, jfieldID, jbyte);
    void (*SetShortField)(JNIEnv *, jobject, jfieldID, jshort);
    void (*SetIntField)(JNIEnv *, jobject, jfieldID, jint);
    void (*SetLongField)(JNIEnv *, jobject, jfieldID, jlong);
    void (*SetFloatField)(JNIEnv *, jobject, jfieldID, jfloat);
    void (*SetDoubleField)(JNIEnv *, jobject, jfieldID, jdouble);
    jstring (*NewStringUTF)(JNIEnv *, const char *);
    jobject (*CallObjectMethod)(JNIEnv *, jobject, jmethodID, ...);
    jsize (*GetArrayLength)(JNIEnv *, jbyteArray);
    jbyte *(*GetByteArrayElements)(JNIEnv *, jbyteArray, jboolean *);
    void (*ReleaseByteArrayElements)(JNIEnv *, jbyteArray, jbyte *, jint);
    void (*DeleteLocalRef)(JNIEnv *, jobject);
    jint (*ThrowNew)(JNIEnv *, jclass, const char *);
    jboolean (*ExceptionCheck)(JNIEnv *);
    void *(*GetDirectBufferAddress)(JNIEnv *, jobject);
    jlong (*GetDirectBufferCapacity)(JNIEnv *, jobject);
};
"#;
    let harness = r#"
#include "kt_adv_jni.c"
#include <stdio.h>
#include <stdlib.h>

static int live_refs = 0;
static int live_arrays = 0;
static int throw_count = 0;
static int fail_get_field_at = -1;
static int field_calls = 0;
static int fail_new_object = 0;
static int fail_find_class = 0;
static int fail_get_bytes = 0;
static int fail_call_throws = 0;
static int pending_exception = 0;
static int null_sub_obj = 0;
static int bad_c_str_observed = 0;
static int32_t backing_buf[4] = {1, 2, 3, 4};
static jbyte fake_utf8[4] = {'t', 'e', 's', 't'};
static int fake_tok;

static jobject new_ref(void) { live_refs++; return &fake_tok; }
static jclass m_FindClass(JNIEnv *e, const char *n) { (void)e; (void)n; return fail_find_class ? NULL : new_ref(); }
static jclass m_GetObjectClass(JNIEnv *e, jobject o) { (void)e; (void)o; return new_ref(); }
static jmethodID m_GetMethodID(JNIEnv *e, jclass c, const char *n, const char *s) { (void)e; (void)c; (void)n; (void)s; return &fake_tok; }
static jobject m_NewObject(JNIEnv *e, jclass c, jmethodID m, ...) { (void)e; (void)c; (void)m; return fail_new_object ? NULL : new_ref(); }
static jfieldID m_GetFieldID(JNIEnv *e, jclass c, const char *n, const char *s) {
    (void)e; (void)c; (void)n; (void)s;
    if (fail_get_field_at >= 0 && field_calls == fail_get_field_at) return NULL;
    field_calls++;
    return &fake_tok;
}
static jobject m_GetObjectField(JNIEnv *e, jobject o, jfieldID f) { (void)e; (void)o; (void)f; return null_sub_obj ? NULL : new_ref(); }
static jboolean m_GetBool(JNIEnv *e, jobject o, jfieldID f) { (void)e;(void)o;(void)f; return 1; }
static jbyte m_GetByte(JNIEnv *e, jobject o, jfieldID f) { (void)e;(void)o;(void)f; return 1; }
static jshort m_GetShort(JNIEnv *e, jobject o, jfieldID f) { (void)e;(void)o;(void)f; return 1; }
static jint m_GetInt(JNIEnv *e, jobject o, jfieldID f) { (void)e;(void)o;(void)f; return 1; }
static jlong m_GetLong(JNIEnv *e, jobject o, jfieldID f) { (void)e;(void)o;(void)f; return 1; }
static jfloat m_GetFloat(JNIEnv *e, jobject o, jfieldID f) { (void)e;(void)o;(void)f; return 1.0f; }
static jdouble m_GetDouble(JNIEnv *e, jobject o, jfieldID f) { (void)e;(void)o;(void)f; return 1.0; }
static void m_SetObj(JNIEnv *e, jobject o, jfieldID f, jobject v) { (void)e;(void)o;(void)f;(void)v; }
static void m_SetBool(JNIEnv *e, jobject o, jfieldID f, jboolean v) { (void)e;(void)o;(void)f;(void)v; }
static void m_SetByte(JNIEnv *e, jobject o, jfieldID f, jbyte v) { (void)e;(void)o;(void)f;(void)v; }
static void m_SetShort(JNIEnv *e, jobject o, jfieldID f, jshort v) { (void)e;(void)o;(void)f;(void)v; }
static void m_SetInt(JNIEnv *e, jobject o, jfieldID f, jint v) { (void)e;(void)o;(void)f;(void)v; }
static void m_SetLong(JNIEnv *e, jobject o, jfieldID f, jlong v) { (void)e;(void)o;(void)f;(void)v; }
static void m_SetFloat(JNIEnv *e, jobject o, jfieldID f, jfloat v) { (void)e;(void)o;(void)f;(void)v; }
static void m_SetDouble(JNIEnv *e, jobject o, jfieldID f, jdouble v) { (void)e;(void)o;(void)f;(void)v; }
static jstring m_NewStringUTF(JNIEnv *e, const char *s) { (void)e;(void)s; return new_ref(); }
static jobject m_CallObjectMethod(JNIEnv *e, jobject o, jmethodID m, ...) {
    (void)e;(void)o;(void)m;
    if (fail_call_throws) { pending_exception = 1; return new_ref(); }
    return new_ref();
}
static jsize m_GetArrayLength(JNIEnv *e, jbyteArray a) { (void)e;(void)a; return 4; }
static jbyte *m_GetByteArrayElements(JNIEnv *e, jbyteArray a, jboolean *ic) {
    (void)e;(void)a;(void)ic;
    if (fail_get_bytes) return NULL;
    live_arrays++;
    return fake_utf8;
}
static void m_ReleaseByteArrayElements(JNIEnv *e, jbyteArray a, jbyte *p, jint mode) { (void)e;(void)a;(void)p;(void)mode; live_arrays--; }
static void m_DeleteLocalRef(JNIEnv *e, jobject o) { (void)e; if (o) live_refs--; }
static jint m_ThrowNew(JNIEnv *e, jclass c, const char *msg) { (void)e;(void)c;(void)msg; throw_count++; pending_exception = 1; return 0; }
static jboolean m_ExceptionCheck(JNIEnv *e) { (void)e; return pending_exception ? JNI_TRUE : JNI_FALSE; }
static void *m_GetDirectBufferAddress(JNIEnv *e, jobject o) { (void)e; return o == (jobject)0xdead ? NULL : backing_buf; }
static jlong m_GetDirectBufferCapacity(JNIEnv *e, jobject o) { (void)e; return o == (jobject)0xdead ? -1 : 16; }

Outer kt_adv_roundtrip(SlimeStr tag, Outer o, SlimeMutSlice_I32 buf) {
    (void)buf;
    if (tag.ptr == NULL && tag.len != 0) bad_c_str_observed = 1;
    return o;
}
Outer kt_adv_non_canon_bool(void) { Outer o = {0}; return o; }
uint64_t kt_adv_slice_len(SlimeSlice_I32 buf) { return (uint64_t)buf.len; }

static void reset_env(void) {
    live_refs = 0; live_arrays = 0; throw_count = 0; fail_get_field_at = -1;
    field_calls = 0; fail_new_object = 0; fail_find_class = 0; fail_get_bytes = 0;
    fail_call_throws = 0; pending_exception = 0;
    null_sub_obj = 0; bad_c_str_observed = 0;
}

int main(void) {
    struct JNINativeInterface_ table = {
        m_FindClass, m_GetObjectClass, m_GetMethodID, m_NewObject, m_GetFieldID,
        m_GetObjectField, m_GetBool, m_GetByte, m_GetShort, m_GetInt, m_GetLong, m_GetFloat, m_GetDouble,
        m_SetObj, m_SetBool, m_SetByte, m_SetShort, m_SetInt, m_SetLong, m_SetFloat, m_SetDouble,
        m_NewStringUTF, m_CallObjectMethod, m_GetArrayLength, m_GetByteArrayElements,
        m_ReleaseByteArrayElements, m_DeleteLocalRef, m_ThrowNew, m_ExceptionCheck, m_GetDirectBufferAddress, m_GetDirectBufferCapacity
    };
    JNIEnv env = &table;
    int fails = 0;

    // Success path: returned jobject counts as 1 live local ref owned by JVM.
    reset_env();
    jobject r = Java_slime_generated_KtAdvJni_roundtrip(&env, NULL, &fake_tok, &fake_tok, &fake_tok);
    if (!r || live_refs != 1 || live_arrays != 0) {
        fprintf(stderr, "DEFECT: success leak refs=%d arrays=%d r=%p\n", live_refs, live_arrays, r); fails++;
    }
    // Null nested object.
    reset_env(); null_sub_obj = 1;
    r = Java_slime_generated_KtAdvJni_roundtrip(&env, NULL, &fake_tok, &fake_tok, &fake_tok);
    if (r || live_refs != 0 || live_arrays != 0 || throw_count != 1) {
        fprintf(stderr, "DEFECT: null_sub leak refs=%d arrays=%d throws=%d\n", live_refs, live_arrays, throw_count); fails++;
    }
    // GetFieldID fails at every step (both to_c and from_c).
    for (int f = 0; f < 30; f++) {
        reset_env(); fail_get_field_at = f;
        r = Java_slime_generated_KtAdvJni_roundtrip(&env, NULL, &fake_tok, &fake_tok, &fake_tok);
        if (r || live_refs != 0 || live_arrays != 0) {
            fprintf(stderr, "DEFECT: fail_field=%d leak refs=%d arrays=%d\n", f, live_refs, live_arrays); fails++;
        }
    }
    // NewObject fails in from_c.
    reset_env(); fail_new_object = 1;
    r = Java_slime_generated_KtAdvJni_roundtrip(&env, NULL, &fake_tok, &fake_tok, &fake_tok);
    if (r || live_refs != 0 || live_arrays != 0) {
        fprintf(stderr, "DEFECT: fail_new_object leak refs=%d arrays=%d\n", live_refs, live_arrays); fails++;
    }
    // FindClass fails in from_c.
    reset_env(); fail_find_class = 1;
    r = Java_slime_generated_KtAdvJni_roundtrip(&env, NULL, &fake_tok, &fake_tok, &fake_tok);
    if (r || live_refs != 0 || live_arrays != 0) {
        fprintf(stderr, "DEFECT: fail_find_class leak refs=%d arrays=%d\n", live_refs, live_arrays); fails++;
    }
    // Non-direct buffer fails after Str & Struct.
    reset_env();
    r = Java_slime_generated_KtAdvJni_roundtrip(&env, NULL, &fake_tok, &fake_tok, (jobject)0xdead);
    if (r || live_refs != 0 || live_arrays != 0 || throw_count != 1) {
        fprintf(stderr, "DEFECT: bad_buf leak refs=%d arrays=%d throws=%d\n", live_refs, live_arrays, throw_count); fails++;
    }
    // GetByteArrayElements returns NULL (OOM) -> must NOT pass (NULL, len=4)!
    reset_env(); fail_get_bytes = 1;
    r = Java_slime_generated_KtAdvJni_roundtrip(&env, NULL, &fake_tok, &fake_tok, &fake_tok);
    if (bad_c_str_observed) {
        fprintf(stderr, "DEFECT: GetByteArrayElements()==NULL passed {ptr=NULL, len=4} to C!\n"); fails++;
    }
    if (live_arrays != 0) {
        fprintf(stderr, "DEFECT: fail_get_bytes arrays=%d\n", live_arrays); fails++;
    }
    if (live_refs != 0) {
        fprintf(stderr, "DEFECT: fail_get_bytes refs=%d\n", live_refs); fails++;
    }
    // CallObjectMethod sets pending exception while returning a non-NULL array ref.
    reset_env(); fail_call_throws = 1;
    r = Java_slime_generated_KtAdvJni_roundtrip(&env, NULL, &fake_tok, &fake_tok, &fake_tok);
    if (r || live_refs != 0 || live_arrays != 0) {
        fprintf(stderr, "DEFECT: fail_call_throws leak refs=%d arrays=%d r=%p\n", live_refs, live_arrays, r); fails++;
    }
    // FindClass fails inside slime_jni_utf8_bytes (OOM/classload error).
    // (Not crashing / leak check covered when non-NULL path exercised.)
    return fails ? 1 : 0;
}
"#;
    fs::write(dir.0.join("jni.h"), mock_jni_h).expect("write mock jni.h");
    fs::write(dir.0.join("kt_adv.h"), &c_hdr).expect("write kt_adv.h");
    fs::write(dir.0.join("kt_adv_jni.c"), &kt_pkg.jni_c_src).expect("write kt_adv_jni.c");
    fs::write(dir.0.join("harness.c"), harness).expect("write harness.c");
    let bin = dir.0.join(if cfg!(windows) { "mock_jni.exe" } else { "mock_jni" });
    let mut cc = Command::new("clang");
    cc.args(["-std=c11", "-O1", "-g", "-Wall", "-Wextra", "-Werror", "-Wno-unused-function"]);
    if !cfg!(windows) {
        cc.arg("-fsanitize=address,undefined");
    }
    run_ok(
        cc.arg(format!("-I{}", dir.0.display()))
            .arg(dir.0.join("harness.c"))
            .arg("-o")
            .arg(&bin),
        "compile mock JNI ASan/UBSan harness",
    );
    let out = run_raw(&mut Command::new(&bin));
    assert!(
        out.status.success(),
        "DEFECT: mock JNI leak/NULL-str audit failed (status {:?}):\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn adv_node_1m_zero_copy_and_memory_grow() {
    if !has_tool("node") {
        eprintln!("SKIP adv_node_1m_zero_copy_and_memory_grow: node not found");
        return;
    }
    let dir = CleanDir::new("node_zc");
    let m = ExportModule {
        name: "nadv".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![],
        enums: vec![],
        handles: vec![],
        functions: vec![
            AbiFunc {
                name: "million_sum_s".to_owned(),
                export_symbol: "nadv_million_sum_s".to_owned(),
                doc: None,
                params: vec![
                    AbiParam {
                        name: "xs".to_owned(),
                        ty: AbiType::Slice { elem: Box::new(AbiType::I32), mutable: false },
                    },
                    AbiParam { name: "expected_addr".to_owned(), ty: AbiType::U64 },
                ],
                ret: AbiType::U64,
                no_alloc: true,
            },
            AbiFunc {
                name: "scale_mut_i32".to_owned(),
                export_symbol: "nadv_scale_mut_i32".to_owned(),
                doc: None,
                params: vec![
                    AbiParam {
                        name: "xs".to_owned(),
                        ty: AbiType::Slice { elem: Box::new(AbiType::I32), mutable: true },
                    },
                    AbiParam { name: "factor".to_owned(), ty: AbiType::I32 },
                ],
                ret: AbiType::I64,
                no_alloc: true,
            },
            AbiFunc {
                name: "mix_two".to_owned(),
                export_symbol: "nadv_mix_two".to_owned(),
                doc: None,
                params: vec![
                    AbiParam {
                        name: "zc".to_owned(),
                        ty: AbiType::Slice { elem: Box::new(AbiType::I32), mutable: false },
                    },
                    AbiParam {
                        name: "ext".to_owned(),
                        ty: AbiType::Slice { elem: Box::new(AbiType::I32), mutable: false },
                    },
                ],
                ret: AbiType::U64,
                no_alloc: false,
            },
            AbiFunc {
                name: "grow_inside".to_owned(),
                export_symbol: "nadv_grow_inside".to_owned(),
                doc: None,
                params: vec![
                    AbiParam {
                        name: "xs".to_owned(),
                        ty: AbiType::Slice { elem: Box::new(AbiType::I32), mutable: true },
                    },
                    AbiParam { name: "pages".to_owned(), ty: AbiType::I32 },
                ],
                ret: AbiType::I32,
                no_alloc: false,
            },
            AbiFunc {
                name: "echo_u64".to_owned(),
                export_symbol: "nadv_echo_u64".to_owned(),
                doc: None,
                params: vec![AbiParam { name: "v".to_owned(), ty: AbiType::U64 }],
                ret: AbiType::U64,
                no_alloc: true,
            },
        ],
    };
    let mjs = emit_mjs_wrapper(&m, &TsEmitOptions::default()).expect("emit_mjs_wrapper");
    let host_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-web/slime_host.mjs");
    fs::copy(&host_src, dir.0.join("slime_host.mjs")).expect("copy slime_host.mjs");
    fs::write(dir.0.join("nadv.mjs"), &mjs).expect("write nadv.mjs");

    let script = format!(
        r#"
import assert from "node:assert/strict";
import {{ loadNadv, retainBuffer }} from "./nadv.mjs";

function lebU(n) {{
  const out = [];
  let v = BigInt(n);
  do {{ let b = Number(v & 0x7fn); v >>= 7n; if (v !== 0n) b |= 0x80; out.push(b); }} while (v !== 0n);
  return out;
}}
function lebS(n) {{
  const out = [];
  let v = BigInt(n);
  while (true) {{
    const b = Number(v & 0x7fn); v >>= 7n;
    if ((v === 0n && (b & 0x40) === 0) || (v === -1n && (b & 0x40) !== 0)) {{ out.push(b); return out; }}
    out.push(b | 0x80);
  }}
}}
const vec = (items) => {{ const f = items.flat(); return [...lebU(items.length), ...f]; }};
const sec = (id, b) => [id, ...lebU(b.length), ...b];
const str = (s) => {{ const b = [...new TextEncoder().encode(s)]; return [...lebU(b.length), ...b]; }};
const I32 = 0x7f, I64 = 0x7e, VOID = 0x40;

const wasmBytes = new Uint8Array([
  0x00,0x61,0x73,0x6d, 0x01,0x00,0x00,0x00,
  ...sec(1, vec([
    [0x60, ...vec([I32, I32, I64]), ...vec([I64])],       // t0: million_sum_s(ptr,len,exp) -> i64
    [0x60, ...vec([I32, I32, I32]), ...vec([I64])],       // t1: scale_mut_i32(ptr,len,factor) -> i64
    [0x60, ...vec([I32, I32, I32, I32]), ...vec([I64])],  // t2: mix_two(p1,l1,p2,l2) -> i64
    [0x60, ...vec([I32, I32, I32]), ...vec([I32])],       // t3: grow_inside(ptr,len,pages) -> i32
    [0x60, ...vec([I64]), ...vec([I64])],                 // t4: echo_u64(v) -> i64
  ])),
  ...sec(3, vec([[0],[1],[2],[3],[4]])),
  // initial=64 pages (4 MiB), max=256 pages (16 MiB)
  ...sec(5, vec([[0x01, ...lebU(64), ...lebU(256)]])),
  ...sec(7, vec([
    [...str("memory"), 0x02, 0x00],
    [...str("nadv_million_sum_s"), 0x00, 0x00],
    [...str("nadv_scale_mut_i32"), 0x00, 0x01],
    [...str("nadv_mix_two"), 0x00, 0x02],
    [...str("nadv_grow_inside"), 0x00, 0x03],
    [...str("nadv_echo_u64"), 0x00, 0x04],
  ])),
  ...sec(10, vec([
    // f0: signed i32 sum, returning UINT64_MAX if exp != 0 && u64(ptr) != exp
    (() => {{
      const b = [
        ...vec([[1, I32], [1, I64]]),
        0x20, 2, 0x42, 0, 0x52, 0x20, 0, 0xad, 0x20, 2, 0x52, 0x71,
        0x04, VOID, 0x42, ...lebS(-1), 0x0f, 0x0b,
        0x03, VOID,
          0x20, 3, 0x20, 1, 0x49,
          0x04, VOID,
            0x20, 4,
            0x20, 0, 0x20, 3, 0x41, 2, 0x74, 0x6a, 0x34, 2, 0, // i64.load32_s
            0x7c, 0x21, 4,
            0x20, 3, 0x41, 1, 0x6a, 0x21, 3,
            0x0c, 1,
          0x0b,
        0x0b,
        0x20, 4, 0x0b,
      ];
      return [...lebU(b.length), ...b];
    }})(),
    // f1: scale_mut_i32(ptr,len,factor) -> signed sum of scaled elements
    (() => {{
      const b = [
        ...vec([[1, I32], [1, I32], [1, I32], [1, I64]]),
        0x03, VOID,
          0x20, 3, 0x20, 1, 0x49,
          0x04, VOID,
            0x20, 0, 0x20, 3, 0x41, 2, 0x74, 0x6a, 0x21, 4,
            0x20, 4, 0x28, 2, 0, 0x20, 2, 0x6c, 0x21, 5,
            0x20, 4, 0x20, 5, 0x36, 2, 0,
            0x20, 6, 0x20, 5, 0xac, 0x7c, 0x21, 6,
            0x20, 3, 0x41, 1, 0x6a, 0x21, 3,
            0x0c, 1,
          0x0b,
        0x0b,
        0x20, 6, 0x0b,
      ];
      return [...lebU(b.length), ...b];
    }})(),
    // f2: mix_two(p1,l1,p2,l2) -> u64 sum of first elems + last elems
    (() => {{
      const b = [
        ...vec([[1, I32], [1, I64]]),
        0x03, VOID,
          0x20, 4, 0x20, 1, 0x49,
          0x04, VOID,
            0x20, 5, 0x20, 0, 0x20, 4, 0x41, 2, 0x74, 0x6a, 0x35, 2, 0, 0x7c, 0x21, 5,
            0x20, 4, 0x41, 1, 0x6a, 0x21, 4, 0x0c, 1,
          0x0b,
        0x0b,
        0x41, 0, 0x21, 4,
        0x03, VOID,
          0x20, 4, 0x20, 3, 0x49,
          0x04, VOID,
            0x20, 5, 0x20, 2, 0x20, 4, 0x41, 2, 0x74, 0x6a, 0x35, 2, 0, 0x7c, 0x21, 5,
            0x20, 4, 0x41, 1, 0x6a, 0x21, 4, 0x0c, 1,
          0x0b,
        0x0b,
        0x20, 5, 0x0b,
      ];
      return [...lebU(b.length), ...b];
    }})(),
    // f3: grow_inside(ptr,len,pages) -> mutates xs[i] += 100 AFTER calling memory.grow(pages), returns prev pages
    (() => {{
      const b = [
        ...vec([[1, I32], [1, I32]]),
        0x20, 2, 0x40, 0x00, 0x21, 3,
        0x03, VOID,
          0x20, 4, 0x20, 1, 0x49,
          0x04, VOID,
            0x20, 0, 0x20, 4, 0x41, 2, 0x74, 0x6a,
            0x20, 0, 0x20, 4, 0x41, 2, 0x74, 0x6a, 0x28, 2, 0,
            0x41, ...lebS(100), 0x6a,
            0x36, 2, 0,
            0x20, 4, 0x41, 1, 0x6a, 0x21, 4,
            0x0c, 1,
          0x0b,
        0x0b,
        0x20, 3, 0x0b,
      ];
      return [...lebU(b.length), ...b];
    }})(),
    // f4: echo_u64
    [...lebU(4), 0x00, 0x20, 0, 0x0b],
  ])),
]);

const mod = await loadNadv(wasmBytes, {{ initialHeapOffset: 1024 }});
const mem = mod.memory;
const n = {MILLION_ELEM_LEN};

// 1. 1M signed Int32Array zero-copy including negatives (-500000..499999 -> sum = -500000).
const off = mem.alloc(n * 4, 4);
const big = mem.columnView(off, n, "i32");
let want = 0n;
for (let i = 0; i < n; i++) {{
  const v = i - 500000;
  big[i] = v;
  want += BigInt(v);
}}
const c0 = mem.bumpCursor, g0 = mem.generation;
const gotSigned = mod.million_sum_s(big, BigInt(big.byteOffset));
assert.equal(gotSigned, BigInt.asUintN(64, want));
assert.equal(mem.bumpCursor, c0, "DEFECT: zero-copy 1M bumped cursor");
assert.equal(mem.generation, g0, "DEFECT: zero-copy 1M grew memory");

// 2. Aligned subarray inside mem.buffer stays zero-copy.
const sub = big.subarray(100, 1100);
let subWant = 0n;
for (let i = 0; i < sub.length; i++) subWant += BigInt(sub[i]);
assert.equal(mod.million_sum_s(sub, BigInt(sub.byteOffset)), BigInt.asUintN(64, subWant));
assert.equal(mem.bumpCursor, c0);

// 3. External copy detected -> exact unsigned 0xffffffffffffffffn (not -1n).
const ext = new Int32Array(big);
assert.equal(mod.million_sum_s(ext, BigInt(big.byteOffset)), 0xffffffffffffffffn);
assert.equal(mod.million_sum_s(ext, 0n), BigInt.asUintN(64, want));

// 4. U64 edge returns.
assert.equal(mod.echo_u64(0xffffffffffffffffn), 0xffffffffffffffffn);
assert.equal(mod.echo_u64(0x8000000000000000n), 0x8000000000000000n);
assert.equal(mod.echo_u64(0n), 0n);

// 5. Mutable zero-copy in-place scale + external Int32Array & plain JS Array writeback.
const mOff = mem.alloc(4 * 4, 4);
const mView = mem.columnView(mOff, 4, "i32");
mView.set([-3, 2, 5, -1]);
const c1 = mem.bumpCursor;
assert.equal(mod.scale_mut_i32(mView, 3), 9n);
assert.equal(mem.bumpCursor, c1, "DEFECT: mutable zero-copy bumped cursor");
assert.deepEqual([...mView], [-9, 6, 15, -3]);

const extMut = new Int32Array([1, -2, 3, 4]);
assert.equal(mod.scale_mut_i32(extMut, 10), 60n);
assert.deepEqual([...extMut], [10, -20, 30, 40]);

const jsArr = [2, 3, 4];
assert.equal(mod.scale_mut_i32(jsArr, -2), -18n);
assert.deepEqual(jsArr, [-4, -6, -8]);

// 6. Empty slice backed by mem.buffer and external.
assert.equal(mod.million_sum_s(mem.columnView(mOff, 0, "i32"), 0n), 0n);
assert.equal(mod.million_sum_s(new Int32Array(0), 0n), 0n);

// 7. mix_two: zc inside mem.buffer + large external forcing memory.grow() during marshaling.
const zcOff = mem.alloc(4 * 4, 4);
const zc = mem.columnView(zcOff, 4, "i32");
zc.set([10, 20, 30, 40]);
const hugeExt = new Int32Array(256 * 1024); // 1 MiB forces grow past current cursor
hugeExt.fill(1);
const genBeforeMix = mem.generation;
const mixSum = mod.mix_two(zc, hugeExt);
assert.equal(mixSum, 100n + BigInt(hugeExt.length), `DEFECT: mix_two=${{mixSum}}`);
assert.ok(mem.generation > genBeforeMix, "expected mix_two hugeExt to trigger memory.grow()");

// 8. retainBuffer rejects after mem.grow(), stale detached view does not crash, new 1M view after grow is zero-copy.
const prevView = mem.columnView(zcOff, 4, "i32");
const rb = retainBuffer(mem, prevView, () => {{}});
mem.grow(2);
assert.throws(() => rb.view, /memory grew/);
rb.release();
assert.equal(mod.million_sum_s(prevView, 0n), 0n, "detached view length becomes 0");

const postGrowBig = mem.columnView(off, n, "i32");
const cg = mem.bumpCursor, gg = mem.generation;
assert.equal(mod.million_sum_s(postGrowBig, BigInt(postGrowBig.byteOffset)), BigInt.asUintN(64, want));
assert.equal(mem.bumpCursor, cg, "DEFECT: post-grow 1M bumped cursor");
assert.equal(mem.generation, gg, "DEFECT: post-grow 1M grew memory");

// 9. grow_inside: WASM calls memory.grow(1) INSIDE the function body!
// (a) zero-copy mem.buffer view
const giOff = mem.alloc(4 * 4, 4);
const giView = mem.columnView(giOff, 4, "i32");
giView.set([1, 2, 3, 4]);
const prevPagesA = mod.grow_inside(giView, 1);
assert.ok(prevPagesA > 0);
const giAfter = mem.columnView(giOff, 4, "i32");
assert.deepEqual([...giAfter], [101, 102, 103, 104], "DEFECT: zero-copy grow_inside lost mutation");

// (b) external copied view (writeback MUST read fresh mem.buffer after grow!)
const giExt = new Int32Array([5, 6, 7, 8]);
const prevPagesB = mod.grow_inside(giExt, 1);
assert.ok(prevPagesB > 0);
assert.deepEqual([...giExt], [105, 106, 107, 108], "DEFECT: copied grow_inside writeback failed");

console.log("ADV_NODE_OK");
"#,
    );
    let test_js = dir.0.join("adv_node.mjs");
    fs::write(&test_js, script).expect("write adv_node.mjs");
    let out = run_ok(Command::new("node").arg(&test_js), "node adversarial test");
    assert!(out.contains("ADV_NODE_OK"), "stdout={out}");
}

#[test]
fn adv_cpp_constness_exceptions_null_and_lifetime() {
    if !has_tool("clang++") {
        eprintln!("SKIP adv_cpp_constness_exceptions_null_and_lifetime: clang++ not found");
        return;
    }
    let dir = CleanDir::new("cpp_rt");
    let rt_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-abi");
    let hpp = dir.0.join("adv_calc.hpp");
    fs::write(
        &hpp,
        r#"
#pragma once
#include <cstddef>
#include <cstdint>
#include <new>
#include <stdexcept>
#include <string_view>
#include <vector>

template <typename T>
struct Box {
    T value;
    explicit Box(T v) noexcept : value(v) {}
    T get() const noexcept { return value; }
};
template struct Box<int>;
template struct Box<double>;

struct Calc {
    int base;
    int last_len;
    Calc(int b) noexcept : base(b), last_len(0) {}
    int add(int a, int b) const noexcept { return base + a + b; }
    void bump(int &val) noexcept { val += base; }
    std::size_t sv_len(std::string_view sv) noexcept {
        last_len = static_cast<int>(sv.size());
        return sv.size();
    }
    int vec_sum(const std::vector<int> &v) const noexcept {
        int s = 0;
        for (int x : v) s += x;
        return s + base;
    }
};

struct Boom {
    int x;
    Boom(int v) : x(v) {
        if (v < 0) throw std::runtime_error("ctor boom");
    }
    int fail_if_zero(int d) const {
        if (d == 0) throw std::runtime_error("method boom");
        return x / d;
    }
};

struct OomNoexcept {
    uint8_t payload[64];
    OomNoexcept(int) noexcept : payload{} {}
    static void *operator new(std::size_t) { throw std::bad_alloc(); }
    static void operator delete(void *) noexcept {}
};
"#,
    )
    .expect("write adv_calc.hpp");
    let bound = bind_cpp_header(&CppBindOptions::new(&hpp, "adv_cpp")).expect("bind adv_calc.hpp");
    let shim_cpp = dir.0.join("adv_shim.cpp");
    fs::write(&shim_cpp, &bound.c_shim_cpp).expect("write adv_shim.cpp");

    let driver = r#"
#include "adv_shim.cpp"
#include <cassert>
#include <climits>
#include <cstdio>
#include <cstring>

int main(int argc, char **argv) {
    const char *mode = argc > 1 ? argv[1] : "normal";
    if (strcmp(mode, "normal") == 0) {
        // 1. Throwing ctor returns nullptr instead of terminating.
        void *bad = slime_adv_cpp_Boom_new(-1);
        assert(bad == nullptr);
        void *good = slime_adv_cpp_Boom_new(10);
        assert(good != nullptr);
        int out = 0;
        assert(slime_adv_cpp_Boom_fail_if_zero(good, 0, &out) == SLIME_ABI_ERR_PANIC);
        assert(slime_adv_cpp_Boom_fail_if_zero(good, 2, &out) == SLIME_ABI_OK && out == 5);
        slime_adv_cpp_Boom_destroy(good);

        // 2. Null guards: destroy(nullptr), out_val==nullptr, null string_view/vector with non-zero len.
        slime_adv_cpp_Calc_destroy(nullptr);
        void *c = slime_adv_cpp_Calc_new(10);
        assert(slime_adv_cpp_Calc_add(c, 1, 2, nullptr) == SLIME_ABI_ERR_NULL_PTR);
        size_t svl = 999;
        assert(slime_adv_cpp_Calc_sv_len(c, nullptr, 12345, &svl) == SLIME_ABI_OK && svl == 0);
        assert(slime_adv_cpp_Calc_sv_len(c, "a\0b", 3, &svl) == SLIME_ABI_OK && svl == 3);
        int vs = 0;
        assert(slime_adv_cpp_Calc_vec_sum(c, nullptr, 99, &vs) == SLIME_ABI_OK && vs == 10);
        int arr[3] = {1, 2, 3};
        assert(slime_adv_cpp_Calc_vec_sum(c, arr, 0, &vs) == SLIME_ABI_OK && vs == 10);
        assert(slime_adv_cpp_Calc_vec_sum(c, arr, 3, &vs) == SLIME_ABI_OK && vs == 16);
        slime_adv_cpp_Calc_destroy(c);

        // 3. ASan/UBSan lifetime stress across Calc + Box<int> + Box<double>.
        for (int i = 0; i < 5000; i++) {
            void *ci = slime_adv_cpp_Calc_new(i);
            void *bi = slime_adv_cpp_Box_int_new(i);
            void *bd = slime_adv_cpp_Box_double_new(i * 0.5);
            int r = 0; double dr = 0.0;
            assert(slime_adv_cpp_Calc_add(ci, 1, 2, &r) == SLIME_ABI_OK && r == i + 3);
            assert(slime_adv_cpp_Box_int_get(bi, &r) == SLIME_ABI_OK && r == i);
            assert(slime_adv_cpp_Box_double_get(bd, &dr) == SLIME_ABI_OK && dr == i * 0.5);
            slime_adv_cpp_Box_double_destroy(bd);
            slime_adv_cpp_Box_int_destroy(bi);
            slime_adv_cpp_Calc_destroy(ci);
        }
        puts("CPP_NORMAL_OK");
        return 0;
    }
    if (strcmp(mode, "vec_huge") == 0) {
        void *c = slime_adv_cpp_Calc_new(1);
        int dummy = 1, vs = 0;
        int32_t rc = slime_adv_cpp_Calc_vec_sum(c, &dummy, SIZE_MAX / 2, &vs);
        slime_adv_cpp_Calc_destroy(c);
        printf("VEC_HUGE_RC=%d\n", rc);
        return rc == SLIME_ABI_ERR_PANIC ? 0 : 2;
    }
    if (strcmp(mode, "noexcept_ctor_oom") == 0) {
        void *p = slime_adv_cpp_OomNoexcept_new(1);
        printf("OOM_CTOR_PTR=%p\n", p);
        return p == nullptr ? 0 : 2;
    }
    if (strcmp(mode, "null_self") == 0) {
        int out = 0;
        int32_t rc = slime_adv_cpp_Calc_add(nullptr, 1, 2, &out);
        printf("NULL_SELF_RC=%d\n", rc);
        return rc == SLIME_ABI_ERR_NULL_PTR ? 0 : 2;
    }
    if (strcmp(mode, "null_ref_arg") == 0) {
        void *c = slime_adv_cpp_Calc_new(1);
        int32_t rc = slime_adv_cpp_Calc_bump(c, nullptr);
        slime_adv_cpp_Calc_destroy(c);
        printf("NULL_REF_RC=%d\n", rc);
        return rc == SLIME_ABI_ERR_NULL_PTR ? 0 : 2;
    }
    return 9;
}
"#;
    let drv_path = dir.0.join("driver.cpp");
    let abi_o = dir.0.join("slime_abi_v1.o");
    let bin = dir.0.join(if cfg!(windows) { "adv_cpp_bin.exe" } else { "adv_cpp_bin" });
    fs::write(&drv_path, driver).expect("write driver.cpp");
    let mut abi_cc = Command::new("clang");
    abi_cc.args(["-std=c11", "-O1", "-g", "-Wall", "-Wextra", "-Werror"]);
    if !cfg!(windows) {
        abi_cc.arg("-fsanitize=address,undefined");
    }
    run_ok(
        abi_cc
            .arg("-c")
            .arg(format!("-I{}", rt_dir.display()))
            .arg(rt_dir.join("slime_abi_v1.c"))
            .arg("-o")
            .arg(&abi_o),
        "compile slime_abi_v1.c",
    );
    let mut cpp_cc = Command::new("clang++");
    cpp_cc.args(["-std=c++17", "-O1", "-g", "-Wall", "-Wextra", "-Werror"]);
    if !cfg!(windows) {
        cpp_cc.arg("-fsanitize=address,undefined");
    }
    run_ok(
        cpp_cc
            .arg(format!("-I{}", dir.0.display()))
            .arg(format!("-I{}", rt_dir.display()))
            .arg(&drv_path)
            .arg(&abi_o)
            .arg("-o")
            .arg(&bin),
        "compile adv_cpp_bin",
    );

    let mut defects = Vec::new();
    let normal = run_raw(Command::new(&bin).arg("normal"));
    if !normal.status.success() || !String::from_utf8_lossy(&normal.stdout).contains("CPP_NORMAL_OK") {
        defects.push(format!(
            "normal failed ({:?}):\nstdout: {}\nstderr: {}",
            normal.status,
            String::from_utf8_lossy(&normal.stdout),
            String::from_utf8_lossy(&normal.stderr)
        ));
    }
    for sub in ["vec_huge", "noexcept_ctor_oom", "null_self", "null_ref_arg"] {
        let out = run_raw(Command::new(&bin).arg(sub));
        if !out.status.success() {
            defects.push(format!(
                "{sub} aborted/failed (status {:?}): stdout={:?} stderr={}",
                out.status,
                String::from_utf8_lossy(&out.stdout).trim(),
                String::from_utf8_lossy(&out.stderr).lines().take(4).collect::<Vec<_>>().join(" | ")
            ));
        }
    }
    assert!(
        defects.is_empty(),
        "DEFECTS in cpp_bind.rs exception containment / null guards:\n- {}",
        defects.join("\n- ")
    );
}

#[test]
fn adv_cpp_header_hazards_compile_matrix() {
    if !has_tool("clang++") {
        eprintln!("SKIP adv_cpp_header_hazards_compile_matrix: clang++ not found");
        return;
    }
    let dir = CleanDir::new("cpp_hazards");
    let rt_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-abi");

    let cases: &[(&str, &str, &str)] = &[
        ("overload", "c++17", "struct Over { int add(int a) const noexcept { return a; } int add(int a, int b) const noexcept { return a + b; } };"),
        ("deleted_method", "c++17", "struct Del { int ok() const noexcept { return 1; } int bad() const = delete; };"),
        ("vec_of_sv", "c++17", "#include <string_view>\n#include <vector>\ninline int count_sv(const std::vector<std::string_view> &xs) noexcept { return static_cast<int>(xs.size()); }"),
        ("sv_ptr_ref", "c++17", "#include <string_view>\ninline int sv_ptr(std::string_view *p) noexcept { return p ? 1 : 0; }\ninline int sv_ref(std::string_view &r) noexcept { return static_cast<int>(r.size()); }"),
        ("span_char", "c++20", "#include <span>\ninline int sp_char(std::span<const char> s) noexcept { return static_cast<int>(s.size()); }"),
        ("span_ll", "c++20", "#include <span>\ninline long long sp_ll(std::span<const long long> s) noexcept { return s.empty() ? 0 : s[0]; }"),
        ("vec_ll", "c++17", "#include <vector>\ninline long long vec_ll(const std::vector<long long> &v) noexcept { return v.empty() ? 0 : v[0]; }"),
        ("span_fixed_extent", "c++20", "#include <span>\ninline int sp_fix(std::span<const int, 4> s) noexcept { return s[0]; }"),
        ("span_ptr", "c++20", "#include <span>\ninline int sp_ptr(std::span<int> *p) noexcept { return p ? 1 : 0; }"),
        ("static_method", "c++17", "struct St { static int make(int x) noexcept { return x; } };"),
        ("tpl_collision", "c++17", "template <typename T> struct Box { T v; Box(T x) noexcept : v(x) {} }; template struct Box<int>; template struct Box<int *>;"),
        ("const_ref_qual", "c++17", "struct Rq { int x; int get() const& noexcept { return x; } };"),
        ("namespace_cls", "c++17", "namespace ns { struct Widget { int x; int get() const noexcept { return x; } }; }"),
        ("nontype_tpl", "c++17", "template <typename T, int N> struct Arr { T d[N]; Arr() noexcept : d{} {} int len() const noexcept { return N; } }; template struct Arr<int, 3>;"),
    ];

    let mut defects = Vec::new();
    for (name, std_ver, body) in cases {
        let hpp = dir.0.join(format!("{name}.hpp"));
        let cpp = dir.0.join(format!("{name}_shim.cpp"));
        fs::write(&hpp, format!("#pragma once\n{body}\n")).expect("write hpp");
        let mut opts = CppBindOptions::new(&hpp, *name);
        opts.std = (*std_ver).to_owned();
        let bound = match bind_cpp_header(&opts) {
            Ok(b) => b,
            Err(e) => {
                defects.push(format!("{name}: bind_cpp_header failed: {e}"));
                continue;
            }
        };
        fs::write(&cpp, &bound.c_shim_cpp).expect("write shim");
        let out = run_raw(
            Command::new("clang++")
                .args([format!("-std={std_ver}"), "-O2".to_owned(), "-Wall".to_owned(), "-Wextra".to_owned(), "-Werror".to_owned(), "-fsyntax-only".to_owned()])
                .arg(format!("-I{}", dir.0.display()))
                .arg(format!("-I{}", rt_dir.display()))
                .arg(&cpp),
        );
        if !out.status.success() {
            let first_err = String::from_utf8_lossy(&out.stderr)
                .lines()
                .find(|l| l.contains("error:"))
                .unwrap_or("compile failed")
                .to_owned();
            defects.push(format!("{name} ({std_ver}): {first_err}"));
        }
        // Check const_ref_qual specifically.
        if *name == "const_ref_qual" {
            if let Some(m) = bound.classes.first().and_then(|c| c.methods.first()) {
                if !m.is_const {
                    defects.push("const_ref_qual: `int get() const&` misclassified as is_const=false".to_owned());
                }
            }
        }
    }

    // Check honest zero_copy_view reporting.
    if is_zero_copy_cpp_container("const std::vector<int> &") {
        // Also check parse_cpp_ast_summary directly via vec_of_sv / vec_ll metadata:
        let hpp = dir.0.join("zc_check.hpp");
        fs::write(&hpp, "#pragma once\n#include <vector>\nstruct Obj { int x; };\ninline int f1(const std::vector<int> &v) noexcept { return (int)v.size(); }\ninline int f2(const std::vector<Obj> &v) noexcept { return (int)v.size(); }\ninline int f3(const std::vector<int> *v) noexcept { return v ? (int)v->size() : 0; }\n").expect("write zc_check.hpp");
        let b = bind_cpp_header(&CppBindOptions::new(&hpp, "zc_check")).expect("bind zc_check");
        for f in &b.functions {
            if f.name == "f1" && f.params[0].zero_copy_view {
                defects.push("f1: const std::vector<int> & claimed zero_copy_view=true".to_owned());
            }
            if f.name == "f2" && f.params[0].zero_copy_view {
                defects.push("f2: const std::vector<Obj> & claimed zero_copy_view=true (lowered as const void *)".to_owned());
            }
            if f.name == "f3" && f.params[0].zero_copy_view {
                defects.push("f3: const std::vector<int> * claimed zero_copy_view=true (lowered as const void *)".to_owned());
            }
        }
    }

    assert!(
        defects.is_empty(),
        "DEFECTS in cpp_bind.rs header hazards ({} failures):\n- {}",
        defects.len(),
        defects.join("\n- ")
    );
}
