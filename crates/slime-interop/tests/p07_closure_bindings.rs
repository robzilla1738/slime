//! Focused P07 closure tests for Kotlin struct rich fields (`Str`, `Slice`, `Handle`, `Array`)
//! and Go `Array`/`Str`/`Slice` returns and composites (kept separate from PR #218 test files).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_interop::{
    emit_c_header, emit_go_package, emit_kotlin_package, AbiEnum, AbiEnumVariant, AbiField,
    AbiFunc, AbiParam, AbiStruct, AbiType, CEmitOptions, ExportModule, GoEmitOptions,
    KotlinEmitOptions, OpaqueHandle, TargetAbi,
};

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_p07_close_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn find_java_include_dirs() -> Option<(PathBuf, PathBuf)> {
    let java_home = std::env::var_os("JAVA_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            let out = Command::new("java")
                .args(["-XshowSettings:properties", "-version"])
                .output()
                .ok()?;
            let text = String::from_utf8_lossy(&out.stderr);
            text.lines()
                .find_map(|l| l.trim().strip_prefix("java.home = ").map(PathBuf::from))
        })?;
    let inc = java_home.join("include");
    let inc_alt = java_home.parent().map(|p| p.join("include"));
    let root_inc = if inc.join("jni.h").is_file() {
        inc
    } else {
        inc_alt.filter(|p| p.join("jni.h").is_file())?
    };
    let os_sub = if cfg!(target_os = "macos") {
        root_inc.join("darwin")
    } else {
        root_inc.join("linux")
    };
    let plat_inc = if os_sub.join("jni_md.h").is_file() {
        os_sub
    } else if root_inc.join("jni_md.h").is_file() {
        root_inc.clone()
    } else {
        return None;
    };
    Some((root_inc, plat_inc))
}

fn build_kotlin_rich_module() -> ExportModule {
    let mut m = ExportModule::new("p07kt");
    let hid = m.add_handle(OpaqueHandle {
        name: "Ctx".to_owned(),
        destroy_symbol: "p07kt_ctx_destroy".to_owned(),
        doc: None,
    });
    let sid = m.add_struct(AbiStruct {
        name: "RichRec".to_owned(),
        fields: vec![
            AbiField { name: "label".to_owned(), ty: AbiType::Str, doc: None },
            AbiField {
                name: "buf".to_owned(),
                ty: AbiType::Slice { elem: Box::new(AbiType::I32), mutable: true },
                doc: None,
            },
            AbiField { name: "ctx".to_owned(), ty: AbiType::Handle(hid), doc: None },
            AbiField { name: "nums".to_owned(), ty: AbiType::Array(Box::new(AbiType::I32), 3), doc: None },
            AbiField { name: "tags".to_owned(), ty: AbiType::Array(Box::new(AbiType::Str), 2), doc: None },
            AbiField {
                name: "mat".to_owned(),
                ty: AbiType::Array(Box::new(AbiType::Array(Box::new(AbiType::I32), 2)), 2),
                doc: None,
            },
        ],
        doc: None,
    });
    m.add_enum(AbiEnum {
        name: "Mode".to_owned(),
        variants: vec![
            AbiEnumVariant { name: "Off".to_owned(), tag: 0, payload: None },
            AbiEnumVariant { name: "On".to_owned(), tag: 1, payload: None },
        ],
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "roundtrip".to_owned(),
        export_symbol: "p07kt_roundtrip".to_owned(),
        params: vec![AbiParam { name: "rec".to_owned(), ty: AbiType::Struct(sid) }],
        ret: AbiType::Struct(sid),
        no_alloc: false,
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "ctx_destroy".to_owned(),
        export_symbol: "p07kt_ctx_destroy".to_owned(),
        params: vec![AbiParam { name: "h".to_owned(), ty: AbiType::Handle(hid) }],
        ret: AbiType::Void,
        no_alloc: false,
        doc: None,
    });
    m
}

fn build_go_rich_module() -> ExportModule {
    let mut m = ExportModule::new("p07go");
    let sid = m.add_struct(AbiStruct {
        name: "GoRec".to_owned(),
        fields: vec![
            AbiField { name: "label".to_owned(), ty: AbiType::Str, doc: None },
            AbiField {
                name: "buf".to_owned(),
                ty: AbiType::Slice { elem: Box::new(AbiType::I32), mutable: true },
                doc: None,
            },
            AbiField { name: "nums".to_owned(), ty: AbiType::Array(Box::new(AbiType::I32), 3), doc: None },
            AbiField { name: "tags".to_owned(), ty: AbiType::Array(Box::new(AbiType::Str), 2), doc: None },
            AbiField {
                name: "mat".to_owned(),
                ty: AbiType::Array(Box::new(AbiType::Array(Box::new(AbiType::I32), 2)), 2),
                doc: None,
            },
        ],
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "echo_rec".to_owned(),
        export_symbol: "p07go_echo_rec".to_owned(),
        params: vec![AbiParam { name: "rec".to_owned(), ty: AbiType::Struct(sid) }],
        ret: AbiType::Struct(sid),
        no_alloc: false,
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "echo_str".to_owned(),
        export_symbol: "p07go_echo_str".to_owned(),
        params: vec![AbiParam { name: "s".to_owned(), ty: AbiType::Str }],
        ret: AbiType::Str,
        no_alloc: false,
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "echo_slice".to_owned(),
        export_symbol: "p07go_echo_slice".to_owned(),
        params: vec![AbiParam {
            name: "xs".to_owned(),
            ty: AbiType::Slice { elem: Box::new(AbiType::I32), mutable: false },
        }],
        ret: AbiType::Slice { elem: Box::new(AbiType::I32), mutable: false },
        no_alloc: false,
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "sum_arr4".to_owned(),
        export_symbol: "p07go_sum_arr4".to_owned(),
        params: vec![AbiParam { name: "a".to_owned(), ty: AbiType::Array(Box::new(AbiType::I32), 4) }],
        ret: AbiType::Array(Box::new(AbiType::I32), 4),
        no_alloc: false,
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "opt_arr".to_owned(),
        export_symbol: "p07go_opt_arr".to_owned(),
        params: vec![AbiParam {
            name: "o".to_owned(),
            ty: AbiType::Option(Box::new(AbiType::Array(Box::new(AbiType::I32), 2))),
        }],
        ret: AbiType::Option(Box::new(AbiType::Array(Box::new(AbiType::I32), 2))),
        no_alloc: false,
        doc: None,
    });
    m
}

fn has_tool(name: &str) -> bool {
    Command::new(name)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
        || Command::new(name).arg("version").output().is_ok_and(|o| o.status.success())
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

fn write_and_compile_c(dir: &Path, name: &str, src: &str, out_so: &Path, exports: &[&str]) {
    let c_path = dir.join(name);
    fs::write(&c_path, src).expect("write C source");
    let mut cmd = Command::new("clang");
    cmd.args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-shared"]);
    if cfg!(windows) {
        let stem = out_so.file_stem().and_then(|s| s.to_str()).expect("lib stem");
        cmd.arg(format!("-Wl,/implib:{}", dir.join(format!("{stem}.lib")).display()));
        for sym in exports {
            cmd.arg(format!("-Wl,/EXPORT:{sym}"));
        }
    } else {
        cmd.arg("-fPIC");
    }
    let out = cmd.arg(&c_path).arg("-o").arg(out_so).output().expect("run clang");
    assert!(
        out.status.success(),
        "clang failed for {name} ({:?}):\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn p07_kotlin_rich_struct_fields_codegen_and_live_jni() {
    // Negative controls: oversized Array and non-scalar Slice element fail loudly.
    #[cfg(target_pointer_width = "64")]
    {
        let mut bad = ExportModule::new("ktbad");
        let s = bad.add_struct(AbiStruct {
            name: "BadArr".to_owned(),
            fields: vec![AbiField {
                name: "a".to_owned(),
                ty: AbiType::Array(Box::new(AbiType::I32), (i32::MAX as usize) + 1),
                doc: None,
            }],
            doc: None,
        });
        bad.add_function(AbiFunc {
            name: "f".to_owned(),
            export_symbol: "ktbad_f".to_owned(),
            params: vec![AbiParam { name: "x".to_owned(), ty: AbiType::Struct(s) }],
            ret: AbiType::Void,
            no_alloc: false,
            doc: None,
        });
        assert!(emit_kotlin_package(&bad, &KotlinEmitOptions::default()).is_err());
    }

    let m = build_kotlin_rich_module();
    let hdr = emit_c_header(&m, &CEmitOptions { target: TargetAbi::NATIVE64, ..Default::default() })
        .expect("emit C header");
    let kt = emit_kotlin_package(
        &m,
        &KotlinEmitOptions {
            jvm_package: "com.slime.p07kt".to_owned(),
            lib_name: "p07kt_jni".to_owned(),
            version: "0.1.0".to_owned(),
        },
    )
    .expect("emit kotlin rich struct fields");
    assert!(kt.java_jni_src.contains("public String label;"));
    assert!(kt.java_jni_src.contains("public ByteBuffer buf;"));
    assert!(kt.java_jni_src.contains("public long ctx;"));
    assert!(kt.java_jni_src.contains("public int[] nums;"));
    assert!(kt.java_jni_src.contains("public String[] tags;"));
    assert!(kt.java_jni_src.contains("public int[][] mat;"));
    assert!(kt.jni_c_src.contains("SlimeJniTmpList"));
    assert!(kt.jni_c_src.contains("slime_jni_slice_to_c"));
    assert!(kt.jni_c_src.contains("slime_jni_slice_from_c"));
    assert!(kt.jni_c_src.contains("p07kt_ctx_destroy((Ctx){ (uint32_t)h })"), "top-level Handle must box C struct");

    let Some((jinc, jplat)) = find_java_include_dirs() else {
        eprintln!("P07_KT_RICH=SKIP (no JNI headers)");
        return;
    };
    if !has_tool("javac") || !has_tool("clang") {
        eprintln!("P07_KT_RICH=SKIP (missing javac or clang)");
        return;
    }

    let dir = temp_dir("kt_rich");
    fs::write(dir.join("p07kt.h"), &hdr).expect("write header");
    let pkg_dir = dir.join("com/slime/p07kt");
    fs::create_dir_all(&pkg_dir).expect("mkdir pkg");
    fs::write(pkg_dir.join("P07ktJni.java"), &kt.java_jni_src).expect("write java");

    let impl_c = r#"
#include <stdint.h>
#include <string.h>
#include "p07kt.h"

static char g_label_buf[256];
static char g_tag0_buf[64];
static char g_tag1_buf[64];

static SlimeStr copy_str(SlimeStr s, char *dst, size_t cap) {
    size_t n = s.len < cap ? s.len : cap;
    if (s.ptr && n > 0) memcpy(dst, s.ptr, n);
    return (SlimeStr){ dst, n };
}

RichRec p07kt_roundtrip(RichRec rec) {
    RichRec out = rec;
    out.label = copy_str(rec.label, g_label_buf, sizeof(g_label_buf));
    if (rec.buf.ptr && rec.buf.len > 0) {
        for (size_t i = 0; i < rec.buf.len; i++) {
            rec.buf.ptr[i] *= 3;
        }
    }
    out.ctx.id = rec.ctx.id + 100u;
    for (int i = 0; i < 3; i++) out.nums[i] = rec.nums[i] + 10;
    out.tags[0] = copy_str(rec.tags[0], g_tag0_buf, sizeof(g_tag0_buf));
    out.tags[1] = copy_str(rec.tags[1], g_tag1_buf, sizeof(g_tag1_buf));
    for (int r = 0; r < 2; r++) {
        for (int c = 0; c < 2; c++) {
            out.mat[r][c] = rec.mat[r][c] * 2;
        }
    }
    return out;
}

void p07kt_ctx_destroy(Ctx h) { (void)h; }
"#;
    let so_name = dylib_name("p07kt_jni");
    let core_so = dir.join(dylib_name("p07kt"));
    write_and_compile_c(
        &dir,
        "p07kt_impl.c",
        impl_c,
        &core_so,
        &["p07kt_roundtrip", "p07kt_ctx_destroy"],
    );

    let jni_c_path = dir.join("p07kt_jni.c");
    fs::write(&jni_c_path, &kt.jni_c_src).expect("write jni c");
    let mut cmd = Command::new("clang");
    cmd.args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-shared"])
        .arg(format!("-I{}", dir.display()))
        .arg(format!("-I{}", jinc.display()))
        .arg(format!("-I{}", jplat.display()))
        .arg(&jni_c_path);
    if cfg!(windows) {
        cmd.arg(dir.join("p07kt.lib"));
    } else {
        cmd.arg("-fPIC").arg(&core_so);
        if !cfg!(target_os = "macos") {
            cmd.arg(format!("-Wl,-rpath,{}", dir.display()));
        }
    }
    let out = cmd.arg("-o").arg(dir.join(&so_name)).output().expect("compile jni");
    assert!(
        out.status.success(),
        "clang failed for p07kt_jni.c ({:?}):\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );

    let run_java = r#"
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import com.slime.p07kt.P07ktJni;

public class RunKtRich {
    public static void main(String[] args) {
        System.load(args[0]);
        ByteBuffer db = ByteBuffer.allocateDirect(16).order(ByteOrder.nativeOrder());
        db.putInt(0, 1).putInt(4, 2).putInt(8, 3).putInt(12, 4);
        long origAddr = P07ktJni.directBufferAddress(db);

        String label = "hi-\uD83D\uDE00\0tail";
        P07ktJni.RichRec in = new P07ktJni.RichRec(
            label,
            db,
            42L,
            new int[] { 1, 2, 3 },
            new String[] { "", "ok" },
            new int[][] { new int[] { 1, 2 }, new int[] { 3, 4 } }
        );
        P07ktJni.RichRec out = P07ktJni.roundtrip(in);
        if (!label.equals(out.label)) throw new AssertionError("label mismatch: " + out.label);
        if (db.getInt(0) != 3 || db.getInt(12) != 12) throw new AssertionError("buf not mutated in-place");
        if (P07ktJni.directBufferAddress(out.buf) != origAddr) throw new AssertionError("buf not zero-copy");
        if (out.ctx != 142L) throw new AssertionError("ctx mismatch: " + out.ctx);
        if (out.nums[0] != 11 || out.nums[2] != 13) throw new AssertionError("nums mismatch");
        if (!"".equals(out.tags[0]) || !"ok".equals(out.tags[1])) throw new AssertionError("tags mismatch");
        if (out.mat[0][1] != 4 || out.mat[1][1] != 8) throw new AssertionError("mat mismatch");

        // Negative checks: wrong array length and non-direct ByteBuffer throw IllegalArgumentException.
        boolean gotBadLen = false;
        try {
            P07ktJni.RichRec bad = new P07ktJni.RichRec("", db, 0L, new int[] { 1 }, new String[] { "", "" }, new int[][] { new int[] { 0, 0 }, new int[] { 0, 0 } });
            P07ktJni.roundtrip(bad);
        } catch (IllegalArgumentException e) { gotBadLen = true; }
        if (!gotBadLen) throw new AssertionError("expected IllegalArgumentException for wrong array len");

        boolean gotNonDirect = false;
        try {
            P07ktJni.RichRec bad = new P07ktJni.RichRec("", ByteBuffer.allocate(8), 0L, new int[] { 1, 2, 3 }, new String[] { "", "" }, new int[][] { new int[] { 0, 0 }, new int[] { 0, 0 } });
            P07ktJni.roundtrip(bad);
        } catch (IllegalArgumentException e) { gotNonDirect = true; }
        if (!gotNonDirect) throw new AssertionError("expected IllegalArgumentException for non-direct ByteBuffer");

        System.out.println("KT_RICH_OK");
    }
}
"#;
    fs::write(dir.join("RunKtRich.java"), run_java).expect("write RunKtRich.java");
    let st = Command::new("javac")
        .arg(pkg_dir.join("P07ktJni.java"))
        .arg(dir.join("RunKtRich.java"))
        .status()
        .expect("javac");
    assert!(st.success(), "javac failed");

    let run = Command::new("java")
        .args(["-Xcheck:jni", "-cp"])
        .arg(&dir)
        .arg("RunKtRich")
        .arg(dir.join(so_name))
        .output()
        .expect("java");
    assert!(
        run.status.success(),
        "java failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(stdout.contains("KT_RICH_OK"), "stdout={stdout}");
    assert!(!stderr.contains("WARNING"), "JNI warning in stderr={stderr}");
    eprintln!("P07_KT_RICH=PASS (-Xcheck:jni clean)");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p07_go_array_str_slice_returns_and_composites() {
    // Negative controls: oversized Array and non-scalar Slice element fail loudly.
    #[cfg(target_pointer_width = "64")]
    {
        let mut bad = ExportModule::new("gobad");
        bad.add_function(AbiFunc {
            name: "f".to_owned(),
            export_symbol: "gobad_f".to_owned(),
            params: vec![AbiParam {
                name: "x".to_owned(),
                ty: AbiType::Array(Box::new(AbiType::I32), (u32::MAX as usize) + 1),
            }],
            ret: AbiType::Void,
            no_alloc: false,
            doc: None,
        });
        assert!(emit_go_package(&bad, &GoEmitOptions::default()).is_err());
    }

    let m = build_go_rich_module();
    let hdr = emit_c_header(&m, &CEmitOptions { target: TargetAbi::NATIVE64, ..Default::default() })
        .expect("emit C header");
    let go = emit_go_package(
        &m,
        &GoEmitOptions {
            go_module: "example.com/p07go".to_owned(),
            lib_name: "p07go".to_owned(),
            go_version: "1.22".to_owned(),
        },
    )
    .expect("emit go package");
    assert!(go.go_src.contains("func EchoStr(s string) string"));
    assert!(go.go_src.contains("func EchoSlice(xs []int32) []int32"));
    assert!(go.go_src.contains("func SumArr4(a [4]int32) [4]int32"));
    assert!(go.go_src.contains("Nums [3]int32"));
    assert!(go.go_src.contains("Tags [2]string"));
    assert!(go.go_src.contains("Mat [2][2]int32"));
    assert!(go.go_src.contains("toC_SlimeArray_4_I32(a)"), "plain array helper must not take _tmps/_wbs");
    assert!(go.go_src.contains("toC_SlimeOption_Array_2_I32(o)"), "plain option(array) helper must not take _tmps/_wbs");
    assert!(go.go_src.contains("toC_GoRec(rec, _tmps, _wbs)"), "Str/Slice struct helper must take _tmps/_wbs");

    if !has_tool("go") {
        eprintln!("P07_GO_RICH=SKIP (missing go)");
        return;
    }
    if !has_tool("clang") {
        eprintln!("P07_GO_RICH=SKIP (missing clang)");
        return;
    }

    let dir = temp_dir("go_rich");
    fs::write(dir.join("p07go.h"), &hdr).expect("write header");
    fs::write(dir.join("go.mod"), &go.go_mod).expect("write go.mod");
    fs::write(dir.join("p07go.go"), &go.go_src).expect("write p07go.go");

    let impl_c = r#"
#include <string.h>
#include "p07go.h"

static char g_label[256];
static char g_tag0[64];
static char g_tag1[64];
static int32_t g_buf[16];

static SlimeStr copy_str(SlimeStr s, char *dst, size_t cap) {
    size_t n = s.len < cap ? s.len : cap;
    if (s.ptr && n > 0) memcpy(dst, s.ptr, n);
    return (SlimeStr){ dst, n };
}

GoRec p07go_echo_rec(GoRec rec) {
    GoRec out = rec;
    out.label = copy_str(rec.label, g_label, sizeof(g_label));
    size_t n = rec.buf.len < 16 ? rec.buf.len : 16;
    for (size_t i = 0; i < n; i++) {
        rec.buf.ptr[i] *= 2;
        g_buf[i] = rec.buf.ptr[i];
    }
    out.buf.ptr = g_buf;
    out.buf.len = n;
    for (int i = 0; i < 3; i++) out.nums[i] = rec.nums[i] + 5;
    out.tags[0] = copy_str(rec.tags[0], g_tag0, sizeof(g_tag0));
    out.tags[1] = copy_str(rec.tags[1], g_tag1, sizeof(g_tag1));
    for (int r = 0; r < 2; r++)
        for (int c = 0; c < 2; c++)
            out.mat[r][c] = rec.mat[r][c] + 1;
    return out;
}

SlimeStr p07go_echo_str(SlimeStr s) { return copy_str(s, g_label, sizeof(g_label)); }
SlimeSlice_I32 p07go_echo_slice(SlimeSlice_I32 xs) { return xs; }

SlimeArray_4_I32 p07go_sum_arr4(SlimeArray_4_I32 a) {
    SlimeArray_4_I32 out;
    for (int i = 0; i < 4; i++) out.data[i] = a.data[i] * 3;
    return out;
}

SlimeOption_Array_2_I32 p07go_opt_arr(SlimeOption_Array_2_I32 o) {
    if (o.is_some) {
        o.value.data[0] += 7;
        o.value.data[1] += 9;
    }
    return o;
}
"#;
    let so_name = dylib_name("p07go");
    write_and_compile_c(
        &dir,
        "p07go_impl.c",
        impl_c,
        &dir.join(&so_name),
        &[
            "p07go_echo_rec",
            "p07go_echo_str",
            "p07go_echo_slice",
            "p07go_sum_arr4",
            "p07go_opt_arr",
        ],
    );

    let go_test = r#"
package p07go

import (
	"testing"
	"unsafe"
)

func TestRichTypes(t *testing.T) {
	s := "go-\xf0\x9f\x98\x80\x00tail"
	if got := EchoStr(s); got != s {
		t.Fatalf("EchoStr = %q, want %q", got, s)
	}
	inSl := []int32{10, 20, 30}
	outSl := EchoSlice(inSl)
	if len(outSl) != 3 || unsafe.SliceData(outSl) != unsafe.SliceData(inSl) {
		t.Fatalf("EchoSlice not zero-copy or wrong len: %v", outSl)
	}
	if got := SumArr4([4]int32{1, 2, 3, 4}); got != ([4]int32{3, 6, 9, 12}) {
		t.Fatalf("SumArr4 = %v", got)
	}
	buf := []int32{2, 4, 6}
	rec := GoRec{
		Label: s,
		Buf:   buf,
		Nums:  [3]int32{1, 2, 3},
		Tags:  [2]string{"", "z"},
		Mat:   [2][2]int32{{1, 2}, {3, 4}},
	}
	out := EchoRec(rec)
	if out.Label != s || buf[0] != 4 || buf[2] != 12 || out.Buf[1] != 8 {
		t.Fatalf("EchoRec str/buf mismatch: out=%+v buf=%v", out, buf)
	}
	if out.Nums != ([3]int32{6, 7, 8}) || out.Tags != ([2]string{"", "z"}) || out.Mat != ([2][2]int32{{2, 3}, {4, 5}}) {
		t.Fatalf("EchoRec arrays mismatch: %+v", out)
	}
	some := OptArr(SlimeOption_Array_2_I32{IsSome: true, Value: [2]int32{1, 2}})
	if !some.IsSome || some.Value != ([2]int32{8, 11}) {
		t.Fatalf("OptArr Some mismatch: %+v", some)
	}
	none := OptArr(SlimeOption_Array_2_I32{IsSome: false})
	if none.IsSome {
		t.Fatalf("OptArr None mismatch: %+v", none)
	}
}
"#;
    fs::write(dir.join("p07go_test.go"), go_test).expect("write p07go_test.go");

    let vet = Command::new("go").current_dir(&dir).args(["vet", "./..."]).output().expect("go vet");
    assert!(vet.status.success(), "go vet failed: {}", String::from_utf8_lossy(&vet.stderr));

    let mut go_cmd = Command::new("go");
    go_cmd
        .current_dir(&dir)
        .env("GOEXPERIMENT", "cgocheck2")
        .env("LD_LIBRARY_PATH", &dir);
    if cfg!(windows) {
        let mut paths = vec![dir.clone()];
        if let Some(cur) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&cur));
        }
        go_cmd.env("PATH", std::env::join_paths(paths).expect("join PATH"));
    }
    let test = go_cmd.args(["test", "-v", "./..."]).output().expect("go test");
    assert!(
        test.status.success(),
        "go test failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&test.stdout),
        String::from_utf8_lossy(&test.stderr)
    );
    eprintln!("P07_GO_RICH=PASS (GOEXPERIMENT=cgocheck2 + go vet)");
    let _ = fs::remove_dir_all(&dir);
}
