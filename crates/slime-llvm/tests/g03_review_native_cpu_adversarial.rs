//! Independent blind adversarial tests for G03 native CPU compute codegen.
#![cfg(all(unix, any(target_arch = "aarch64", target_arch = "x86_64")))]

use slime_diagnostics::SourceMap;
use slime_llvm::emit::compute::{Batch, Buffer, MissedOptReason};
use slime_llvm::emit::{emit_module_with_build_sources, host_triple};
use slime_llvm::simd::native_cpu::{
    emit_native_map_kernel, emit_native_reduce_kernel, CpuElemTy, EmittedCpuKernel, ReduceOp,
};
use slime_llvm::{resolve_target_cpu, CodegenOptions, OptLevel, ResolvedCpu, Target, TargetCpu};
use slime_mir::{
    BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator,
    TrapCode, Type, UnOp,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("slime-g03-rev-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sp() -> Span {
    Span::synthetic()
}

fn run_ok(cmd: &mut Command) -> String {
    let out = cmd.output().expect("spawn command");
    assert!(
        out.status.success(),
        "command failed: {cmd:?}\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn wrap_ir(triple: &str, resolved: &ResolvedCpu, kernels: &[EmittedCpuKernel]) -> String {
    let mut decls = std::collections::BTreeSet::new();
    let mut body = String::new();
    for k in kernels {
        decls.extend(k.decls.iter().cloned());
        body.push_str(&k.ir);
    }
    let dl = slime_llvm::target::canonical_datalayout(Target::Native, triple).unwrap_or("");
    let feat = resolved.llvm_features_attr();
    let attr_feat = if feat.is_empty() {
        String::new()
    } else {
        format!(" \"target-features\"=\"{feat}\"")
    };
    let mut out = format!(
        "source_filename = \"g03_rev\"\ntarget datalayout = \"{dl}\"\ntarget triple = \"{triple}\"\n\
         declare void @__slime_trap(i32) noreturn\n"
    );
    for d in decls {
        out.push_str(&d);
        out.push('\n');
    }
    out.push_str(&body);
    out.push_str(&format!(
        "\n!0 = !{{!\"branch_weights\", i32 1, i32 2000}}\n\
         !1 = distinct !{{!1, !{{!\"llvm.loop.vectorize.enable\", i1 false}}, !{{!\"llvm.loop.unroll.disable\"}}}}\n\
         attributes #0 = {{ \"target-cpu\"=\"{}\"{attr_feat} }}\n",
        resolved.cpu
    ));
    out
}

fn build_reassigned_param_map() -> Function {
    // fn f(mut x: f32, y: f32) -> f32 { x = x + y; let z = x * 2.0f32; return z }
    let mut f = Function::new("reassign_param", Type::F32, sp());
    let x = f.add_param("x", Type::F32, false, sp());
    let y = f.add_param("y", Type::F32, false, sp());
    let z = f.add_local("z", Type::F32, false, sp());
    let b0 = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).stmts.push(Statement::Assign {
        place: Place::local(x),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::copy_local(x),
            rhs: Operand::copy_local(y),
        },
        span: sp(),
    });
    f.block_mut(b0).stmts.push(Statement::Assign {
        place: Place::local(z),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::F32(2.0)),
        },
        span: sp(),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(z),
        span: sp(),
    });
    f
}

fn build_fma_trap_map(ty: Type) -> Function {
    // strict IEEE-754: (x * y) + x — must NOT contract to FMA!
    let mut f = Function::new("fma_trap", ty.clone(), sp());
    let x = f.add_param("x", ty.clone(), false, sp());
    let y = f.add_param("y", ty.clone(), false, sp());
    let t = f.add_local("t", ty.clone(), false, sp());
    let r = f.add_local("r", ty, false, sp());
    let b0 = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).stmts.push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::copy_local(x),
            rhs: Operand::copy_local(y),
        },
        span: sp(),
    });
    f.block_mut(b0).stmts.push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::copy_local(t),
            rhs: Operand::copy_local(x),
        },
        span: sp(),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(),
    });
    f
}

fn build_bin_map(name: &str, ty: Type, op: BinOp) -> Function {
    let mut f = Function::new(name, ty.clone(), sp());
    let x = f.add_param("x", ty.clone(), false, sp());
    let y = f.add_param("y", ty.clone(), false, sp());
    let r = f.add_local("r", ty, false, sp());
    let b0 = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).stmts.push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op,
            lhs: Operand::copy_local(x),
            rhs: Operand::copy_local(y),
        },
        span: sp(),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(),
    });
    f
}

fn build_un_map(name: &str, ty: Type, op: UnOp) -> Function {
    let mut f = Function::new(name, ty.clone(), sp());
    let x = f.add_param("x", ty.clone(), false, sp());
    let r = f.add_local("r", ty, false, sp());
    let b0 = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).stmts.push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::UnaryOp {
            op,
            operand: Operand::copy_local(x),
        },
        span: sp(),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(),
    });
    f
}

#[test]
fn map_param_reassignment_and_chunk_negative_bounds_must_be_safe() {
    let dir = TempDir::new("param-chunk");
    let triple = host_triple();
    let cpu = resolve_target_cpu(Target::Native, TargetCpu::Native, triple, false);
    let k = emit_native_map_kernel(&build_reassigned_param_map(), "rp", triple, &cpu, None, 1)
        .expect("emit reassign_param");
    let ir = wrap_ir(triple, &cpu, &[k]);
    let ir_path = dir.path().join("rp.ll");
    fs::write(&ir_path, &ir).expect("write ir");
    let c_path = dir.path().join("harness.c");
    fs::write(
        &c_path,
        r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <signal.h>
#include <unistd.h>

void __slime_trap(uint32_t code) { (void)code; _exit(99); }
extern uint32_t rp_scalar(uint32_t count, const float *x, const float *y, float *out);
extern uint32_t rp_simd(uint32_t count, const float *x, const float *y, float *out);
extern uint32_t rp_auto(uint32_t count, const float *x, const float *y, float *out);
extern uint32_t rp_chunk(int32_t lo, int32_t hi, const float *x, const float *y, float *out);

int main(void) {
    float x[17], y[17], out[17];
    for (int i = 0; i < 17; ++i) { x[i] = (float)(i + 1); y[i] = 10.0f; out[i] = -1.0f; }
    int fails = 0;

    if (rp_scalar(17, x, y, out) != 17) { printf("FAIL scalar rc\n"); return 1; }
    for (int i = 0; i < 17; ++i) {
        float exp = (x[i] + y[i]) * 2.0f;
        if (out[i] != exp) {
            printf("BUG param_reassign scalar[%d]: got %g expected %g\n", i, out[i], exp);
            fails++;
            break;
        }
    }
    memset(out, 0, sizeof(out));
    if (rp_simd(17, x, y, out) == 0) { printf("FAIL simd rc\n"); return 1; }
    for (int i = 0; i < 17; ++i) {
        float exp = (x[i] + y[i]) * 2.0f;
        if (out[i] != exp) {
            printf("BUG param_reassign simd[%d]: got %g expected %g\n", i, out[i], exp);
            fails++;
            break;
        }
    }

    /* Check negative lo/hi in rp_chunk MUST return 0 with zero OOB reads/writes. */
    uint32_t crc = rp_chunk(-5, -1, x + 8, y + 8, out + 8);
    if (crc != 0) {
        printf("BUG chunk_negative_bounds: rp_chunk(-5, -1, ...) returned %u instead of 0\n", crc);
        fails++;
    }
    return fails ? 2 : 0;
}
"#,
    )
    .expect("write harness");
    let exe = dir.path().join("harness");
    run_ok(
        Command::new("clang")
            .args(["-O2", "-ffp-contract=off"])
            .arg(&ir_path)
            .arg(&c_path)
            .arg("-o")
            .arg(&exe),
    );
    let out = Command::new(&exe).output().expect("run harness");
    assert!(
        out.status.success(),
        "adversarial param/chunk check failed (status {:?}):\n{}\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn emit_module_with_compute_checked_batch_validates_with_debug_sources() {
    let dir = TempDir::new("debug-prof");
    let mut sources = SourceMap::new();
    let fid = sources.add_file("chk_dbg.slime", "pub fn chk_add(x: i32, y: i32) -> i32 { x + y }\n");
    let span = Span::new(fid.0, 0, 47);
    let mut m = Module::new("chk_dbg");
    let mut f = Function::new("chk_add", Type::I32, span);
    let x = f.add_param("x", Type::I32, false, span);
    let y = f.add_param("y", Type::I32, false, span);
    let r = f.add_local("r", Type::I32, false, span);
    let b0 = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).stmts.push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(x),
            rhs: Operand::copy_local(y),
        },
        span,
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span,
    });
    f.is_pub = true;
    m.add_function(f);
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        simd128: true,
        native_triple: host_triple().to_owned(),
        ..Default::default()
    };
    let batches = vec![Batch {
        function: "chk_add".into(),
        symbol: "slime_map_chk_add".into(),
        buffers: vec![
            Buffer { stride: 4, fields: std::iter::once(0..4).collect() },
            Buffer { stride: 4, fields: std::iter::once(0..4).collect() },
            Buffer { stride: 4, fields: std::iter::once(0..4).collect() },
        ],
        simd: true,
    }];
    let emitted = emit_module_with_build_sources(
        &m,
        &opts,
        Some(&sources),
        &batches,
        false,
        None,
        Some(&sources),
    )
    .expect("emit module with debug sources");
    let ll = dir.path().join("chk_dbg.ll");
    let obj = dir.path().join("chk_dbg.o");
    fs::write(&ll, &emitted.llvm_ir).expect("write ir");
    run_ok(
        Command::new("llc")
            .args(["-filetype=obj", "-verify-machineinstrs"])
            .arg(&ll)
            .arg("-o")
            .arg(&obj),
    );
}

#[test]
fn native_cpu_guard_pages_ieee_no_fma_and_overflow_exact_order() {
    let dir = TempDir::new("guard-ieee-ovf");
    let triple = host_triple();
    let cpu = resolve_target_cpu(Target::Native, TargetCpu::Native, triple, false);
    let k_fma32 = emit_native_map_kernel(&build_fma_trap_map(Type::F32), "fm32", triple, &cpu, None, 1)
        .expect("emit fm32");
    let k_fma64 = emit_native_map_kernel(&build_fma_trap_map(Type::F64), "fm64", triple, &cpu, None, 1)
        .expect("emit fm64");
    let k_cadd32 = emit_native_map_kernel(
        &build_bin_map("ca32", Type::I32, BinOp::CheckedAdd),
        "ca32",
        triple,
        &cpu,
        None,
        1,
    )
    .expect("emit ca32");
    let k_cneg32 = emit_native_map_kernel(
        &build_un_map("cn32", Type::I32, UnOp::CheckedNeg),
        "cn32",
        triple,
        &cpu,
        None,
        1,
    )
    .expect("emit cn32");
    let k_fmin32 = emit_native_map_kernel(
        &build_bin_map("mn32", Type::F32, BinOp::FMin),
        "mn32",
        triple,
        &cpu,
        None,
        1,
    )
    .expect("emit mn32");
    let k_fmax64 = emit_native_map_kernel(
        &build_bin_map("mx64", Type::F64, BinOp::FMax),
        "mx64",
        triple,
        &cpu,
        None,
        1,
    )
    .expect("emit mx64");

    let ir = wrap_ir(triple, &cpu, &[k_fma32, k_fma64, k_cadd32, k_cneg32, k_fmin32, k_fmax64]);
    let ll = dir.path().join("kernels.ll");
    let obj = dir.path().join("kernels.o");
    fs::write(&ll, &ir).expect("write ir");
    run_ok(
        Command::new("clang")
            .args(["-O3", "-ffp-contract=off", "-c"])
            .arg(&ll)
            .arg("-o")
            .arg(&obj),
    );

    // Check zero allocator imports in compiled object file.
    let undef = run_ok(Command::new("llvm-nm").args(["-u"]).arg(&obj));
    for forbidden in ["malloc", "calloc", "realloc", "free", "__slime_alloc"] {
        assert!(
            !undef.lines().any(|l| l.split_whitespace().last() == Some(forbidden)
                || l.split_whitespace().last() == Some(&format!("_{forbidden}"))),
            "unexpected allocator import `{forbidden}` in compute object:\n{undef}"
        );
    }

    // Check zero FMA contraction instructions inside strict f32/f64 map kernels.
    let asm = run_ok(Command::new("llvm-objdump").args(["-d", "--no-show-raw-insn"]).arg(&obj));
    for sym in ["fm32_simd", "fm64_simd"] {
        let marker = if asm.contains(&format!("<{sym}>:")) {
            format!("<{sym}>:")
        } else {
            format!("<_{sym}>:")
        };
        let (_, rest) = asm.split_once(&marker).unwrap_or_else(|| panic!("missing {marker}"));
        let body = rest.split("\n\n").next().unwrap_or("");
        for fma in ["vfmadd", "vfmsub", "vfnmadd", "vfnmsub", "fmla", "fmls", "fmadd", "fmsub"] {
            assert!(
                !body.contains(fma),
                "strict IEEE kernel `{sym}` contracted to FMA (`{fma}`):\n{body}"
            );
        }
    }

    let c_path = dir.path().join("guard_test.c");
    fs::write(
        &c_path,
        format!(
            r#"
#include <assert.h>
#include <math.h>
#include <setjmp.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

static sigjmp_buf g_jb;
static volatile uint32_t g_trap_code = 0;
void __slime_trap(uint32_t code) {{ g_trap_code = code; siglongjmp(g_jb, 1); }}

extern uint32_t fm32_scalar(uint32_t, const float *, const float *, float *);
extern uint32_t fm32_simd(uint32_t, const float *, const float *, float *);
extern uint32_t fm32_auto(uint32_t, const float *, const float *, float *);
extern uint32_t fm64_scalar(uint32_t, const double *, const double *, double *);
extern uint32_t fm64_simd(uint32_t, const double *, const double *, double *);
extern uint32_t ca32_simd(uint32_t, const int32_t *, const int32_t *, int32_t *);
extern uint32_t cn32_simd(uint32_t, const int32_t *, int32_t *);
extern uint32_t mn32_auto(uint32_t, const float *, const float *, float *);
extern uint32_t mx64_auto(uint32_t, const double *, const double *, double *);

static void *alloc_guarded_tail(size_t n_bytes, size_t *mapped_len, void **base_out) {{
    size_t pg = (size_t)sysconf(_SC_PAGESIZE);
    size_t data_pages = (n_bytes + pg - 1) / pg;
    if (data_pages == 0) data_pages = 1;
    size_t total = (data_pages + 1) * pg;
    uint8_t *base = mmap(NULL, total, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    assert(base != MAP_FAILED);
    assert(mprotect(base + data_pages * pg, pg, PROT_NONE) == 0);
    *mapped_len = total;
    *base_out = base;
    return base + data_pages * pg - n_bytes;
}}

static int eq_f32(float a, float b) {{ return memcmp(&a, &b, 4) == 0; }}
static int eq_f64(double a, double b) {{ return memcmp(&a, &b, 8) == 0; }}

int main(void) {{
    const uint32_t counts[] = {{1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 255, 256, 257, 1024, 1025}};
    for (size_t k = 0; k < sizeof(counts)/sizeof(*counts); ++k) {{
        uint32_t n = counts[k];
        size_t ma, mb, mo; void *ba, *bb, *bo;
        float *a = alloc_guarded_tail((size_t)n * 4, &ma, &ba);
        float *b = alloc_guarded_tail((size_t)n * 4, &mb, &bb);
        float *o = alloc_guarded_tail((size_t)n * 4, &mo, &bo);
        for (uint32_t i = 0; i < n; ++i) {{
            a[i] = (i % 4 == 0) ? 0x1.000002p0f : (i % 4 == 1) ? -0.0f : (i % 4 == 2) ? 0x1p-145f : (float)(i + 1) * 0.5f;
            b[i] = (i % 4 == 0) ? -0x1.fffffep-1f : (i % 4 == 1) ? 1.0f : (i % 4 == 2) ? 1.0f : -0.25f;
            o[i] = -999.0f;
        }}
        assert(fm32_auto(n, a, b, o) == n);
        for (uint32_t i = 0; i < n; ++i) {{
            volatile float prod = a[i] * b[i];
            float exp = prod + a[i];
            assert(eq_f32(o[i], exp));
        }}
        /* Identical read-only inputs and adjacent non-overlapping buffers */
        assert(fm32_scalar(n, a, a, o) == n);
        munmap(ba, ma); munmap(bb, mb); munmap(bo, mo);
    }}

    /* Adjacent non-overlapping and overlap rejections (use count=16 to satisfy W128/W256/W512 min lanes) */
    float buf[64];
    for (int i = 0; i < 64; ++i) buf[i] = (float)(i + 1);
    assert(fm32_simd(16, buf, buf, buf + 16) > 0);
    assert(fm32_simd(16, buf + 16, buf + 16, buf) > 0);
    assert(fm32_simd(16, buf, buf, buf) == 0);
    assert(fm32_simd(16, buf, buf + 1, buf + 2) == 0);
    assert(fm32_simd(16, buf + 2, buf, buf + 1) == 0);
    assert(fm32_simd(16, NULL, buf, buf + 16) == 0);
    assert(fm32_simd(UINT32_MAX, buf, buf, buf + 16) == 0);
    assert(fm32_simd(0x80000000u, buf, buf, buf + 16) == 0);
    assert(fm32_simd(16, buf, buf, (float *)((uintptr_t)(buf + 16) | 1u)) == 0);

    /* f64 FMA trap */
    double da[8], db[8], dout[8];
    for (int i = 0; i < 8; ++i) {{ da[i] = 0x1.0000000000001p0; db[i] = -0x1.fffffffffffffp-1; dout[i] = 0; }}
    assert(fm64_simd(8, da, db, dout) > 0);
    for (int i = 0; i < 8; ++i) {{
        volatile double p = da[i] * db[i];
        double exp = p + da[i];
        assert(eq_f64(dout[i], exp));
    }}

    /* FMin/FMax NaN and signed-zero semantics (use _auto so 8/4 elements work on W512 too) */
    float fma[8] = {{-0.0f, 0.0f, NAN, 1.0f, NAN, -INFINITY, 0x1p-149f, 5.0f}};
    float fmb[8] = {{0.0f, -0.0f, 2.0f, NAN, NAN, INFINITY, -0.0f, 3.0f}};
    float fmo[8];
    assert(mn32_auto(8, fma, fmb, fmo) == 8);
    assert(eq_f32(fmo[0], -0.0f));
    assert(eq_f32(fmo[1], -0.0f));
    assert(eq_f32(fmo[2], 2.0f));
    assert(eq_f32(fmo[3], 1.0f));
    assert(isnan(fmo[4]));
    assert(eq_f32(fmo[5], -INFINITY));
    assert(eq_f32(fmo[6], -0.0f));
    assert(eq_f32(fmo[7], 3.0f));

    double dma[4] = {{-0.0, NAN, 1.0, NAN}};
    double dmb[4] = {{0.0, 2.0, NAN, NAN}};
    double dmo[4];
    assert(mx64_auto(4, dma, dmb, dmo) == 4);
    assert(eq_f64(dmo[0], 0.0));
    assert(eq_f64(dmo[1], 2.0));
    assert(eq_f64(dmo[2], 1.0));
    assert(isnan(dmo[3]));

    /* CheckedAdd overflow at lane 3 (mid-vector): lanes 0..2 committed, lane 3 untouched, trap=IntegerOverflow */
    int32_t ia[17], ib[17], io[17];
    for (int i = 0; i < 17; ++i) {{ ia[i] = i + 1; ib[i] = 10; io[i] = -777; }}
    ia[3] = INT32_MAX; ib[3] = 1;
    g_trap_code = 0;
    if (sigsetjmp(g_jb, 1) == 0) {{
        ca32_simd(17, ia, ib, io);
        assert(0 && "expected overflow trap at lane 3");
    }}
    assert(g_trap_code == {ovf});
    assert(io[0] == 11 && io[1] == 12 && io[2] == 13 && io[3] == -777);

    /* CheckedNeg(INT32_MIN) at tail index 16 */
    for (int i = 0; i < 17; ++i) {{ ia[i] = i; io[i] = -555; }}
    ia[16] = INT32_MIN;
    g_trap_code = 0;
    if (sigsetjmp(g_jb, 1) == 0) {{
        cn32_simd(17, ia, io);
        assert(0 && "expected CheckedNeg trap at tail 16");
    }}
    assert(g_trap_code == {ovf});
    for (int i = 0; i < 16; ++i) assert(io[i] == -i);
    assert(io[16] == -555);
    return 0;
}}
"#,
            ovf = TrapCode::IntegerOverflow as u32
        ),
    )
    .expect("write guard test");
    let exe = dir.path().join("guard_test");
    run_ok(
        Command::new("clang")
            .args(["-O2", "-ffp-contract=off"])
            .arg(&obj)
            .arg(&c_path)
            .arg("-o")
            .arg(&exe),
    );
    run_ok(&mut Command::new(&exe));
}

#[test]
fn avx512_without_avx2_must_not_claim_256bit_avx2() {
    let weird = ResolvedCpu::with_features(
        "avx512-no-avx2",
        "x86-64",
        vec!["+avx512f".into(), "-avx2".into()],
    );
    let widths = weird.legal_vector_widths_bits("x86_64-unknown-linux-gnu");
    assert!(
        !widths.contains(&256),
        "legal_vector_widths_bits claimed 256-bit AVX2 despite explicit -avx2: {widths:?}"
    );
}

#[test]
fn non_standard_requested_width_must_explain_fallback() {
    let avx2 = ResolvedCpu::with_features("avx2", "x86-64-v3", vec!["+avx2".into(), "+sse2".into()]);
    let k_192 = emit_native_reduce_kernel(
        "r192",
        ReduceOp::FAdd,
        CpuElemTy::F64,
        "x86_64-unknown-linux-gnu",
        &avx2,
        Some(192),
        1,
    )
    .expect("emit r192");
    assert!(
        !k_192.report.missed.is_empty(),
        "requested_bits=192 silently fell back to {} bits with empty missed report",
        k_192.report.selected_bits
    );
}

#[test]
fn leaf_cb_must_not_silently_truncate_64bit_bounds() {
    let triple = host_triple();
    let cpu = resolve_target_cpu(Target::Native, TargetCpu::Native, triple, false);
    let k_red = emit_native_reduce_kernel("rf64", ReduceOp::FAdd, CpuElemTy::F64, triple, &cpu, None, 1)
        .expect("emit rf64");
    let (_, cb_rest) = k_red.ir.split_once("@rf64_leaf_cb(").expect("leaf_cb present");
    let cb_body = cb_rest.split('}').next().unwrap_or("");
    assert!(
        !cb_body.contains("trunc i64 %hi to i32") || cb_body.contains("icmp") || cb_body.contains("trap"),
        "rf64_leaf_cb silently truncates 64-bit bounds without checking overflow:\n{cb_body}"
    );
}

#[test]
fn scalar_only_fallback_emits_zero_vector_ops_and_reports_reason() {
    let scalar_cpu = ResolvedCpu::scalar_only("x86_64-unknown-linux-gnu");
    let k_sc = emit_native_reduce_kernel(
        "rsc",
        ReduceOp::FAdd,
        CpuElemTy::F32,
        "x86_64-unknown-linux-gnu",
        &scalar_cpu,
        None,
        1,
    )
    .expect("emit scalar fallback");
    assert_eq!(k_sc.report.selected_bits, 0);
    assert!(k_sc.report.missed.iter().any(|m| matches!(m.reason, MissedOptReason::TargetLacksFeature { .. })));
    assert!(!k_sc.ir.contains("<4 x ") && !k_sc.ir.contains("<8 x ") && !k_sc.ir.contains("<16 x "));
}

#[test]
fn reduce_all_ops_and_types_match_scalar_oracle_and_trap_on_overflow() {
    let dir = TempDir::new("reduce-all");
    let triple = host_triple();
    let cpu = resolve_target_cpu(Target::Native, TargetCpu::Native, triple, false);
    let k_fadd32 = emit_native_reduce_kernel("rf32", ReduceOp::FAdd, CpuElemTy::F32, triple, &cpu, None, 1).expect("emit rf32");
    let k_fmin32 = emit_native_reduce_kernel("rmnf32", ReduceOp::FMin, CpuElemTy::F32, triple, &cpu, None, 1).expect("emit rmnf32");
    let k_fmax64 = emit_native_reduce_kernel("rmxf64", ReduceOp::FMax, CpuElemTy::F64, triple, &cpu, None, 1).expect("emit rmxf64");
    let k_cadd32 = emit_native_reduce_kernel("rcai32", ReduceOp::CheckedAdd, CpuElemTy::I32, triple, &cpu, None, 1).expect("emit rcai32");
    let k_min32 = emit_native_reduce_kernel("rmni32", ReduceOp::Min, CpuElemTy::I32, triple, &cpu, None, 1).expect("emit rmni32");
    let k_max64 = emit_native_reduce_kernel("rmxu64", ReduceOp::Max, CpuElemTy::U64, triple, &cpu, None, 1).expect("emit rmxu64");
    let ir = wrap_ir(triple, &cpu, &[k_fadd32, k_fmin32, k_fmax64, k_cadd32, k_min32, k_max64]);
    let ll = dir.path().join("red.ll");
    fs::write(&ll, &ir).expect("write red.ll");
    let c = dir.path().join("red.c");
    fs::write(
        &c,
        format!(
            r#"
#include <assert.h>
#include <limits.h>
#include <math.h>
#include <setjmp.h>
#include <stdint.h>
#include <string.h>
static sigjmp_buf g_jb;
static volatile uint32_t g_trap = 0;
void __slime_trap(uint32_t code) {{ g_trap = code; siglongjmp(g_jb, 1); }}
extern uint32_t rf32_scalar(uint32_t, const float *, float *);
extern uint32_t rf32_simd(uint32_t, const float *, float *);
extern uint32_t rmnf32_scalar(uint32_t, const float *, float *);
extern uint32_t rmnf32_simd(uint32_t, const float *, float *);
extern uint32_t rmxf64_scalar(uint32_t, const double *, double *);
extern uint32_t rmxf64_simd(uint32_t, const double *, double *);
extern uint32_t rcai32_scalar(uint32_t, const int32_t *, int32_t *);
extern uint32_t rcai32_simd(uint32_t, const int32_t *, int32_t *);
extern uint32_t rmni32_scalar(uint32_t, const int32_t *, int32_t *);
extern uint32_t rmni32_simd(uint32_t, const int32_t *, int32_t *);
extern uint32_t rmxu64_scalar(uint32_t, const uint64_t *, uint64_t *);
extern uint32_t rmxu64_simd(uint32_t, const uint64_t *, uint64_t *);
int main(void) {{
    uint32_t counts[] = {{0, 1, 2, 3, 7, 8, 9, 15, 16, 17, 31, 32, 33, 65}};
    float fa[65]; double da[65]; int32_t ia[65]; uint64_t ua[65];
    for (int i = 0; i < 65; ++i) {{
        fa[i] = (i % 7 == 0) ? 1e16f : (i % 7 == 1) ? -1e16f : (i % 7 == 2) ? -0.0f : (i % 7 == 3) ? 0.25f : (float)(i - 30);
        da[i] = (i % 9 == 0) ? NAN : (i % 9 == 1) ? -0.0 : (i % 9 == 2) ? 0.0 : (double)(i - 20);
        ia[i] = (i == 19) ? -100000 : (i == 3) ? -500 : (i - 10) * 3;
        ua[i] = (i == 32) ? UINT64_MAX : (uint64_t)(i * 1000 + 7);
    }}
    for (size_t k = 0; k < sizeof(counts)/sizeof(*counts); ++k) {{
        uint32_t n = counts[k];
        float fs = 0, fv = 0; double ds = 0, dv = 0; int32_t is = 0, iv = 0; uint64_t us = 0, uv = 0;
        assert(rf32_scalar(n, fa, &fs) && rf32_simd(n, fa, &fv));
        assert(memcmp(&fs, &fv, 4) == 0);
        assert(rmnf32_scalar(n, fa, &fs) && rmnf32_simd(n, fa, &fv));
        assert(memcmp(&fs, &fv, 4) == 0);
        assert(rmxf64_scalar(n, da, &ds) && rmxf64_simd(n, da, &dv));
        assert(memcmp(&ds, &dv, 8) == 0);
        assert(rcai32_scalar(n, ia, &is) && rcai32_simd(n, ia, &iv) && is == iv);
        assert(rmni32_scalar(n, ia, &is) && rmni32_simd(n, ia, &iv) && is == iv);
        assert(rmxu64_scalar(n, ua, &us) && rmxu64_simd(n, ua, &uv) && us == uv);
    }}
    /* Separate INT32_MIN test for Min */
    int32_t min_arr[33]; for (int i = 0; i < 33; ++i) min_arr[i] = (i == 19) ? INT32_MIN : i;
    int32_t ms = 0, mv = 0;
    assert(rmni32_scalar(33, min_arr, &ms) && rmni32_simd(33, min_arr, &mv) && ms == INT32_MIN && mv == INT32_MIN);
    /* FMin NaN + -0.0 */
    float nf[17]; for (int i = 0; i < 17; ++i) nf[i] = (i == 0 || i == 16) ? NAN : (i == 5 ? -0.0f : 0.0f);
    float fs = 0, fv = 0;
    assert(rmnf32_scalar(17, nf, &fs) && rmnf32_simd(17, nf, &fv));
    assert(memcmp(&fs, &fv, 4) == 0);
    /* CheckedAdd cross-lane tree overflow (no single lane overflows!) */
    int32_t iv = 0;
    int32_t ov[16] = {{0}}; ov[0] = INT32_MAX; ov[1] = 1;
    g_trap = 0;
    if (sigsetjmp(g_jb, 1) == 0) {{ rcai32_simd(16, ov, &iv); assert(0 && "expected tree-fold overflow"); }}
    assert(g_trap == {ovf});
    /* CheckedAdd mid-vector lane overflow at i=21 (lane 5, vi=16) */
    int32_t ov2[32] = {{0}}; ov2[5] = INT32_MAX; ov2[21] = 1;
    g_trap = 0;
    if (sigsetjmp(g_jb, 1) == 0) {{ rcai32_simd(32, ov2, &iv); assert(0 && "expected lane overflow"); }}
    assert(g_trap == {ovf});
    /* Negative count rejected */
    assert(rf32_scalar(UINT32_MAX, fa, &fs) == 0);
    assert(rf32_simd(UINT32_MAX, fa, &fv) == 0);
    return 0;
}}
"#,
            ovf = TrapCode::IntegerOverflow as u32
        ),
    )
    .expect("write red.c");
    let exe = dir.path().join("red");
    run_ok(Command::new("clang").args(["-O3", "-ffp-contract=off"]).arg(&ll).arg(&c).arg("-o").arg(&exe));
    run_ok(&mut Command::new(&exe));
}

#[test]
fn cross_target_baseline_and_feature_disassembly_are_strict() {
    let dir = TempDir::new("cross-asm");
    let f_fma = build_fma_trap_map(Type::F32);
    let cases = [
        ("x86_64-unknown-linux-gnu", TargetCpu::Generic, "sse2"),
        ("x86_64-unknown-linux-gnu", TargetCpu::X86_64V3, "avx2"),
        ("x86_64-pc-windows-msvc", TargetCpu::Generic, "win-sse2"),
        ("aarch64-unknown-linux-gnu", TargetCpu::Generic, "neon"),
        ("arm64-apple-darwin", TargetCpu::AppleM1, "m1"),
    ];
    for (triple, tc, tag) in cases {
        let resolved = resolve_target_cpu(Target::Native, tc, triple, false);
        let k = emit_native_map_kernel(&f_fma, "xfm", triple, &resolved, None, 1)
            .expect("emit cross kernel");
        let ir = wrap_ir(triple, &resolved, &[k]);
        let ll = dir.path().join(format!("{tag}.ll"));
        let obj = dir.path().join(format!("{tag}.o"));
        fs::write(&ll, &ir).expect("write ir");
        // Pass NO -march/-mcpu flags to llc: IR attributes must be self-contained.
        run_ok(Command::new("llc").args(["-filetype=obj"]).arg(&ll).arg("-o").arg(&obj));
        let asm = run_ok(Command::new("llvm-objdump").args(["-d", "--no-show-raw-insn"]).arg(&obj));
        let marker = if asm.contains("<xfm_simd>:") { "<xfm_simd>:" } else { "<_xfm_simd>:" };
        let (_, rest) = asm.split_once(marker).unwrap_or_else(|| panic!("missing {marker} in {tag}"));
        let body = rest.split("\n\n").next().unwrap_or("");
        if matches!(tag, "sse2" | "win-sse2") {
            assert!(!body.contains("%ymm") && !body.contains("vaddps") && !body.contains("vfmadd"),
                "baseline {tag} leaked AVX/FMA:\n{body}");
        }
        if tag == "avx2" {
            assert!(!body.contains("vfmadd"), "x86-64-v3 contracted strict f32:\n{body}");
        }
        if matches!(tag, "neon" | "m1") {
            assert!(!body.contains("fmla") && !body.contains("fmls") && !body.contains("z0."),
                "ARM64 {tag} leaked FMA or SVE:\n{body}");
        }
    }
}
