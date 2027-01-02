//! Native POSIX LLVM IR helper for automatic Metal GPU dispatch of eligible `forks(...)` calls.
//!
//! Emits **0 bytes** when `m.fork_gpu_kernels` is empty, on `wasm32`, or on Windows native targets.
//! Talks the existing `slime_gpu_metal` stdio RPC protocol (`SLIME_GPU_METAL` env var) with zero
//! changes to `runtime/` and zero extra link libraries beyond libc.
//! All writes go through `send(2)` on a `SOCK_STREAM` `socketpair` (`SO_NOSIGPIPE` on Apple,
//! `MSG_NOSIGNAL` on Linux), so a crashed or exiting runtime binary never kills the host with `SIGPIPE`.

use std::fmt::Write as _;

use slime_mir::{ForkGpuKernel, Module};

use crate::emit::{llvm_type, llvm_type_size_align, CodegenOptions, Target};

const USAGE_STORAGE_RW: u32 = 1 | 4 | 8; // STORAGE | COPY_SRC | COPY_DST
const USAGE_UNIFORM_DST: u32 = 2 | 8; // UNIFORM | COPY_DST

pub(super) fn enabled(m: &Module, options: &CodegenOptions) -> bool {
    options.target == Target::Native
        && !options.native_triple.contains("windows")
        && !m.fork_gpu_kernels.is_empty()
}

fn ir_bytes(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() + 4);
    for &b in bytes {
        if (0x20..=0x7e).contains(&b) && b != b'"' && b != b'\\' {
            s.push(b as char);
        } else {
            let _ = write!(s, "\\{b:02X}");
        }
    }
    s.push_str("\\00");
    s
}

fn emit_cstr(out: &mut String, name: &str, s: &str) {
    let bytes = s.as_bytes();
    let _ = writeln!(
        out,
        "{name} = private unnamed_addr constant [{} x i8] c\"{}\", align 1",
        bytes.len() + 1,
        ir_bytes(bytes)
    );
}

pub(super) fn emit_helpers(out: &mut String, m: &Module, options: &CodegenOptions) {
    if !enabled(m, options) {
        return;
    }
    let is_apple = options.native_triple.contains("apple");
    let send_flags = if is_apple { 0i32 } else { 16384i32 /* MSG_NOSIGNAL */ };
    let (st_mode_off, st_mode_ty) = if is_apple {
        (4u32, "i16")
    } else if options.native_triple.starts_with("aarch64") {
        (16u32, "i32")
    } else {
        (24u32, "i32")
    };
    out.push_str(
        r#"
declare ptr @getenv(ptr) nounwind
declare i32 @access(ptr, i32) nounwind
declare i32 @stat(ptr, ptr) nounwind
declare i32 @socketpair(i32, i32, i32, ptr) nounwind
declare i32 @setsockopt(i32, i32, i32, ptr, i32) nounwind
declare i64 @send(i32, ptr, i64, i32) nounwind
declare i32 @dup(i32) nounwind
declare i32 @fork() nounwind
declare i32 @dup2(i32, i32) nounwind
declare i32 @close(i32) nounwind
declare i32 @execl(ptr, ptr, ...) nounwind
declare void @_exit(i32) noreturn nounwind
declare ptr @fdopen(i32, ptr) nounwind
declare i32 @snprintf(ptr, i64, ptr, ...) nounwind
declare ptr @fgets(ptr, i32, ptr) nounwind
declare i32 @fgetc(ptr) nounwind
declare i64 @fread(ptr, i64, i64, ptr) nounwind
declare i32 @fclose(ptr) nounwind
declare i32 @waitpid(i32, ptr, i32) nounwind
declare i32 @strcmp(ptr, ptr) nounwind
declare i32 @strncmp(ptr, ptr, i64) nounwind
declare ptr @strrchr(ptr, i32) nounwind
declare i64 @strlen(ptr) nounwind
declare ptr @dlopen(ptr, i32) nounwind
declare ptr @dlsym(ptr, ptr) nounwind
declare i32 @dlclose(ptr) nounwind
declare i64 @strtoull(ptr, ptr, i32) nounwind
declare i32 @dprintf(i32, ptr, ...) nounwind
"#,
    );
    let metal_lib_name = if is_apple {
        "libslime_gpu_metal.dylib"
    } else {
        "libslime_gpu_metal.so"
    };
    for (name, val) in [
        ("@.fgpu.env_mode", "SLIME_FORKS_GPU"),
        ("@.fgpu.env_min", "SLIME_FORKS_GPU_MIN"),
        ("@.fgpu.env_trace", "SLIME_FORKS_GPU_TRACE"),
        ("@.fgpu.env_metal", "SLIME_GPU_METAL"),
        ("@.fgpu.env_metal_lib", "SLIME_GPU_METAL_LIB"),
        ("@.fgpu.env_vulkan", "SLIME_GPU_VULKAN"),
        ("@.fgpu.env_vulkan_lib", "SLIME_GPU_VULKAN_LIB"),
        ("@.fgpu.env_d3d12", "SLIME_GPU_D3D12"),
        ("@.fgpu.env_d3d12_lib", "SLIME_GPU_D3D12_LIB"),
        ("@.fgpu.metal_lib_name", metal_lib_name),
        ("@.fgpu.mode_safe", "safe"),
        ("@.fgpu.sym_init", "slime_gpu_inproc_init"),
        ("@.fgpu.sym_shutdown", "slime_gpu_inproc_shutdown"),
        ("@.fgpu.sym_math_mode", "slime_gpu_inproc_math_mode"),
        ("@.fgpu.sym_alloc", "slime_gpu_inproc_alloc"),
        ("@.fgpu.sym_write", "slime_gpu_inproc_write"),
        ("@.fgpu.sym_read", "slime_gpu_inproc_read"),
        ("@.fgpu.sym_compile", "slime_gpu_inproc_compile"),
        ("@.fgpu.sym_dispatch", "slime_gpu_inproc_dispatch"),
        ("@.fgpu.s0", "0"),
        ("@.fgpu.soff", "off"),
        ("@.fgpu.sfalse", "false"),
        ("@.fgpu.s1", "1"),
        ("@.fgpu.sforce", "force"),
        ("@.fgpu.son", "on"),
        ("@.fgpu.strue", "true"),
        ("@.fgpu.rmode", "r"),
        ("@.fgpu.okpfx", "OK "),
        ("@.fgpu.cmd_probe", "PROBE\n"),
        ("@.fgpu.cmd_safe", "MATH_MODE safe\n"),
        ("@.fgpu.cmd_compile", "COMPILE 1 %u 1 1 %u %u\n"),
        ("@.fgpu.cmd_alloc", "ALLOC %u %llu %u\n"),
        ("@.fgpu.cmd_write", "WRITE %u 0 %llu\n"),
        ("@.fgpu.cmd_disp_hdr", "DISPATCH 0 0 0 1 %u 1 1 %u 0 0"),
        ("@.fgpu.cmd_disp_bind", " %u:0"),
        ("@.fgpu.nl", "\n"),
        ("@.fgpu.cmd_read", "READ %u 0 %llu\n"),
        ("@.fgpu.cmd_quit", "QUIT\n"),
        ("@.fgpu.fmt_trace", "[slime-forks-gpu] backend=metal entry=%s count=%u\n"),
        ("@.fgpu.fmt_trace_inproc", "[slime-forks-gpu] backend=metal-inproc entry=%s count=%u\n"),
        ("@.fgpu.fmt_err", "[slime-forks-gpu] error: %s\n"),
        ("@.fgpu.err_path", "SLIME_FORKS_GPU=1 requires libslime_gpu_metal or executable SLIME_GPU_METAL"),
        ("@.fgpu.err_inproc", "in-process libslime_gpu_metal execution failed"),
        ("@.fgpu.err_nonmetal", "SLIME_GPU_VULKAN/SLIME_GPU_D3D12 runtime detected, but ForkGpuKernel embeds MSL only (SPIR-V/HLSL payload required)"),
        ("@.fgpu.err_args", "invalid fork GPU dispatch arguments"),
        ("@.fgpu.err_spawn", "failed spawning slime_gpu_metal"),
        ("@.fgpu.err_rpc", "slime_gpu_metal RPC failed"),
        ("@.fgpu.err_read", "short readback from slime_gpu_metal"),
    ] {
        emit_cstr(out, name, val);
    }

    out.push_str(
        r#"
define internal i32 @__slime_fgpu_mode() nounwind #0 {
entry:
  %v = call ptr @getenv(ptr @.fgpu.env_mode)
  %n = icmp eq ptr %v, null
  br i1 %n, label %auto, label %chk_off
chk_off:
  %c0 = call i32 @strcmp(ptr %v, ptr @.fgpu.s0)
  %m0 = icmp eq i32 %c0, 0
  %coff = call i32 @strcmp(ptr %v, ptr @.fgpu.soff)
  %moff = icmp eq i32 %coff, 0
  %cfalse = call i32 @strcmp(ptr %v, ptr @.fgpu.sfalse)
  %mfalse = icmp eq i32 %cfalse, 0
  %o1 = or i1 %m0, %moff
  %is_off = or i1 %o1, %mfalse
  br i1 %is_off, label %off, label %chk_force
chk_force:
  %c1 = call i32 @strcmp(ptr %v, ptr @.fgpu.s1)
  %m1 = icmp eq i32 %c1, 0
  %cfrc = call i32 @strcmp(ptr %v, ptr @.fgpu.sforce)
  %mfrc = icmp eq i32 %cfrc, 0
  %con = call i32 @strcmp(ptr %v, ptr @.fgpu.son)
  %mon = icmp eq i32 %con, 0
  %ctrue = call i32 @strcmp(ptr %v, ptr @.fgpu.strue)
  %mtrue = icmp eq i32 %ctrue, 0
  %f1 = or i1 %m1, %mfrc
  %f2 = or i1 %mon, %mtrue
  %is_force = or i1 %f1, %f2
  br i1 %is_force, label %force, label %auto
off:
  ret i32 0
auto:
  ret i32 1
force:
  ret i32 2
}

define internal i64 @__slime_fgpu_min_len() nounwind #0 {
entry:
  %endp = alloca ptr, align 8
  %v = call ptr @getenv(ptr @.fgpu.env_min)
  %n = icmp eq ptr %v, null
  br i1 %n, label %def, label %chk_digit
chk_digit:
  %c0 = load i8, ptr %v, align 1
  %ge0 = icmp uge i8 %c0, 48
  %le9 = icmp ule i8 %c0, 57
  %dig = and i1 %ge0, %le9
  br i1 %dig, label %parse, label %def
parse:
  store ptr null, ptr %endp, align 8
  %val = call i64 @strtoull(ptr %v, ptr %endp, i32 10)
  %ep = load ptr, ptr %endp, align 8
  %empty = icmp eq ptr %ep, %v
  br i1 %empty, label %def, label %chk_nul
chk_nul:
  %ch = load i8, ptr %ep, align 1
  %ok = icmp eq i8 %ch, 0
  br i1 %ok, label %got, label %def
got:
  ret i64 %val
def:
  ret i64 1024
}

define internal i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %buf, i32 %cap) nounwind #0 {
entry:
  %r = call ptr @fgets(ptr %buf, i32 %cap, ptr %rf)
  %eof = icmp eq ptr %r, null
  br i1 %eof, label %bad, label %drain_chk
drain_chk:
  %c = call i32 @strncmp(ptr %buf, ptr @.fgpu.okpfx, i64 3)
  %ok = icmp eq i32 %c, 0
  br label %find_nl
find_nl:
  %idx = phi i64 [ 0, %drain_chk ], [ %nidx, %chk_nul ]
  %cap64 = zext i32 %cap to i64
  %at_end = icmp uge i64 %idx, %cap64
  br i1 %at_end, label %drain_more, label %find_nl_step
find_nl_step:
  %p = getelementptr i8, ptr %buf, i64 %idx
  %ch = load i8, ptr %p, align 1
  %is_nl = icmp eq i8 %ch, 10
  br i1 %is_nl, label %done, label %chk_nul
chk_nul:
  %is_nul = icmp eq i8 %ch, 0
  %nidx = add i64 %idx, 1
  br i1 %is_nul, label %drain_more, label %find_nl
drain_more:
  %gc = call i32 @fgetc(ptr %rf)
  %g_eof = icmp eq i32 %gc, -1
  %g_nl = icmp eq i32 %gc, 10
  %g_done = or i1 %g_eof, %g_nl
  br i1 %g_done, label %done, label %drain_more
done:
  ret i1 %ok
bad:
  ret i1 false
}

define internal i1 @__slime_fgpu_send_all(i32 %wfd, ptr %buf, i64 %len) nounwind #0 {
entry:
  br label %loop
loop:
  %off = phi i64 [ 0, %entry ], [ %noff, %step ]
  %done = icmp uge i64 %off, %len
  br i1 %done, label %ok, label %step
step:
  %rem = sub i64 %len, %off
  %p = getelementptr i8, ptr %buf, i64 %off
"#,
    );
    let _ = writeln!(out, "  %s = call i64 @send(i32 %wfd, ptr %p, i64 %rem, i32 {send_flags})");
    out.push_str(
        r#"  %bad = icmp sle i64 %s, 0
  %noff = add i64 %off, %s
  br i1 %bad, label %fail, label %loop
ok:
  ret i1 true
fail:
  ret i1 false
}

define internal i1 @__slime_fgpu_send_fmt(i32 %wfd, ptr %buf, i32 %n) nounwind #0 {
entry:
  %neg = icmp slt i32 %n, 0
  %ov = icmp sge i32 %n, 512
  %bad = or i1 %neg, %ov
  br i1 %bad, label %fail, label %go
go:
  %n64 = zext i32 %n to i64
  %ok = call i1 @__slime_fgpu_send_all(i32 %wfd, ptr %buf, i64 %n64)
  ret i1 %ok
fail:
  ret i1 false
}

define internal i1 @__slime_fgpu_upload_rep(i32 %wfd, ptr %rf, ptr %line, i32 %bid, ptr %elem, i32 %elem_sz, i64 %count) nounwind #0 {
entry:
  %esz = zext i32 %elem_sz to i64
  %z = icmp eq i64 %esz, 0
  br i1 %z, label %fail, label %chk_ov
chk_ov:
  %maxc = udiv i64 -1, %esz
  %ov = icmp ugt i64 %count, %maxc
  br i1 %ov, label %fail, label %do_alloc
do_alloc:
  %tot = mul i64 %esz, %count
  %an = call i32 (ptr, i64, ptr, ...) @snprintf(ptr %line, i64 512, ptr @.fgpu.cmd_alloc, i32 %bid, i64 %tot, i32 "#,
    );
    let _ = writeln!(out, "{USAGE_STORAGE_RW})");
    out.push_str(
        r#"  %asok = call i1 @__slime_fgpu_send_fmt(i32 %wfd, ptr %line, i32 %an)
  br i1 %asok, label %wait_alloc, label %fail
wait_alloc:
  %aok = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %aok, label %alloc_buf, label %fail
alloc_buf:
  %buf = call ptr @malloc(i64 %tot)
  %bn = icmp eq ptr %buf, null
  br i1 %bn, label %fail, label %rep_init
rep_init:
  br label %rep_loop
rep_loop:
  %i = phi i64 [ 0, %rep_init ], [ %ni, %rep_next ]
  %done = icmp uge i64 %i, %count
  br i1 %done, label %send, label %copy_init
copy_init:
  %off = mul i64 %i, %esz
  %dst = getelementptr i8, ptr %buf, i64 %off
  br label %copy_loop
copy_loop:
  %j = phi i64 [ 0, %copy_init ], [ %nj, %copy_body ]
  %cdone = icmp uge i64 %j, %esz
  br i1 %cdone, label %rep_next, label %copy_body
copy_body:
  %sp = getelementptr i8, ptr %elem, i64 %j
  %dp = getelementptr i8, ptr %dst, i64 %j
  %b = load i8, ptr %sp, align 1
  store i8 %b, ptr %dp, align 1
  %nj = add i64 %j, 1
  br label %copy_loop
rep_next:
  %ni = add i64 %i, 1
  br label %rep_loop
send:
  %wn = call i32 (ptr, i64, ptr, ...) @snprintf(ptr %line, i64 512, ptr @.fgpu.cmd_write, i32 %bid, i64 %tot)
  %wsok = call i1 @__slime_fgpu_send_fmt(i32 %wfd, ptr %line, i32 %wn)
  br i1 %wsok, label %send_body, label %free_fail
free_fail:
  call void @free(ptr %buf)
  ret i1 false
send_body:
  %wrok = call i1 @__slime_fgpu_send_all(i32 %wfd, ptr %buf, i64 %tot)
  call void @free(ptr %buf)
  br i1 %wrok, label %wait_ok, label %fail
wait_ok:
  %wok = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  ret i1 %wok
fail:
  ret i1 false
}

define internal i1 @__slime_fgpu_upload_ord(i32 %wfd, ptr %rf, ptr %line, i32 %bid, i64 %count) nounwind #0 {
entry:
  %ov = icmp ugt i64 %count, 2305843009213693951
  br i1 %ov, label %fail, label %do_alloc
do_alloc:
  %tot = mul i64 %count, 8
  %an = call i32 (ptr, i64, ptr, ...) @snprintf(ptr %line, i64 512, ptr @.fgpu.cmd_alloc, i32 %bid, i64 %tot, i32 "#,
    );
    let _ = writeln!(out, "{USAGE_STORAGE_RW})");
    out.push_str(
        r#"  %asok = call i1 @__slime_fgpu_send_fmt(i32 %wfd, ptr %line, i32 %an)
  br i1 %asok, label %wait_alloc, label %fail
wait_alloc:
  %aok = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %aok, label %alloc_buf, label %fail
alloc_buf:
  %buf = call ptr @malloc(i64 %tot)
  %bn = icmp eq ptr %buf, null
  br i1 %bn, label %fail, label %loop
loop:
  %i = phi i64 [ 0, %alloc_buf ], [ %ni, %body ]
  %done = icmp uge i64 %i, %count
  br i1 %done, label %send, label %body
body:
  %off = mul i64 %i, 8
  %dp = getelementptr i8, ptr %buf, i64 %off
  store i64 %i, ptr %dp, align 1
  %ni = add i64 %i, 1
  br label %loop
send:
  %wn = call i32 (ptr, i64, ptr, ...) @snprintf(ptr %line, i64 512, ptr @.fgpu.cmd_write, i32 %bid, i64 %tot)
  %wsok = call i1 @__slime_fgpu_send_fmt(i32 %wfd, ptr %line, i32 %wn)
  br i1 %wsok, label %send_body, label %free_fail
free_fail:
  call void @free(ptr %buf)
  ret i1 false
send_body:
  %wrok = call i1 @__slime_fgpu_send_all(i32 %wfd, ptr %buf, i64 %tot)
  call void @free(ptr %buf)
  br i1 %wrok, label %wait_ok, label %fail
wait_ok:
  %wok = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  ret i1 %wok
fail:
  ret i1 false
}

define internal i32 @__slime_fgpu_fail(i32 %mode, ptr %msg) nounwind #0 {
entry:
  %is_force = icmp eq i32 %mode, 2
  br i1 %is_force, label %err, label %fb
err:
  %d = call i32 (i32, ptr, ...) @dprintf(i32 2, ptr @.fgpu.fmt_err, ptr %msg)
  ret i32 2
fb:
  ret i32 0
}

define internal i1 @__slime_fgpu_is_reg_file(ptr %path, ptr %st_buf) nounwind #0 {
entry:
  %pn = icmp eq ptr %path, null
  br i1 %pn, label %no, label %do_stat
do_stat:
  %src = call i32 @stat(ptr %path, ptr %st_buf)
  %sbad = icmp ne i32 %src, 0
  br i1 %sbad, label %no, label %chk_mode
chk_mode:
"#,
    );
    let _ = writeln!(out, "  %sm_p = getelementptr i8, ptr %st_buf, i64 {st_mode_off}");
    let _ = writeln!(out, "  %sm_raw = load {st_mode_ty}, ptr %sm_p, align 1");
    let helper_sm = if st_mode_ty == "i32" {
        "%sm_raw"
    } else {
        let _ = writeln!(out, "  %sm_u32 = zext {st_mode_ty} %sm_raw to i32");
        "%sm_u32"
    };
    let _ = writeln!(out, "  %sm_fmt = and i32 {helper_sm}, 61440");
    out.push_str(
        r#"  %is_reg = icmp eq i32 %sm_fmt, 32768
  ret i1 %is_reg
no:
  ret i1 false
}

define internal void @__slime_fgpu_copy_bytes(ptr %dst, ptr %src, i64 %n) nounwind #0 {
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %ni, %body ]
  %done = icmp uge i64 %i, %n
  br i1 %done, label %exit, label %body
body:
  %sp = getelementptr i8, ptr %src, i64 %i
  %dp = getelementptr i8, ptr %dst, i64 %i
  %b = load i8, ptr %sp, align 1
  store i8 %b, ptr %dp, align 1
  %ni = add i64 %i, 1
  br label %loop
exit:
  ret void
}

define internal i1 @__slime_fgpu_has_nonmetal_rt(ptr %st_buf) nounwind #0 {
entry:
  %vl = call ptr @getenv(ptr @.fgpu.env_vulkan_lib)
  %vl_ok = call i1 @__slime_fgpu_is_reg_file(ptr %vl, ptr %st_buf)
  br i1 %vl_ok, label %yes, label %chk_v
chk_v:
  %v = call ptr @getenv(ptr @.fgpu.env_vulkan)
  %v_ok = call i1 @__slime_fgpu_is_reg_file(ptr %v, ptr %st_buf)
  br i1 %v_ok, label %yes, label %chk_dl
chk_dl:
  %dl = call ptr @getenv(ptr @.fgpu.env_d3d12_lib)
  %dl_ok = call i1 @__slime_fgpu_is_reg_file(ptr %dl, ptr %st_buf)
  br i1 %dl_ok, label %yes, label %chk_d
chk_d:
  %d = call ptr @getenv(ptr @.fgpu.env_d3d12)
  %d_ok = call i1 @__slime_fgpu_is_reg_file(ptr %d, ptr %st_buf)
  ret i1 %d_ok
yes:
  ret i1 true
}

define internal i1 @__slime_fgpu_inproc_upload_rep(
  ptr %fn_alloc, ptr %fn_write, ptr %err_buf, i32 %bid, ptr %elem, i32 %elem_sz, i64 %count
) nounwind #0 {
entry:
  %esz = zext i32 %elem_sz to i64
  %z = icmp eq i64 %esz, 0
  br i1 %z, label %fail, label %chk_ov
chk_ov:
  %maxc = udiv i64 -1, %esz
  %ov = icmp ugt i64 %count, %maxc
  br i1 %ov, label %fail, label %do_alloc
do_alloc:
  %tot = mul i64 %esz, %count
  %arc = call i32 %fn_alloc(i32 %bid, i64 %tot, i32 "#,
    );
    let _ = writeln!(out, "{USAGE_STORAGE_RW}, ptr %err_buf, i64 512)");
    out.push_str(
        r#"  %abad = icmp ne i32 %arc, 0
  br i1 %abad, label %fail, label %alloc_buf
alloc_buf:
  %buf = call ptr @malloc(i64 %tot)
  %bn = icmp eq ptr %buf, null
  br i1 %bn, label %fail, label %rep_loop
rep_loop:
  %i = phi i64 [ 0, %alloc_buf ], [ %ni, %rep_next ]
  %done = icmp uge i64 %i, %count
  br i1 %done, label %do_write, label %copy_elem
copy_elem:
  %off = mul i64 %i, %esz
  %dst = getelementptr i8, ptr %buf, i64 %off
  call void @__slime_fgpu_copy_bytes(ptr %dst, ptr %elem, i64 %esz)
  br label %rep_next
rep_next:
  %ni = add i64 %i, 1
  br label %rep_loop
do_write:
  %wrc = call i32 %fn_write(i32 %bid, i64 0, ptr %buf, i64 %tot, ptr %err_buf, i64 512)
  call void @free(ptr %buf)
  %wok = icmp eq i32 %wrc, 0
  ret i1 %wok
fail:
  ret i1 false
}

define internal i1 @__slime_fgpu_inproc_upload_ord(
  ptr %fn_alloc, ptr %fn_write, ptr %err_buf, i32 %bid, i64 %count
) nounwind #0 {
entry:
  %ov = icmp ugt i64 %count, 2305843009213693951
  br i1 %ov, label %fail, label %do_alloc
do_alloc:
  %tot = mul i64 %count, 8
  %arc = call i32 %fn_alloc(i32 %bid, i64 %tot, i32 "#,
    );
    let _ = writeln!(out, "{USAGE_STORAGE_RW}, ptr %err_buf, i64 512)");
    out.push_str(
        r#"  %abad = icmp ne i32 %arc, 0
  br i1 %abad, label %fail, label %alloc_buf
alloc_buf:
  %buf = call ptr @malloc(i64 %tot)
  %bn = icmp eq ptr %buf, null
  br i1 %bn, label %fail, label %loop
loop:
  %i = phi i64 [ 0, %alloc_buf ], [ %ni, %body ]
  %done = icmp uge i64 %i, %count
  br i1 %done, label %do_write, label %body
body:
  %off = mul i64 %i, 8
  %dp = getelementptr i8, ptr %buf, i64 %off
  store i64 %i, ptr %dp, align 1
  %ni = add i64 %i, 1
  br label %loop
do_write:
  %wrc = call i32 %fn_write(i32 %bid, i64 0, ptr %buf, i64 %tot, ptr %err_buf, i64 512)
  call void @free(ptr %buf)
  %wok = icmp eq i32 %wrc, 0
  ret i1 %wok
fail:
  ret i1 false
}

; Returns 0 = unavailable/cannot load (caller may fall back to RPC), 1 = succeeded, 2 = post-init error.
define internal i32 @__slime_fgpu_try_inproc(
  ptr %lib_path,
  i64 %len,
  ptr %k_entry, i32 %k_entry_len,
  ptr %k_msl, i32 %k_msl_len,
  i32 %wg,
  ptr %world_ptr, i32 %world_sz,
  ptr %cap_ptrs, ptr %cap_szs, i32 %ncaps,
  ptr %out_ptr, i64 %out_slice_len, i32 %out_sz
) nounwind #0 {
entry:
  %probe = alloca [4096 x i8], align 1
  %err = alloca [512 x i8], align 1
  %cnt_buf = alloca [16 x i8], align 4
  %buf_ids = alloca [30 x i32], align 4
  %buf_offs = alloca [30 x i64], align 8
  %disp = alloca { i32, i32, i32, i32, i32, i32, i32, i32, i64, i64, i64, ptr, ptr, ptr, ptr }, align 8
  %fence = alloca i64, align 8
  %gpu_ns = alloca i64, align 8
  %over_caps = icmp ugt i32 %ncaps, 26
  %over_u32 = icmp ugt i64 %len, 4294967295
  %wg0 = icmp eq i32 %wg, 0
  %onull = icmp eq ptr %out_ptr, null
  %oshort = icmp ult i64 %out_slice_len, %len
  %osz0 = icmp eq i32 %out_sz, 0
  %b0 = or i1 %over_caps, %over_u32
  %b1 = or i1 %b0, %wg0
  %b2 = or i1 %b1, %onull
  %b3 = or i1 %b2, %oshort
  %b4 = or i1 %b3, %osz0
  br i1 %b4, label %unavail, label %do_open
do_open:
  %hdl = call ptr @dlopen(ptr %lib_path, i32 2)
  %hnull = icmp eq ptr %hdl, null
  br i1 %hnull, label %unavail, label %resolve
resolve:
  %f_init = call ptr @dlsym(ptr %hdl, ptr @.fgpu.sym_init)
  %f_shut = call ptr @dlsym(ptr %hdl, ptr @.fgpu.sym_shutdown)
  %f_math = call ptr @dlsym(ptr %hdl, ptr @.fgpu.sym_math_mode)
  %f_alloc = call ptr @dlsym(ptr %hdl, ptr @.fgpu.sym_alloc)
  %f_write = call ptr @dlsym(ptr %hdl, ptr @.fgpu.sym_write)
  %f_read = call ptr @dlsym(ptr %hdl, ptr @.fgpu.sym_read)
  %f_comp = call ptr @dlsym(ptr %hdl, ptr @.fgpu.sym_compile)
  %f_disp = call ptr @dlsym(ptr %hdl, ptr @.fgpu.sym_dispatch)
  %n0 = icmp eq ptr %f_init, null
  %n1 = icmp eq ptr %f_shut, null
  %n2 = icmp eq ptr %f_math, null
  %n3 = icmp eq ptr %f_alloc, null
  %n4 = icmp eq ptr %f_write, null
  %n5 = icmp eq ptr %f_read, null
  %n6 = icmp eq ptr %f_comp, null
  %n7 = icmp eq ptr %f_disp, null
  %m0 = or i1 %n0, %n1
  %m1 = or i1 %n2, %n3
  %m2 = or i1 %n4, %n5
  %m3 = or i1 %n6, %n7
  %m4 = or i1 %m0, %m1
  %m5 = or i1 %m2, %m3
  %miss = or i1 %m4, %m5
  br i1 %miss, label %close_unavail, label %do_init
do_init:
  %irc = call i32 %f_init(ptr %probe, i64 4096, ptr %err, i64 512)
  %ibad = icmp ne i32 %irc, 0
  br i1 %ibad, label %close_unavail, label %do_math
do_math:
  %mrc = call i32 %f_math(ptr @.fgpu.mode_safe, ptr %err, i64 512)
  %mbad = icmp ne i32 %mrc, 0
  br i1 %mbad, label %fail_shut, label %do_comp
do_comp:
  %crc = call i32 %f_comp(i32 1, i32 %wg, i32 1, i32 1, ptr %k_entry, ptr %k_msl, i32 %k_msl_len, ptr %err, i64 512)
  %cbad = icmp ne i32 %crc, 0
  br i1 %cbad, label %fail_shut, label %up_world
up_world:
  %ok_w = call i1 @__slime_fgpu_inproc_upload_rep(ptr %f_alloc, ptr %f_write, ptr %err, i32 1, ptr %world_ptr, i32 %world_sz, i64 %len)
  br i1 %ok_w, label %up_ord, label %fail_shut
up_ord:
  %ok_o = call i1 @__slime_fgpu_inproc_upload_ord(ptr %f_alloc, ptr %f_write, ptr %err, i32 2, i64 %len)
  br i1 %ok_o, label %up_caps_init, label %fail_shut
up_caps_init:
  br label %up_caps_loop
up_caps_loop:
  %ci = phi i32 [ 0, %up_caps_init ], [ %nci, %up_caps_next ]
  %cdone = icmp uge i32 %ci, %ncaps
  br i1 %cdone, label %up_out, label %up_caps_body
up_caps_body:
  %ci64 = zext i32 %ci to i64
  %cpp = getelementptr ptr, ptr %cap_ptrs, i64 %ci64
  %cptr = load ptr, ptr %cpp, align 8
  %csp = getelementptr i32, ptr %cap_szs, i64 %ci64
  %csz = load i32, ptr %csp, align 4
  %cbid = add i32 %ci, 3
  %ok_cap = call i1 @__slime_fgpu_inproc_upload_rep(ptr %f_alloc, ptr %f_write, ptr %err, i32 %cbid, ptr %cptr, i32 %csz, i64 %len)
  br i1 %ok_cap, label %up_caps_next, label %fail_shut
up_caps_next:
  %nci = add i32 %ci, 1
  br label %up_caps_loop
up_out:
  %out_id = add i32 %ncaps, 3
  %osz64 = zext i32 %out_sz to i64
  %max_out = udiv i64 -1, %osz64
  %out_ov = icmp ugt i64 %len, %max_out
  br i1 %out_ov, label %fail_shut, label %up_out_alloc
up_out_alloc:
  %out_tot = mul i64 %len, %osz64
  %oarc = call i32 %f_alloc(i32 %out_id, i64 %out_tot, i32 "#,
    );
    let _ = writeln!(out, "{USAGE_STORAGE_RW}, ptr %err, i64 512)");
    out.push_str(
        r#"  %oabad = icmp ne i32 %oarc, 0
  br i1 %oabad, label %fail_shut, label %up_cnt
up_cnt:
  %cnt_id = add i32 %out_id, 1
  %carc = call i32 %f_alloc(i32 %cnt_id, i64 16, i32 "#,
    );
    let _ = writeln!(out, "{USAGE_UNIFORM_DST}, ptr %err, i64 512)");
    out.push_str(
        r#"  %cabad = icmp ne i32 %carc, 0
  br i1 %cabad, label %fail_shut, label %up_cnt_w
up_cnt_w:
  store i64 0, ptr %cnt_buf, align 4
  %cnt_hi = getelementptr i8, ptr %cnt_buf, i64 8
  store i64 0, ptr %cnt_hi, align 4
  %cnt32 = trunc i64 %len to i32
  store i32 %cnt32, ptr %cnt_buf, align 4
  %cwrc = call i32 %f_write(i32 %cnt_id, i64 0, ptr %cnt_buf, i64 16, ptr %err, i64 512)
  %cwbad = icmp ne i32 %cwrc, 0
  br i1 %cwbad, label %fail_shut, label %bind_init
bind_init:
  %nbinds = add i32 %cnt_id, 0
  br label %bind_loop
bind_loop:
  %bi = phi i32 [ 0, %bind_init ], [ %nbi, %bind_body ]
  %bdone = icmp uge i32 %bi, %nbinds
  br i1 %bdone, label %do_disp, label %bind_body
bind_body:
  %bi64 = zext i32 %bi to i64
  %bid_val = add i32 %bi, 1
  %idp = getelementptr i32, ptr %buf_ids, i64 %bi64
  store i32 %bid_val, ptr %idp, align 4
  %ofp = getelementptr i64, ptr %buf_offs, i64 %bi64
  store i64 0, ptr %ofp, align 8
  %nbi = add i32 %bi, 1
  br label %bind_loop
do_disp:
  %wgm1 = sub i32 %wg, 1
  %cnt_up = add i32 %cnt32, %wgm1
  %gx32 = udiv i32 %cnt_up, %wg
  %gx64 = zext i32 %gx32 to i64
  %d0 = insertvalue { i32, i32, i32, i32, i32, i32, i32, i32, i64, i64, i64, ptr, ptr, ptr, ptr } zeroinitializer, i32 1, 3
  %d1 = insertvalue { i32, i32, i32, i32, i32, i32, i32, i32, i64, i64, i64, ptr, ptr, ptr, ptr } %d0, i32 %nbinds, 4
  %d2 = insertvalue { i32, i32, i32, i32, i32, i32, i32, i32, i64, i64, i64, ptr, ptr, ptr, ptr } %d1, i64 %gx64, 8
  %d3 = insertvalue { i32, i32, i32, i32, i32, i32, i32, i32, i64, i64, i64, ptr, ptr, ptr, ptr } %d2, i64 1, 9
  %d4 = insertvalue { i32, i32, i32, i32, i32, i32, i32, i32, i64, i64, i64, ptr, ptr, ptr, ptr } %d3, i64 1, 10
  %d5 = insertvalue { i32, i32, i32, i32, i32, i32, i32, i32, i64, i64, i64, ptr, ptr, ptr, ptr } %d4, ptr %buf_ids, 11
  %d6 = insertvalue { i32, i32, i32, i32, i32, i32, i32, i32, i64, i64, i64, ptr, ptr, ptr, ptr } %d5, ptr %buf_offs, 13
  store { i32, i32, i32, i32, i32, i32, i32, i32, i64, i64, i64, ptr, ptr, ptr, ptr } %d6, ptr %disp, align 8
  store i64 0, ptr %fence, align 8
  store i64 0, ptr %gpu_ns, align 8
  %drc = call i32 %f_disp(ptr %disp, ptr %fence, ptr %gpu_ns, ptr %err, i64 512)
  %dbad = icmp ne i32 %drc, 0
  br i1 %dbad, label %fail_shut, label %do_read
do_read:
  %rrc = call i32 %f_read(i32 %out_id, i64 0, ptr %out_ptr, i64 %out_tot, ptr %err, i64 512)
  %rbad = icmp ne i32 %rrc, 0
  br i1 %rbad, label %fail_shut, label %ok_shut
ok_shut:
  call void %f_shut()
  %dc_ok = call i32 @dlclose(ptr %hdl)
  %tr = call ptr @getenv(ptr @.fgpu.env_trace)
  %trn = icmp eq ptr %tr, null
  br i1 %trn, label %ret_ok, label %chk_tr
chk_tr:
  %tc = call i32 @strcmp(ptr %tr, ptr @.fgpu.s1)
  %tis1 = icmp eq i32 %tc, 0
  br i1 %tis1, label %do_tr, label %ret_ok
do_tr:
  %td = call i32 (i32, ptr, ...) @dprintf(i32 2, ptr @.fgpu.fmt_trace_inproc, ptr %k_entry, i32 %cnt32)
  br label %ret_ok
ret_ok:
  ret i32 1
fail_shut:
  call void %f_shut()
  %dc_f = call i32 @dlclose(ptr %hdl)
  ret i32 2
close_unavail:
  %dc_u = call i32 @dlclose(ptr %hdl)
  br label %unavail
unavail:
  ret i32 0
}

; Returns 0 = CPU fallback, 1 = GPU executed into out_ptr, 2 = forced-mode error.
define internal i32 @__slime_fgpu_run(
  i64 %len,
  ptr %k_entry, i32 %k_entry_len,
  ptr %k_msl, i32 %k_msl_len,
  i32 %wg,
  ptr %world_ptr, i32 %world_sz,
  ptr %cap_ptrs, ptr %cap_szs, i32 %ncaps,
  ptr %out_ptr, i64 %out_slice_len, i32 %out_sz
) nounwind #0 {
entry:
  %st_buf = alloca [256 x i8], align 8
  %adj_buf = alloca [4096 x i8], align 1
  %sv = alloca [2 x i32], align 4
  %one = alloca i32, align 4
  %wst = alloca i32, align 4
  %line = alloca [512 x i8], align 1
  %cnt_buf = alloca [16 x i8], align 4
  %mode = call i32 @__slime_fgpu_mode()
  %off = icmp eq i32 %mode, 0
  %zlen = icmp eq i64 %len, 0
  %skip0 = or i1 %off, %zlen
  br i1 %skip0, label %ret_cpu, label %chk_auto
chk_auto:
  %is_auto = icmp eq i32 %mode, 1
  br i1 %is_auto, label %chk_min, label %chk_metal_lib
chk_min:
  %mlen = call i64 @__slime_fgpu_min_len()
  %too_small = icmp ult i64 %len, %mlen
  br i1 %too_small, label %ret_cpu, label %chk_metal_lib
chk_metal_lib:
  %mlib = call ptr @getenv(ptr @.fgpu.env_metal_lib)
  %mlib_reg = call i1 @__slime_fgpu_is_reg_file(ptr %mlib, ptr %st_buf)
  br i1 %mlib_reg, label %try_explicit_lib, label %chk_adj_lib
try_explicit_lib:
  %erc = call i32 @__slime_fgpu_try_inproc(ptr %mlib, i64 %len, ptr %k_entry, i32 %k_entry_len, ptr %k_msl, i32 %k_msl_len, i32 %wg, ptr %world_ptr, i32 %world_sz, ptr %cap_ptrs, ptr %cap_szs, i32 %ncaps, ptr %out_ptr, i64 %out_slice_len, i32 %out_sz)
  %eok = icmp eq i32 %erc, 1
  br i1 %eok, label %ret_inproc, label %chk_explicit_err
chk_explicit_err:
  %e2 = icmp eq i32 %erc, 2
  br i1 %e2, label %bad_inproc, label %chk_adj_lib
chk_adj_lib:
  %rt = call ptr @getenv(ptr @.fgpu.env_metal)
  %rtn = icmp eq ptr %rt, null
  br i1 %rtn, label %chk_nonmetal, label %derive_adj
derive_adj:
  %slash = call ptr @strrchr(ptr %rt, i32 47)
  %no_slash = icmp eq ptr %slash, null
  br i1 %no_slash, label %chk_reg, label %build_adj
build_adj:
  %rt_i = ptrtoint ptr %rt to i64
  %sl_i = ptrtoint ptr %slash to i64
  %dir_len0 = sub i64 %sl_i, %rt_i
  %dir_len = add i64 %dir_len0, 1
  %lname_len = call i64 @strlen(ptr @.fgpu.metal_lib_name)
  %adj_need = add i64 %dir_len, %lname_len
  %adj_ok = icmp ult i64 %adj_need, 4096
  br i1 %adj_ok, label %copy_adj, label %chk_reg
copy_adj:
  call void @__slime_fgpu_copy_bytes(ptr %adj_buf, ptr %rt, i64 %dir_len)
  %adj_tail = getelementptr i8, ptr %adj_buf, i64 %dir_len
  %lname_z = add i64 %lname_len, 1
  call void @__slime_fgpu_copy_bytes(ptr %adj_tail, ptr @.fgpu.metal_lib_name, i64 %lname_z)
  %adj_reg = call i1 @__slime_fgpu_is_reg_file(ptr %adj_buf, ptr %st_buf)
  br i1 %adj_reg, label %try_adj_lib, label %chk_reg
try_adj_lib:
  %arc = call i32 @__slime_fgpu_try_inproc(ptr %adj_buf, i64 %len, ptr %k_entry, i32 %k_entry_len, ptr %k_msl, i32 %k_msl_len, i32 %wg, ptr %world_ptr, i32 %world_sz, ptr %cap_ptrs, ptr %cap_szs, i32 %ncaps, ptr %out_ptr, i64 %out_slice_len, i32 %out_sz)
  %aok = icmp eq i32 %arc, 1
  br i1 %aok, label %ret_inproc, label %chk_adj_err
chk_adj_err:
  %a2 = icmp eq i32 %arc, 2
  br i1 %a2, label %bad_inproc, label %chk_reg
ret_inproc:
  ret i32 1
bad_inproc:
  %r_ip = call i32 @__slime_fgpu_fail(i32 %mode, ptr @.fgpu.err_inproc)
  ret i32 %r_ip
chk_nonmetal:
  %has_nm = call i1 @__slime_fgpu_has_nonmetal_rt(ptr %st_buf)
  br i1 %has_nm, label %bad_nonmetal, label %bad_path
bad_nonmetal:
  %r_nm = call i32 @__slime_fgpu_fail(i32 %mode, ptr @.fgpu.err_nonmetal)
  ret i32 %r_nm
chk_reg:
  %rt_reg = call i1 @__slime_fgpu_is_reg_file(ptr %rt, ptr %st_buf)
  br i1 %rt_reg, label %chk_exec, label %chk_nonmetal
chk_exec:
  %xrc = call i32 @access(ptr %rt, i32 1)
  %xbad = icmp ne i32 %xrc, 0
  br i1 %xbad, label %chk_nonmetal, label %chk_args
bad_path:
  %r_bp = call i32 @__slime_fgpu_fail(i32 %mode, ptr @.fgpu.err_path)
  ret i32 %r_bp
chk_args:
  %over_u32 = icmp ugt i64 %len, 4294967295
  %onull = icmp eq ptr %out_ptr, null
  %oshort = icmp ult i64 %out_slice_len, %len
  %osz0 = icmp eq i32 %out_sz, 0
  %b1 = or i1 %over_u32, %onull
  %b2 = or i1 %b1, %oshort
  %b3 = or i1 %b2, %osz0
  br i1 %b3, label %bad_args, label %spawn
bad_args:
  %r_ba = call i32 @__slime_fgpu_fail(i32 %mode, ptr @.fgpu.err_args)
  ret i32 %r_ba
spawn:
  %sp_rc = call i32 @socketpair(i32 1, i32 1, i32 0, ptr %sv)
  %sp_bad = icmp ne i32 %sp_rc, 0
  br i1 %sp_bad, label %bad_spawn, label %do_nosig
bad_spawn:
  %r_sp = call i32 @__slime_fgpu_fail(i32 %mode, ptr @.fgpu.err_spawn)
  ret i32 %r_sp
do_nosig:
  %s0 = load i32, ptr %sv, align 4
  %s1p = getelementptr i32, ptr %sv, i64 1
  %s1 = load i32, ptr %s1p, align 4
"#,
    );
    if is_apple {
        out.push_str(
            r#"  store i32 1, ptr %one, align 4
  %so_rc = call i32 @setsockopt(i32 %s0, i32 65535, i32 4130, ptr %one, i32 4)
  %so_bad = icmp ne i32 %so_rc, 0
  br i1 %so_bad, label %sock_fail, label %do_fork
sock_fail:
  %xs0 = call i32 @close(i32 %s0)
  %xs1 = call i32 @close(i32 %s1)
  br label %bad_spawn
"#,
        );
    } else {
        out.push_str("  br label %do_fork\n");
    }
    out.push_str(
        r#"do_fork:
  %pid = call i32 @fork()
  %fneg = icmp slt i32 %pid, 0
  br i1 %fneg, label %fork_fail, label %fork_ok
fork_fail:
  %xf0 = call i32 @close(i32 %s0)
  %xf1 = call i32 @close(i32 %s1)
  br label %bad_spawn
fork_ok:
  %is_child = icmp eq i32 %pid, 0
  br i1 %is_child, label %child, label %parent
child:
  %dd0 = call i32 @dup2(i32 %s1, i32 0)
  %dd1 = call i32 @dup2(i32 %s1, i32 1)
  %cc0 = call i32 @close(i32 %s0)
  %cc1 = call i32 @close(i32 %s1)
  %ex = call i32 (ptr, ptr, ...) @execl(ptr %rt, ptr %rt, ptr null)
  call void @_exit(i32 127)
  unreachable
parent:
  %pc1 = call i32 @close(i32 %s1)
  %rfd = call i32 @dup(i32 %s0)
  %rfd_bad = icmp slt i32 %rfd, 0
  br i1 %rfd_bad, label %dup_fail, label %do_fdopen
dup_fail:
  %xdf = call i32 @close(i32 %s0)
  %wp_df = call i32 @waitpid(i32 %pid, ptr %wst, i32 0)
  br label %bad_spawn
do_fdopen:
  %rf = call ptr @fdopen(i32 %rfd, ptr @.fgpu.rmode)
  %rfn = icmp eq ptr %rf, null
  br i1 %rfn, label %fdopen_fail, label %rpc_init
fdopen_fail:
  %cwraw = call i32 @close(i32 %s0)
  %crraw = call i32 @close(i32 %rfd)
  %wp0 = call i32 @waitpid(i32 %pid, ptr %wst, i32 0)
  br label %bad_spawn
rpc_init:
  %ps_ok = call i1 @__slime_fgpu_send_all(i32 %s0, ptr @.fgpu.cmd_probe, i64 6)
  br i1 %ps_ok, label %rpc_probe_ok, label %rpc_err
rpc_probe_ok:
  %ok_p = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %ok_p, label %rpc_safe, label %rpc_err
rpc_safe:
  %ss_ok = call i1 @__slime_fgpu_send_all(i32 %s0, ptr @.fgpu.cmd_safe, i64 15)
  br i1 %ss_ok, label %rpc_safe_ok, label %rpc_err
rpc_safe_ok:
  %ok_s = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %ok_s, label %rpc_compile, label %rpc_err
rpc_compile:
  %cn = call i32 (ptr, i64, ptr, ...) @snprintf(ptr %line, i64 512, ptr @.fgpu.cmd_compile, i32 %wg, i32 %k_entry_len, i32 %k_msl_len)
  %cs_ok = call i1 @__slime_fgpu_send_fmt(i32 %s0, ptr %line, i32 %cn)
  br i1 %cs_ok, label %rpc_compile_ent, label %rpc_err
rpc_compile_ent:
  %el64 = zext i32 %k_entry_len to i64
  %ml64 = zext i32 %k_msl_len to i64
  %we_ok = call i1 @__slime_fgpu_send_all(i32 %s0, ptr %k_entry, i64 %el64)
  br i1 %we_ok, label %rpc_compile_msl, label %rpc_err
rpc_compile_msl:
  %wm_ok = call i1 @__slime_fgpu_send_all(i32 %s0, ptr %k_msl, i64 %ml64)
  br i1 %wm_ok, label %rpc_compile_ok, label %rpc_err
rpc_compile_ok:
  %ok_c = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %ok_c, label %rpc_world, label %rpc_err
rpc_world:
  %ok_w = call i1 @__slime_fgpu_upload_rep(i32 %s0, ptr %rf, ptr %line, i32 1, ptr %world_ptr, i32 %world_sz, i64 %len)
  br i1 %ok_w, label %rpc_ord, label %rpc_err
rpc_ord:
  %ok_o = call i1 @__slime_fgpu_upload_ord(i32 %s0, ptr %rf, ptr %line, i32 2, i64 %len)
  br i1 %ok_o, label %rpc_caps_init, label %rpc_err
rpc_caps_init:
  br label %rpc_caps_loop
rpc_caps_loop:
  %ci = phi i32 [ 0, %rpc_caps_init ], [ %nci, %rpc_caps_next ]
  %cdone = icmp uge i32 %ci, %ncaps
  br i1 %cdone, label %rpc_out, label %rpc_caps_body
rpc_caps_body:
  %ci64 = zext i32 %ci to i64
  %cpp = getelementptr ptr, ptr %cap_ptrs, i64 %ci64
  %cptr = load ptr, ptr %cpp, align 8
  %csp = getelementptr i32, ptr %cap_szs, i64 %ci64
  %csz = load i32, ptr %csp, align 4
  %cbid = add i32 %ci, 3
  %ok_cap = call i1 @__slime_fgpu_upload_rep(i32 %s0, ptr %rf, ptr %line, i32 %cbid, ptr %cptr, i32 %csz, i64 %len)
  br i1 %ok_cap, label %rpc_caps_next, label %rpc_err
rpc_caps_next:
  %nci = add i32 %ci, 1
  br label %rpc_caps_loop
rpc_out:
  %out_id = add i32 %ncaps, 3
  %osz64 = zext i32 %out_sz to i64
  %max_out = udiv i64 -1, %osz64
  %out_ov = icmp ugt i64 %len, %max_out
  br i1 %out_ov, label %rpc_err, label %rpc_out_alloc
rpc_out_alloc:
  %out_tot = mul i64 %len, %osz64
  %oan = call i32 (ptr, i64, ptr, ...) @snprintf(ptr %line, i64 512, ptr @.fgpu.cmd_alloc, i32 %out_id, i64 %out_tot, i32 "#,
    );
    let _ = writeln!(out, "{USAGE_STORAGE_RW})");
    out.push_str(
        r#"  %oa_ok = call i1 @__slime_fgpu_send_fmt(i32 %s0, ptr %line, i32 %oan)
  br i1 %oa_ok, label %rpc_out_ok, label %rpc_err
rpc_out_ok:
  %ok_oa = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %ok_oa, label %rpc_cnt, label %rpc_err
rpc_cnt:
  %cnt_id = add i32 %out_id, 1
  %can = call i32 (ptr, i64, ptr, ...) @snprintf(ptr %line, i64 512, ptr @.fgpu.cmd_alloc, i32 %cnt_id, i64 16, i32 "#,
    );
    let _ = writeln!(out, "{USAGE_UNIFORM_DST})");
    out.push_str(
        r#"  %ca_ok = call i1 @__slime_fgpu_send_fmt(i32 %s0, ptr %line, i32 %can)
  br i1 %ca_ok, label %rpc_cnt_ok, label %rpc_err
rpc_cnt_ok:
  %ok_ca = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %ok_ca, label %rpc_cnt_write, label %rpc_err
rpc_cnt_write:
  store i64 0, ptr %cnt_buf, align 4
  %cnt_hi = getelementptr i8, ptr %cnt_buf, i64 8
  store i64 0, ptr %cnt_hi, align 4
  %cnt32 = trunc i64 %len to i32
  store i32 %cnt32, ptr %cnt_buf, align 4
  %cwn = call i32 (ptr, i64, ptr, ...) @snprintf(ptr %line, i64 512, ptr @.fgpu.cmd_write, i32 %cnt_id, i64 16)
  %cws_ok = call i1 @__slime_fgpu_send_fmt(i32 %s0, ptr %line, i32 %cwn)
  br i1 %cws_ok, label %rpc_cnt_body, label %rpc_err
rpc_cnt_body:
  %cw_ok = call i1 @__slime_fgpu_send_all(i32 %s0, ptr %cnt_buf, i64 16)
  br i1 %cw_ok, label %rpc_cnt_ack, label %rpc_err
rpc_cnt_ack:
  %ok_cw = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %ok_cw, label %rpc_disp, label %rpc_err
rpc_disp:
  %wgm1 = sub i32 %wg, 1
  %cnt_up = add i32 %cnt32, %wgm1
  %gx = udiv i32 %cnt_up, %wg
  %nbinds = add i32 %cnt_id, 0
  %dhn = call i32 (ptr, i64, ptr, ...) @snprintf(ptr %line, i64 512, ptr @.fgpu.cmd_disp_hdr, i32 %gx, i32 %nbinds)
  %dhs_ok = call i1 @__slime_fgpu_send_fmt(i32 %s0, ptr %line, i32 %dhn)
  br i1 %dhs_ok, label %bind_loop, label %rpc_err
bind_loop:
  %bi = phi i32 [ 1, %rpc_disp ], [ %nbi, %bind_sent ]
  %bdone = icmp ugt i32 %bi, %nbinds
  br i1 %bdone, label %disp_send, label %bind_body
bind_body:
  %bpn = call i32 (ptr, i64, ptr, ...) @snprintf(ptr %line, i64 512, ptr @.fgpu.cmd_disp_bind, i32 %bi)
  %bps_ok = call i1 @__slime_fgpu_send_fmt(i32 %s0, ptr %line, i32 %bpn)
  br i1 %bps_ok, label %bind_sent, label %rpc_err
bind_sent:
  %nbi = add i32 %bi, 1
  br label %bind_loop
disp_send:
  %dnl_ok = call i1 @__slime_fgpu_send_all(i32 %s0, ptr @.fgpu.nl, i64 1)
  br i1 %dnl_ok, label %rpc_disp_ack, label %rpc_err
rpc_disp_ack:
  %ok_d = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %ok_d, label %rpc_read, label %rpc_err
rpc_read:
  %rdn = call i32 (ptr, i64, ptr, ...) @snprintf(ptr %line, i64 512, ptr @.fgpu.cmd_read, i32 %out_id, i64 %out_tot)
  %rds_ok = call i1 @__slime_fgpu_send_fmt(i32 %s0, ptr %line, i32 %rdn)
  br i1 %rds_ok, label %rpc_read_ack, label %rpc_err
rpc_read_ack:
  %ok_r = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %ok_r, label %rpc_read_body, label %rpc_err
rpc_read_body:
  %rn = call i64 @fread(ptr %out_ptr, i64 1, i64 %out_tot, ptr %rf)
  %rshort = icmp ne i64 %rn, %out_tot
  br i1 %rshort, label %rpc_read_err, label %rpc_ok
rpc_ok:
  %qs_ok = call i1 @__slime_fgpu_send_all(i32 %s0, ptr @.fgpu.cmd_quit, i64 5)
  %qok = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  %cwo = call i32 @close(i32 %s0)
  %cro = call i32 @fclose(ptr %rf)
  %wpo = call i32 @waitpid(i32 %pid, ptr %wst, i32 0)
  %tr = call ptr @getenv(ptr @.fgpu.env_trace)
  %trn = icmp eq ptr %tr, null
  br i1 %trn, label %ret_gpu, label %chk_tr
chk_tr:
  %tc = call i32 @strcmp(ptr %tr, ptr @.fgpu.s1)
  %tis1 = icmp eq i32 %tc, 0
  br i1 %tis1, label %do_tr, label %ret_gpu
do_tr:
  %td = call i32 (i32, ptr, ...) @dprintf(i32 2, ptr @.fgpu.fmt_trace, ptr %k_entry, i32 %cnt32)
  br label %ret_gpu
ret_gpu:
  ret i32 1
rpc_err:
  %cwe = call i32 @close(i32 %s0)
  %cre = call i32 @fclose(ptr %rf)
  %wpe = call i32 @waitpid(i32 %pid, ptr %wst, i32 0)
  %r_er = call i32 @__slime_fgpu_fail(i32 %mode, ptr @.fgpu.err_rpc)
  ret i32 %r_er
rpc_read_err:
  %cwr = call i32 @close(i32 %s0)
  %crr = call i32 @fclose(ptr %rf)
  %wpr = call i32 @waitpid(i32 %pid, ptr %wst, i32 0)
  %r_rr = call i32 @__slime_fgpu_fail(i32 %mode, ptr @.fgpu.err_read)
  ret i32 %r_rr
ret_cpu:
  ret i32 0
}
"#,
    );

    for (idx, k) in m.fork_gpu_kernels.iter().enumerate() {
        emit_cstr(out, &format!("@.fgpu.k{idx}.entry"), &k.msl_entry);
        emit_cstr(out, &format!("@.fgpu.k{idx}.msl"), &k.msl_source);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_call_if_eligible(
    out: &mut String,
    m: &Module,
    options: &CodegenOptions,
    map_leaf: slime_mir::FuncId,
    merge: slime_mir::FuncId,
    in_worker: bool,
    worker_ret_hdr: &str,
    emit_ok_ret: impl FnOnce(&mut String),
) {
    if !enabled(m, options) {
        return;
    }
    let Some((kidx, k)) = m
        .fork_gpu_kernels
        .iter()
        .enumerate()
        .find(|(_, k)| k.map_leaf == map_leaf && k.merge == merge)
    else {
        return;
    };
    let env_ty = slime_mir::Type::Struct(k.env_struct);
    let (_, env_al) = llvm_type_size_align(m, &env_ty, options.target);
    let env_lty = llvm_type(m, &env_ty);
    let pay_off = slime_mir::align_up(16, env_al.max(1));
    let _ = writeln!(out, "  %fg_blk = inttoptr i64 %p4 to ptr");
    let _ = writeln!(out, "  %fg_pay = getelementptr i8, ptr %fg_blk, i64 {pay_off}");
    let _ = writeln!(
        out,
        "  %fg_wp = getelementptr {env_lty}, ptr %fg_pay, i32 0, i32 {}",
        k.world_field
    );
    let _ = writeln!(
        out,
        "  %fg_ovp = getelementptr {env_lty}, ptr %fg_pay, i32 0, i32 {}",
        k.out_view_field
    );
    let _ = writeln!(out, "  %fg_optr = load ptr, ptr %fg_ovp, align 8");
    let _ = writeln!(out, "  %fg_olp = getelementptr i8, ptr %fg_ovp, i64 8");
    let _ = writeln!(out, "  %fg_olen = load i64, ptr %fg_olp, align 8");
    emit_cap_arrays(out, k, &env_lty);
    let _ = writeln!(
        out,
        "  %fg_rc = call i32 @__slime_fgpu_run(i64 %p1, ptr @.fgpu.k{kidx}.entry, i32 {}, ptr @.fgpu.k{kidx}.msl, i32 {}, i32 {}, ptr %fg_wp, i32 {}, ptr %fg_cptrs, ptr %fg_cszs, i32 {}, ptr %fg_optr, i64 %fg_olen, i32 {})",
        k.msl_entry.len(),
        k.msl_source.len(),
        k.workgroup_x.max(1),
        k.world_bytes,
        k.capture_fields.len(),
        k.out_bytes
    );
    let _ = writeln!(
        out,
        "  switch i32 %fg_rc, label %fg_cpu [ i32 1, label %fg_gpu i32 2, label %fg_err ]"
    );
    let _ = writeln!(out, "fg_gpu:");
    emit_ok_ret(out);
    let _ = writeln!(out, "fg_err:");
    if in_worker {
        let _ = writeln!(out, "  store i32 1, ptr %worker_failed");
        if worker_ret_hdr == "void" {
            let _ = writeln!(out, "  ret void");
        } else {
            let _ = writeln!(out, "  ret {worker_ret_hdr} zeroinitializer");
        }
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 1)");
        let _ = writeln!(out, "  unreachable");
    }
    let _ = writeln!(out, "fg_cpu:");
}

fn emit_cap_arrays(out: &mut String, k: &ForkGpuKernel, env_lty: &str) {
    let n = k.capture_fields.len();
    let arr_n = n.max(1);
    let _ = writeln!(out, "  %fg_cptrs = alloca [{arr_n} x ptr], align 8");
    let _ = writeln!(out, "  %fg_cszs = alloca [{arr_n} x i32], align 4");
    for (i, (&fi, &sz)) in k.capture_fields.iter().zip(&k.capture_bytes).enumerate() {
        let _ = writeln!(
            out,
            "  %fg_cf{i} = getelementptr {env_lty}, ptr %fg_pay, i32 0, i32 {fi}"
        );
        let _ = writeln!(
            out,
            "  %fg_cp{i} = getelementptr [{arr_n} x ptr], ptr %fg_cptrs, i32 0, i32 {i}"
        );
        let _ = writeln!(out, "  store ptr %fg_cf{i}, ptr %fg_cp{i}, align 8");
        let _ = writeln!(
            out,
            "  %fg_cz{i} = getelementptr [{arr_n} x i32], ptr %fg_cszs, i32 0, i32 {i}"
        );
        let _ = writeln!(out, "  store i32 {sz}, ptr %fg_cz{i}, align 4");
    }
}
