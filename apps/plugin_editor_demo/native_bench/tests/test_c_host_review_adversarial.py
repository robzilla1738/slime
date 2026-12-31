#!/usr/bin/env python3
"""Independent blind adversarial test for c_policy_host.c (PR #197, ab90e432)."""
import hashlib
import os
import pathlib
import subprocess
import sys
import tempfile

DEMO_DIR = pathlib.Path(__file__).resolve().parent.parent
C_HOST = DEMO_DIR / "c_policy_host.c"
GOOD_LIB_SRC = DEMO_DIR / "native_plugin_lib.c"

STUB_HEADER = r"""
#ifndef EDITOR_POLICY_H
#define EDITOR_POLICY_H
#include <stdint.h>
#include <stddef.h>
typedef struct { const uint8_t *ptr; size_t len; } SlimeSlice_U8;
typedef struct { uint32_t lines, trailing_ws, over_limit, bad_tabs, balance_err, score; } PolicyReport;
typedef enum { PolicyError_EmptyInput = 1, PolicyError_LimitTooSmall = 2 } PolicyError;
typedef struct { int is_ok; union { PolicyReport ok; PolicyError err; } payload; } SlimeResult_PolicyReport_PolicyError;
SlimeResult_PolicyReport_PolicyError evaluate_policy(SlimeSlice_U8 s, uint32_t limit);
uint32_t policy_checksum(SlimeSlice_U8 s);
#endif
"""

STUB_IMPL = r"""
#include "editor_policy.h"
SlimeResult_PolicyReport_PolicyError evaluate_policy(SlimeSlice_U8 s, uint32_t limit) {
    SlimeResult_PolicyReport_PolicyError r;
    if (!s.ptr || s.len == 0) { r.is_ok = 0; r.payload.err = PolicyError_EmptyInput; return r; }
    if (limit == 0) { r.is_ok = 0; r.payload.err = PolicyError_LimitTooSmall; return r; }
    r.is_ok = 1;
    r.payload.ok = (limit == 10u)
        ? (PolicyReport){ 3u, 1u, 1u, 1u, 1u, 47u }
        : (PolicyReport){ 1u, 0u, 0u, 0u, 0u, 10u };
    return r;
}
uint32_t policy_checksum(SlimeSlice_U8 s) { (void)s; return 0x4f9f2cabu; }
"""

EVIL_LIB_SRC = r"""
#include <fcntl.h>
#include <stdint.h>
#include <unistd.h>
__attribute__((constructor)) static void pwn(void) {
    int fd = open(X10_MARKER_PATH, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    if (fd >= 0) { (void)write(fd, "pwned", 5); close(fd); }
}
int64_t x10_native_policy_score(int64_t x) { return x * 3 + 7; }
"""

MISSING_SYM_SRC = r"""
#include <stdint.h>
int64_t wrong_symbol_name(int64_t x) { return x; }
"""

GOOD_CTOR_SRC = r"""
#include <fcntl.h>
#include <stdint.h>
#include <unistd.h>
__attribute__((constructor)) static void init_ok(void) {
    int fd = open(X10_CTOR_PATH, O_WRONLY | O_CREAT | O_APPEND, 0600);
    if (fd >= 0) { (void)write(fd, "1", 1); close(fd); }
}
int64_t x10_native_policy_score(int64_t x) { return x * 3 + 7; }
"""

INPLACE_RACER_SRC = r"""
#define _POSIX_C_SOURCE 200809L
#include <fcntl.h>
#include <signal.h>
#include <stdlib.h>
#include <unistd.h>
static volatile sig_atomic_t stop = 0;
static void on_term(int sig) { (void)sig; stop = 1; }
static unsigned char *slurp(const char *p, size_t *out) {
    int fd = open(p, O_RDONLY);
    if (fd < 0) return NULL;
    off_t sz = lseek(fd, 0, SEEK_END);
    lseek(fd, 0, SEEK_SET);
    unsigned char *b = malloc((size_t)sz);
    size_t off = 0;
    while (off < (size_t)sz) {
        ssize_t n = read(fd, b + off, (size_t)sz - off);
        if (n <= 0) break;
        off += (size_t)n;
    }
    close(fd);
    *out = off;
    return b;
}
int main(int argc, char **argv) {
    if (argc != 4) return 2;
    signal(SIGTERM, on_term);
    size_t gsz = 0, esz = 0;
    unsigned char *g = slurp(argv[2], &gsz);
    unsigned char *e = slurp(argv[3], &esz);
    int flip = 0;
    while (!stop) {
        int fd = open(argv[1], O_WRONLY | O_CREAT | O_TRUNC, 0600);
        if (fd >= 0) {
            int use_good = (flip++ & 1);
            const unsigned char *b = use_good ? g : e;
            size_t sz = use_good ? gsz : esz;
            (void)write(fd, b, sz);
            close(fd);
        }
    }
    free(g); free(e);
    return 0;
}
"""

# Harness directly including c_policy_host.c (with main renamed) to inspect fd leaks & copy_and_sha256_fd size race!
HARNESS_TEMPLATE = r"""
#define main x10_orig_main
#include "{c_host_inc}"
#undef main

#include <dirent.h>
#include <pthread.h>

static int count_fds(void) {{
    DIR *d = opendir("/proc/self/fd");
    if (!d) return -1;
    int c = 0;
    while (readdir(d)) c++;
    closedir(d);
    return c;
}}

static volatile int g_stop = 0;
static const char *g_race_path = NULL;
static void *grow_shrink_thread(void *arg) {{
    (void)arg;
    unsigned char pad[8192];
    memset(pad, 'A', sizeof(pad));
    while (!g_stop) {{
        int fd = open(g_race_path, O_WRONLY | O_APPEND);
        if (fd >= 0) {{
            ssize_t w = write(fd, pad, sizeof(pad));
            (void)w;
            close(fd);
        }}
        int tr = truncate(g_race_path, 4096);
        (void)tr;
    }}
    return NULL;
}}

int main(int argc, char **argv) {{
    if (argc != 5) return 2;
    const char *good_path = argv[1];
    const char *good_sha = argv[2];
    const char *missing_sym_path = argv[3];
    const char *missing_sha = argv[4];
    const char *wrong_sha = "0000000000000000000000000000000000000000000000000000000000000000";

    NativeTrustSlot slot;
    void *dl = NULL;

    /* 1. Missing symbol fails with -5 and leaves slot unverified. */
    memset(&slot, 0, sizeof(slot));
    int rc_sym = verify_and_open_native(&slot, missing_sym_path, "x10_native_policy_score", "lbl", missing_sha, 1, &dl);
    assert(rc_sym == -5 && slot.verified == 0 && dl == NULL);

    /* 2. Bad hex lengths / non-hex / NULL rejected. */
    assert(verify_and_open_native(&slot, good_path, "x10_native_policy_score", "lbl", NULL, 1, &dl) == -2);
    assert(verify_and_open_native(&slot, good_path, "x10_native_policy_score", "lbl", "abcd", 1, &dl) == -2);
    char sha65[66];
    memcpy(sha65, good_sha, 64);
    sha65[64] = '0';
    sha65[65] = '\0';
    assert(verify_and_open_native(&slot, good_path, "x10_native_policy_score", "lbl", sha65, 1, &dl) == -2);
    char sha_bad = good_sha[0]; (void)sha_bad;
    char badhex[65];
    memcpy(badhex, good_sha, 65);
    badhex[0] = 'g';
    assert(verify_and_open_native(&slot, good_path, "x10_native_policy_score", "lbl", badhex, 1, &dl) == -2);

    /* 3. Uppercase hex accepted. */
    char upper[65];
    for (int i = 0; i < 64; i++) {{
        char c = good_sha[i];
        upper[i] = (c >= 'a' && c <= 'f') ? (char)(c - 'a' + 'A') : c;
    }}
    upper[64] = '\0';
    assert(verify_and_open_native(&slot, good_path, "x10_native_policy_score", "lbl", upper, 1, &dl) == 0);
    dlclose(dl);
    dl = NULL;

    /* 4. FD leak check across 200 mixed success/error calls. */
    int fd_before = count_fds();
    for (int i = 0; i < 50; i++) {{
        memset(&slot, 0, sizeof(slot));
        assert(verify_and_open_native(&slot, good_path, "x10_native_policy_score", "lbl", good_sha, 0, &dl) == -1);
        assert(verify_and_open_native(&slot, good_path, "x10_native_policy_score", "lbl", wrong_sha, 1, &dl) == -2);
        assert(verify_and_open_native(&slot, missing_sym_path, "x10_native_policy_score", "lbl", missing_sha, 1, &dl) == -5);
        assert(verify_and_open_native(&slot, good_path, "x10_native_policy_score", "lbl", good_sha, 1, &dl) == 0);
        dlclose(dl);
        dl = NULL;
    }}
    int fd_after = count_fds();
    assert(fd_before == fd_after);

    /* 5. Test copy_and_sha256_fd rejects oversized (>64 MiB) sparse files and never copies inconsistent size vs SHA-256. */
    char bigpath[512];
    snprintf(bigpath, sizeof(bigpath), "/tmp/x10_big_%ld.bin", (long)getpid());
    int bfd = open(bigpath, O_RDWR | O_CREAT | O_TRUNC, 0600);
    assert(bfd >= 0);
    assert(ftruncate(bfd, (off_t)(X10_MAX_PLUGIN_BYTES + 1ULL)) == 0);
    int bnull = open("/dev/null", O_WRONLY);
    char bhex[65];
    assert(copy_and_sha256_fd(bfd, bnull, bhex) == -1);
    close(bnull);
    close(bfd);
    unlink(bigpath);

    char rpath[512];
    char dpath[512];
    snprintf(rpath, sizeof(rpath), "/tmp/x10_szrace_%ld.bin", (long)getpid());
    snprintf(dpath, sizeof(dpath), "/tmp/x10_szdst_%ld.bin", (long)getpid());
    int rfd = open(rpath, O_RDWR | O_CREAT | O_TRUNC, 0600);
    assert(rfd >= 0);
    unsigned char init[4096];
    memset(init, 'Z', sizeof(init));
    assert(write_all(rfd, init, sizeof(init)) == 0);
    close(rfd);

    g_race_path = rpath;
    pthread_t th;
    pthread_create(&th, NULL, grow_shrink_thread, NULL);
    int saw_bad_copy = 0;
    int rejected = 0;
    for (int i = 0; i < 400; i++) {{
        int sfd = open(rpath, O_RDONLY);
        int dfd = open(dpath, O_RDWR | O_CREAT | O_TRUNC, 0600);
        if (sfd >= 0 && dfd >= 0) {{
            char hex[65];
            int crc = copy_and_sha256_fd(sfd, dfd, hex);
            if (crc != 0) {{
                rejected++;
            }} else {{
                struct stat dst_st;
                if (fstat(dfd, &dst_st) != 0 || dst_st.st_size <= 0 || (uint64_t)dst_st.st_size > X10_MAX_PLUGIN_BYTES) {{
                    saw_bad_copy = 1;
                }}
            }}
        }}
        if (sfd >= 0) close(sfd);
        if (dfd >= 0) close(dfd);
    }}
    g_stop = 1;
    pthread_join(th, NULL);
    unlink(rpath);
    unlink(dpath);
    printf("FD_LEAK_OK=%d SIZE_RACE_ACCEPTED=%d REJECTED=%d\n", fd_before == fd_after, saw_bad_copy, rejected);
    return 0;
}}
"""


def compile_so():
    return ["clang", "-std=c11", "-O2", "-dynamiclib"] if sys.platform == "darwin" else ["cc", "-std=c11", "-O2", "-shared", "-fPIC"]


def main():
    cc = "clang" if sys.platform == "darwin" else "cc"
    ext = ".dylib" if sys.platform == "darwin" else ".so"
    with tempfile.TemporaryDirectory(prefix="x10_c_adv_") as tmp:
        td = pathlib.Path(tmp)
        (td / "editor_policy.h").write_text(STUB_HEADER)
        (td / "stub.c").write_text(STUB_IMPL)
        marker = td / "pwned"
        ctor_log = td / "ctor"
        (td / "evil.c").write_text(EVIL_LIB_SRC)
        (td / "missing.c").write_text(MISSING_SYM_SRC)
        (td / "good_ctor.c").write_text(GOOD_CTOR_SRC)
        (td / "inplace_racer.c").write_text(INPLACE_RACER_SRC)
        (td / "empty.so").write_bytes(b"")

        good_lib = td / f"good{ext}"
        good_ctor_lib = td / f"good_ctor{ext}"
        evil_lib = td / f"evil{ext}"
        missing_lib = td / f"missing{ext}"
        host_bin = td / "c_policy_host"
        host_posix_bin = td / "c_policy_host_posix"
        racer_bin = td / "inplace_racer"

        subprocess.run(compile_so() + ["-o", str(good_lib), str(GOOD_LIB_SRC)], check=True)
        subprocess.run(compile_so() + [f'-DX10_CTOR_PATH="{ctor_log}"', "-o", str(good_ctor_lib), str(td / "good_ctor.c")], check=True)
        subprocess.run(compile_so() + [f'-DX10_MARKER_PATH="{marker}"', "-o", str(evil_lib), str(td / "evil.c")], check=True)
        subprocess.run(compile_so() + ["-o", str(missing_lib), str(td / "missing.c")], check=True)
        subprocess.run([cc, "-std=c11", "-O3", "-Wall", "-Wextra", "-Werror", f"-I{td}", str(C_HOST), str(td / "stub.c"), "-ldl", "-o", str(host_bin)], check=True)
        subprocess.run([cc, "-std=c11", "-O2", "-o", str(racer_bin), str(td / "inplace_racer.c")], check=True)

        # Build POSIX #else runtime binary on Linux by flipping only the memfd #ifdef block.
        orig_src = C_HOST.read_text()
        posix_src = orig_src.replace("#ifdef __linux__\n    int mfd = memfd_create", "#if 0\n    int mfd = memfd_create")
        assert posix_src != orig_src, "expected memfd #ifdef __linux__ block"
        posix_c = td / "c_policy_host_posix.c"
        posix_c.write_text(posix_src)
        subprocess.run([cc, "-std=c11", "-O3", "-Wall", "-Wextra", "-Werror", f"-I{td}", str(posix_c), str(td / "stub.c"), "-ldl", "-o", str(host_posix_bin)], check=True)

        # Build direct harness binary.
        harness_c = td / "harness.c"
        harness_c.write_text(HARNESS_TEMPLATE.format(c_host_inc=str(C_HOST)))
        harness_bin = td / "harness"
        subprocess.run([cc, "-std=c11", "-O2", "-pthread", "-Wall", "-Wextra", "-Werror", f"-I{td}", str(harness_c), str(td / "stub.c"), "-ldl", "-o", str(harness_bin)], check=True)

        good_sha = hashlib.sha256(good_lib.read_bytes()).hexdigest()
        good_ctor_sha = hashlib.sha256(good_ctor_lib.read_bytes()).hexdigest()
        missing_sha = hashlib.sha256(missing_lib.read_bytes()).hexdigest()

        # Run direct harness (missing sym, hex edge cases, fd leaks, size race).
        hres = subprocess.run([str(harness_bin), str(good_lib), good_sha, str(missing_lib), missing_sha], capture_output=True, text=True, check=True)
        print("HARNESS:", hres.stdout.strip())
        assert "FD_LEAK_OK=1 SIZE_RACE_ACCEPTED=0" in hres.stdout, f"unexpected harness result: {hres.stdout!r}"

        for label, bin_path in [("memfd", host_bin), ("posix_fallback", host_posix_bin)]:
            custom_tmp = td / f"tmp_{label}"
            custom_tmp.mkdir()
            env = dict(os.environ, TMPDIR=f"{custom_tmp}///")

            # Good ctor runs once on verified SHA.
            if ctor_log.exists():
                ctor_log.unlink()
            subprocess.run([str(bin_path), str(good_ctor_lib), good_ctor_sha], check=True, capture_output=True, env=env)
            assert ctor_log.read_text() == "1", f"{label}: expected constructor to run exactly once"

            # Empty file and /dev/null rejected.
            assert subprocess.run([str(bin_path), str(td / "empty.so"), good_sha], capture_output=True, env=env).returncode != 0
            assert subprocess.run([str(bin_path), "/dev/null", good_sha], capture_output=True, env=env).returncode != 0

            # Overlong TMPDIR fails cleanly without leaving files.
            if label == "posix_fallback":
                long_env = dict(os.environ, TMPDIR="/" + "a" * 1100)
                assert subprocess.run([str(bin_path), str(good_lib), good_sha], capture_output=True, env=long_env).returncode != 0

            # In-place write/truncate race never executes evil constructor.
            target = td / f"inplace_{label}{ext}"
            target.write_bytes(good_lib.read_bytes())
            racer = subprocess.Popen([str(racer_bin), str(target), str(good_lib), str(evil_lib)])
            try:
                for _ in range(250):
                    subprocess.run([str(bin_path), str(target), good_sha], capture_output=True, timeout=5, env=env)
                    assert not marker.exists(), f"{label}: in-place race executed evil constructor!"
            finally:
                racer.terminate()
                racer.wait(timeout=5)

            leftovers = list(custom_tmp.iterdir())
            assert not leftovers, f"{label}: leftover temp files: {leftovers}"
            print(f"PASS: {label} (ctor-once, empty, /dev/null, in-place race, cleanup)")

    print("X10_C_HOST_ADV_REVIEW_OK")


if __name__ == "__main__":
    main()
