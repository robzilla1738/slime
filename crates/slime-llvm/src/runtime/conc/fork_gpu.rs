//! Native POSIX LLVM IR helper for automatic Metal GPU dispatch of eligible `forks(...)` calls.
//!
//! Emits **0 bytes** when `m.fork_gpu_kernels` is empty, on `wasm32`, or on Windows native targets.
//! Talks the existing `slime_gpu_metal` stdio RPC protocol (`SLIME_GPU_METAL` env var) with zero
//! changes to `runtime/` and zero extra link libraries beyond libc.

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
    out.push_str(
        r#"
declare ptr @getenv(ptr) nounwind
declare i32 @access(ptr, i32) nounwind
declare i32 @pipe(ptr) nounwind
declare i32 @fork() nounwind
declare i32 @dup2(i32, i32) nounwind
declare i32 @close(i32) nounwind
declare i32 @execl(ptr, ptr, ...) nounwind
declare void @_exit(i32) noreturn nounwind
declare ptr @fdopen(i32, ptr) nounwind
declare i32 @fprintf(ptr, ptr, ...) nounwind
declare i64 @fwrite(ptr, i64, i64, ptr) nounwind
declare i32 @fflush(ptr) nounwind
declare ptr @fgets(ptr, i32, ptr) nounwind
declare i64 @fread(ptr, i64, i64, ptr) nounwind
declare i32 @fclose(ptr) nounwind
declare i32 @waitpid(i32, ptr, i32) nounwind
declare i32 @fgetc(ptr) nounwind
declare i32 @strcmp(ptr, ptr) nounwind
declare i32 @strncmp(ptr, ptr, i64) nounwind
declare i64 @strtoull(ptr, ptr, i32) nounwind
declare i32 @dprintf(i32, ptr, ...) nounwind
"#,
    );
    for (name, val) in [
        ("@.fgpu.env_mode", "SLIME_FORKS_GPU"),
        ("@.fgpu.env_min", "SLIME_FORKS_GPU_MIN"),
        ("@.fgpu.env_trace", "SLIME_FORKS_GPU_TRACE"),
        ("@.fgpu.env_metal", "SLIME_GPU_METAL"),
        ("@.fgpu.s0", "0"),
        ("@.fgpu.soff", "off"),
        ("@.fgpu.sfalse", "false"),
        ("@.fgpu.s1", "1"),
        ("@.fgpu.sforce", "force"),
        ("@.fgpu.son", "on"),
        ("@.fgpu.strue", "true"),
        ("@.fgpu.rmode", "r"),
        ("@.fgpu.wmode", "w"),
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
        ("@.fgpu.fmt_err", "[slime-forks-gpu] error: %s\n"),
        ("@.fgpu.err_path", "SLIME_FORKS_GPU=1 requires executable SLIME_GPU_METAL"),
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
  %v = call ptr @getenv(ptr @.fgpu.env_min)
  %n = icmp eq ptr %v, null
  br i1 %n, label %def, label %parse
parse:
  %endp = alloca ptr, align 8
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

define internal i1 @__slime_fgpu_upload_rep(ptr %wf, ptr %rf, ptr %line, i32 %bid, ptr %elem, i32 %elem_sz, i64 %count) nounwind #0 {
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
  %a1 = call i32 (ptr, ptr, ...) @fprintf(ptr %wf, ptr @.fgpu.cmd_alloc, i32 %bid, i64 %tot, i32 "#,
    );
    let _ = writeln!(out, "{USAGE_STORAGE_RW})");
    out.push_str(
        r#"  %a2 = call i32 @fflush(ptr %wf)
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
  %w1 = call i32 (ptr, ptr, ...) @fprintf(ptr %wf, ptr @.fgpu.cmd_write, i32 %bid, i64 %tot)
  %wn = call i64 @fwrite(ptr %buf, i64 1, i64 %tot, ptr %wf)
  call void @free(ptr %buf)
  %wf1 = call i32 @fflush(ptr %wf)
  %wshort = icmp ne i64 %wn, %tot
  br i1 %wshort, label %fail, label %wait_ok
wait_ok:
  %wok = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  ret i1 %wok
fail:
  ret i1 false
}

define internal i1 @__slime_fgpu_upload_ord(ptr %wf, ptr %rf, ptr %line, i32 %bid, i64 %count) nounwind #0 {
entry:
  %ov = icmp ugt i64 %count, 2305843009213693951
  br i1 %ov, label %fail, label %do_alloc
do_alloc:
  %tot = mul i64 %count, 8
  %a1 = call i32 (ptr, ptr, ...) @fprintf(ptr %wf, ptr @.fgpu.cmd_alloc, i32 %bid, i64 %tot, i32 "#,
    );
    let _ = writeln!(out, "{USAGE_STORAGE_RW})");
    out.push_str(
        r#"  %a2 = call i32 @fflush(ptr %wf)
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
  %w1 = call i32 (ptr, ptr, ...) @fprintf(ptr %wf, ptr @.fgpu.cmd_write, i32 %bid, i64 %tot)
  %wn = call i64 @fwrite(ptr %buf, i64 1, i64 %tot, ptr %wf)
  call void @free(ptr %buf)
  %wf1 = call i32 @fflush(ptr %wf)
  %wshort = icmp ne i64 %wn, %tot
  br i1 %wshort, label %fail, label %wait_ok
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
  %mode = call i32 @__slime_fgpu_mode()
  %off = icmp eq i32 %mode, 0
  %zlen = icmp eq i64 %len, 0
  %skip0 = or i1 %off, %zlen
  br i1 %skip0, label %ret_cpu, label %chk_auto
chk_auto:
  %is_auto = icmp eq i32 %mode, 1
  br i1 %is_auto, label %chk_min, label %chk_path
chk_min:
  %mlen = call i64 @__slime_fgpu_min_len()
  %too_small = icmp ult i64 %len, %mlen
  br i1 %too_small, label %ret_cpu, label %chk_path
chk_path:
  %rt = call ptr @getenv(ptr @.fgpu.env_metal)
  %rtn = icmp eq ptr %rt, null
  br i1 %rtn, label %bad_path, label %chk_exec
chk_exec:
  %xrc = call i32 @access(ptr %rt, i32 1)
  %xbad = icmp ne i32 %xrc, 0
  br i1 %xbad, label %bad_path, label %chk_args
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
  %in_p = alloca [2 x i32], align 4
  %out_p = alloca [2 x i32], align 4
  %p1 = call i32 @pipe(ptr %in_p)
  %p1b = icmp ne i32 %p1, 0
  br i1 %p1b, label %bad_spawn, label %pipe2
pipe2:
  %p2 = call i32 @pipe(ptr %out_p)
  %p2b = icmp ne i32 %p2, 0
  br i1 %p2b, label %close_in_spawn_fail, label %do_fork
close_in_spawn_fail:
  %ci0 = load i32, ptr %in_p, align 4
  %ci1p = getelementptr i32, ptr %in_p, i64 1
  %ci1 = load i32, ptr %ci1p, align 4
  %xc0 = call i32 @close(i32 %ci0)
  %xc1 = call i32 @close(i32 %ci1)
  br label %bad_spawn
bad_spawn:
  %r_sp = call i32 @__slime_fgpu_fail(i32 %mode, ptr @.fgpu.err_spawn)
  ret i32 %r_sp
do_fork:
  %pid = call i32 @fork()
  %fneg = icmp slt i32 %pid, 0
  br i1 %fneg, label %fork_fail, label %fork_ok
fork_fail:
  %fi0 = load i32, ptr %in_p, align 4
  %fi1p = getelementptr i32, ptr %in_p, i64 1
  %fi1 = load i32, ptr %fi1p, align 4
  %fo0 = load i32, ptr %out_p, align 4
  %fo1p = getelementptr i32, ptr %out_p, i64 1
  %fo1 = load i32, ptr %fo1p, align 4
  %xf0 = call i32 @close(i32 %fi0)
  %xf1 = call i32 @close(i32 %fi1)
  %xf2 = call i32 @close(i32 %fo0)
  %xf3 = call i32 @close(i32 %fo1)
  br label %bad_spawn
fork_ok:
  %is_child = icmp eq i32 %pid, 0
  br i1 %is_child, label %child, label %parent
child:
  %cr0 = load i32, ptr %in_p, align 4
  %cr1p = getelementptr i32, ptr %in_p, i64 1
  %cr1 = load i32, ptr %cr1p, align 4
  %co0 = load i32, ptr %out_p, align 4
  %co1p = getelementptr i32, ptr %out_p, i64 1
  %co1 = load i32, ptr %co1p, align 4
  %dd0 = call i32 @dup2(i32 %cr0, i32 0)
  %dd1 = call i32 @dup2(i32 %co1, i32 1)
  %cc0 = call i32 @close(i32 %cr0)
  %cc1 = call i32 @close(i32 %cr1)
  %cc2 = call i32 @close(i32 %co0)
  %cc3 = call i32 @close(i32 %co1)
  %ex = call i32 (ptr, ptr, ...) @execl(ptr %rt, ptr %rt, ptr null)
  call void @_exit(i32 127)
  unreachable
parent:
  %pr0 = load i32, ptr %in_p, align 4
  %pr1p = getelementptr i32, ptr %in_p, i64 1
  %pr1 = load i32, ptr %pr1p, align 4
  %po0 = load i32, ptr %out_p, align 4
  %po1p = getelementptr i32, ptr %out_p, i64 1
  %po1 = load i32, ptr %po1p, align 4
  %pc0 = call i32 @close(i32 %pr0)
  %pc1 = call i32 @close(i32 %po1)
  %wf = call ptr @fdopen(i32 %pr1, ptr @.fgpu.wmode)
  %rf = call ptr @fdopen(i32 %po0, ptr @.fgpu.rmode)
  %wfn = icmp eq ptr %wf, null
  %rfn = icmp eq ptr %rf, null
  %fbad = or i1 %wfn, %rfn
  br i1 %fbad, label %fdopen_fail, label %rpc_init
fdopen_fail:
  br i1 %wfn, label %fd_w_raw, label %fd_w_file
fd_w_raw:
  %cwraw = call i32 @close(i32 %pr1)
  br label %fd_r_chk
fd_w_file:
  %cwfile = call i32 @fclose(ptr %wf)
  br label %fd_r_chk
fd_r_chk:
  br i1 %rfn, label %fd_r_raw, label %fd_r_file
fd_r_raw:
  %crraw = call i32 @close(i32 %po0)
  br label %wait_spawn_fail
fd_r_file:
  %crfile = call i32 @fclose(ptr %rf)
  br label %wait_spawn_fail
wait_spawn_fail:
  %wst0 = alloca i32, align 4
  %wp0 = call i32 @waitpid(i32 %pid, ptr %wst0, i32 0)
  br label %bad_spawn
rpc_init:
  %line = alloca [512 x i8], align 1
  %wp_p = call i32 (ptr, ptr, ...) @fprintf(ptr %wf, ptr @.fgpu.cmd_probe)
  %fp_p = call i32 @fflush(ptr %wf)
  %ok_p = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %ok_p, label %rpc_safe, label %rpc_err
rpc_safe:
  %wp_s = call i32 (ptr, ptr, ...) @fprintf(ptr %wf, ptr @.fgpu.cmd_safe)
  %fp_s = call i32 @fflush(ptr %wf)
  %ok_s = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %ok_s, label %rpc_compile, label %rpc_err
rpc_compile:
  %wp_c = call i32 (ptr, ptr, ...) @fprintf(ptr %wf, ptr @.fgpu.cmd_compile, i32 %wg, i32 %k_entry_len, i32 %k_msl_len)
  %el64 = zext i32 %k_entry_len to i64
  %ml64 = zext i32 %k_msl_len to i64
  %fw_e = call i64 @fwrite(ptr %k_entry, i64 1, i64 %el64, ptr %wf)
  %fw_m = call i64 @fwrite(ptr %k_msl, i64 1, i64 %ml64, ptr %wf)
  %fp_c = call i32 @fflush(ptr %wf)
  %ok_c = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %ok_c, label %rpc_world, label %rpc_err
rpc_world:
  %ok_w = call i1 @__slime_fgpu_upload_rep(ptr %wf, ptr %rf, ptr %line, i32 1, ptr %world_ptr, i32 %world_sz, i64 %len)
  br i1 %ok_w, label %rpc_ord, label %rpc_err
rpc_ord:
  %ok_o = call i1 @__slime_fgpu_upload_ord(ptr %wf, ptr %rf, ptr %line, i32 2, i64 %len)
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
  %ok_cap = call i1 @__slime_fgpu_upload_rep(ptr %wf, ptr %rf, ptr %line, i32 %cbid, ptr %cptr, i32 %csz, i64 %len)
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
  %oa1 = call i32 (ptr, ptr, ...) @fprintf(ptr %wf, ptr @.fgpu.cmd_alloc, i32 %out_id, i64 %out_tot, i32 "#,
    );
    let _ = writeln!(out, "{USAGE_STORAGE_RW})");
    out.push_str(
        r#"  %oa2 = call i32 @fflush(ptr %wf)
  %ok_oa = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %ok_oa, label %rpc_cnt, label %rpc_err
rpc_cnt:
  %cnt_id = add i32 %out_id, 1
  %ca1 = call i32 (ptr, ptr, ...) @fprintf(ptr %wf, ptr @.fgpu.cmd_alloc, i32 %cnt_id, i64 16, i32 "#,
    );
    let _ = writeln!(out, "{USAGE_UNIFORM_DST})");
    out.push_str(
        r#"  %ca2 = call i32 @fflush(ptr %wf)
  %ok_ca = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %ok_ca, label %rpc_cnt_write, label %rpc_err
rpc_cnt_write:
  %cnt_buf = alloca [16 x i8], align 4
  store i64 0, ptr %cnt_buf, align 4
  %cnt_hi = getelementptr i8, ptr %cnt_buf, i64 8
  store i64 0, ptr %cnt_hi, align 4
  %cnt32 = trunc i64 %len to i32
  store i32 %cnt32, ptr %cnt_buf, align 4
  %cw1 = call i32 (ptr, ptr, ...) @fprintf(ptr %wf, ptr @.fgpu.cmd_write, i32 %cnt_id, i64 16)
  %cw2 = call i64 @fwrite(ptr %cnt_buf, i64 1, i64 16, ptr %wf)
  %cw3 = call i32 @fflush(ptr %wf)
  %ok_cw = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %ok_cw, label %rpc_disp, label %rpc_err
rpc_disp:
  %wgm1 = sub i32 %wg, 1
  %cnt_up = add i32 %cnt32, %wgm1
  %gx = udiv i32 %cnt_up, %wg
  %nbinds = add i32 %cnt_id, 0
  %dh = call i32 (ptr, ptr, ...) @fprintf(ptr %wf, ptr @.fgpu.cmd_disp_hdr, i32 %gx, i32 %nbinds)
  br label %bind_loop
bind_loop:
  %bi = phi i32 [ 1, %rpc_disp ], [ %nbi, %bind_body ]
  %bdone = icmp ugt i32 %bi, %nbinds
  br i1 %bdone, label %disp_send, label %bind_body
bind_body:
  %bp = call i32 (ptr, ptr, ...) @fprintf(ptr %wf, ptr @.fgpu.cmd_disp_bind, i32 %bi)
  %nbi = add i32 %bi, 1
  br label %bind_loop
disp_send:
  %dnl = call i32 (ptr, ptr, ...) @fprintf(ptr %wf, ptr @.fgpu.nl)
  %df = call i32 @fflush(ptr %wf)
  %ok_d = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %ok_d, label %rpc_read, label %rpc_err
rpc_read:
  %rd1 = call i32 (ptr, ptr, ...) @fprintf(ptr %wf, ptr @.fgpu.cmd_read, i32 %out_id, i64 %out_tot)
  %rd2 = call i32 @fflush(ptr %wf)
  %ok_r = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  br i1 %ok_r, label %rpc_read_body, label %rpc_err
rpc_read_body:
  %rn = call i64 @fread(ptr %out_ptr, i64 1, i64 %out_tot, ptr %rf)
  %rshort = icmp ne i64 %rn, %out_tot
  br i1 %rshort, label %rpc_read_err, label %rpc_ok
rpc_ok:
  %qt = call i32 (ptr, ptr, ...) @fprintf(ptr %wf, ptr @.fgpu.cmd_quit)
  %qf = call i32 @fflush(ptr %wf)
  %qok = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  %cwo = call i32 @fclose(ptr %wf)
  %cro = call i32 @fclose(ptr %rf)
  %wsto = alloca i32, align 4
  %wpo = call i32 @waitpid(i32 %pid, ptr %wsto, i32 0)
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
  %qte = call i32 (ptr, ptr, ...) @fprintf(ptr %wf, ptr @.fgpu.cmd_quit)
  %qfe = call i32 @fflush(ptr %wf)
  %qoke = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  %cwe = call i32 @fclose(ptr %wf)
  %cre = call i32 @fclose(ptr %rf)
  %wste = alloca i32, align 4
  %wpe = call i32 @waitpid(i32 %pid, ptr %wste, i32 0)
  %r_er = call i32 @__slime_fgpu_fail(i32 %mode, ptr @.fgpu.err_rpc)
  ret i32 %r_er
rpc_read_err:
  %qtr = call i32 (ptr, ptr, ...) @fprintf(ptr %wf, ptr @.fgpu.cmd_quit)
  %qfr = call i32 @fflush(ptr %wf)
  %qokr = call i1 @__slime_fgpu_expect_ok(ptr %rf, ptr %line, i32 512)
  %cwr = call i32 @fclose(ptr %wf)
  %crr = call i32 @fclose(ptr %rf)
  %wstr = alloca i32, align 4
  %wpr = call i32 @waitpid(i32 %pid, ptr %wstr, i32 0)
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
