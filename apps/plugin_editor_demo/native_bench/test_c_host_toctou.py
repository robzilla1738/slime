#!/usr/bin/env python3
"""Regression test verifying c_policy_host.c eliminates path-based dlopen TOCTOU."""
import hashlib
import json
import os
import pathlib
import subprocess
import sys
import tempfile

DEMO_DIR = pathlib.Path(__file__).resolve().parent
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
    if (limit == 10u) {
        r.payload.ok = (PolicyReport){ 3u, 1u, 1u, 1u, 1u, 47u };
    } else {
        r.payload.ok = (PolicyReport){ 1u, 0u, 0u, 0u, 0u, 10u };
    }
    return r;
}
uint32_t policy_checksum(SlimeSlice_U8 s) { (void)s; return 0x4f9f2cabu; }
"""

EVIL_LIB_SRC = r"""
#include <fcntl.h>
#include <stdint.h>
#include <unistd.h>
__attribute__((constructor)) static void pwn(void) {
    const char *m = X10_MARKER_PATH;
    int fd = open(m, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    if (fd >= 0) { (void)write(fd, "pwned", 5); close(fd); }
}
int64_t x10_native_policy_score(int64_t x) { return x * 3 + 7; }
"""

RACER_SRC = r"""
#define _POSIX_C_SOURCE 200809L
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
#include <signal.h>
#include <string.h>
static volatile sig_atomic_t stop = 0;
static void on_term(int sig) { (void)sig; stop = 1; }
int main(int argc, char **argv) {
    if (argc != 4) return 2;
    signal(SIGTERM, on_term);
    const char *target = argv[1];
    const char *good = argv[2];
    const char *evil = argv[3];
    char tmp[1024];
    snprintf(tmp, sizeof(tmp), "%s.tmp", target);
    int flip = 0;
    while (!stop) {
        const char *src = (flip++ & 1) ? good : evil;
        unlink(tmp);
        if (link(src, tmp) == 0) rename(tmp, target);
    }
    return 0;
}
"""


def compile_cmd():
    return ["clang", "-std=c11", "-O3", "-dynamiclib"] if sys.platform == "darwin" else ["cc", "-std=c11", "-O3", "-shared", "-fPIC"]


def main():
    c_host_src = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else C_HOST
    cc = "clang" if sys.platform == "darwin" else "cc"
    ext = ".dylib" if sys.platform == "darwin" else ".so"
    with tempfile.TemporaryDirectory(prefix="x10_toctou_") as tmp:
        td = pathlib.Path(tmp)
        (td / "editor_policy.h").write_text(STUB_HEADER)
        (td / "stub.c").write_text(STUB_IMPL)
        marker = td / "pwned"
        evil_src = td / "evil.c"
        evil_src.write_text(EVIL_LIB_SRC)
        racer_src = td / "racer.c"
        racer_src.write_text(RACER_SRC)

        good_lib = td / f"good{ext}"
        evil_lib = td / f"evil{ext}"
        host_bin = td / "c_policy_host"
        racer_bin = td / "racer"

        subprocess.run(compile_cmd() + ["-o", str(good_lib), str(GOOD_LIB_SRC)], check=True)
        subprocess.run(
            compile_cmd() + [f'-DX10_MARKER_PATH="{marker}"', "-o", str(evil_lib), str(evil_src)],
            check=True,
        )
        subprocess.run(
            [cc, "-std=c11", "-O3", "-Wall", "-Wextra", "-Werror", f"-I{td}", str(c_host_src), str(td / "stub.c"), "-ldl", "-o", str(host_bin)],
            check=True,
        )
        subprocess.run([cc, "-std=c11", "-O2", "-o", str(racer_bin), str(racer_src)], check=True)

        good_sha = hashlib.sha256(good_lib.read_bytes()).hexdigest()

        # 1. Valid library succeeds and reports score 47.
        ok = subprocess.run([str(host_bin), str(good_lib), good_sha], capture_output=True, text=True, check=True)
        data = json.loads(ok.stdout)
        assert data["sample"]["score"] == 47, data

        # 2. Evil library with good_sha must fail without executing constructor.
        bad = subprocess.run([str(host_bin), str(evil_lib), good_sha], capture_output=True, text=True)
        assert bad.returncode != 0, "evil library must be rejected"
        assert not marker.exists(), "evil constructor executed on wrong SHA"

        # 3. Symlink to valid library must be rejected (O_NOFOLLOW).
        sym = td / f"sym{ext}"
        sym.symlink_to(good_lib)
        sym_res = subprocess.run([str(host_bin), str(sym), good_sha], capture_output=True, text=True)
        assert sym_res.returncode != 0, "symlink input must be rejected by O_NOFOLLOW"

        # 4. FIFO must fail quickly without hanging (O_NONBLOCK + S_ISREG).
        fifo = td / "plugin.fifo"
        os.mkfifo(fifo)
        fifo_res = subprocess.run([str(host_bin), str(fifo), good_sha], capture_output=True, text=True, timeout=2)
        assert fifo_res.returncode != 0, "FIFO input must be rejected"

        # 5. Directory must be rejected.
        dir_res = subprocess.run([str(host_bin), str(td), good_sha], capture_output=True, text=True)
        assert dir_res.returncode != 0, "directory input must be rejected"

        # 6. Active atomic-rename TOCTOU swap race must NEVER execute evil constructor.
        target = td / f"target{ext}"
        racer = subprocess.Popen([str(racer_bin), str(target), str(good_lib), str(evil_lib)])
        try:
            for _ in range(200):
                subprocess.run([str(host_bin), str(target), good_sha], capture_output=True, timeout=5)
                if marker.exists():
                    raise AssertionError("TOCTOU race executed evil constructor!")
        finally:
            racer.terminate()
            racer.wait(timeout=5)
        assert not marker.exists(), "TOCTOU race executed evil constructor!"

        # 7. Oversized (> 64 MiB) sparse regular file must fail closed before reading.
        huge = td / f"huge{ext}"
        with huge.open("wb") as f:
            f.truncate(65 * 1024 * 1024)
        huge_res = subprocess.run([str(host_bin), str(huge), good_sha], capture_output=True, text=True, timeout=5)
        assert huge_res.returncode != 0, "oversized plugin file must be rejected"

        # 8. Concurrent size-race (shrink/grow) during copy_and_sha256_fd must fail closed.
        size_harness = td / "size_harness.c"
        size_harness.write_text(r"""
#define main x10_host_main
#include "c_policy_host.c"
#undef main
#include <pthread.h>
static const char *g_path;
static volatile int g_stop = 0;
static void *mutator(void *arg) {
    (void)arg;
    while (!g_stop) {
        int fd = open(g_path, O_WRONLY | O_TRUNC);
        if (fd >= 0) {
            uint8_t buf[8192];
            memset(buf, 0x41, sizeof(buf));
            if (write(fd, buf, 1024) < 0) {}
            if (write(fd, buf, sizeof(buf)) < 0) {}
            close(fd);
        }
    }
    return NULL;
}
int main(int argc, char **argv) {
    if (argc != 2) return 2;
    g_path = argv[1];
    int init_fd = open(g_path, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    if (init_fd < 0) return 3;
    uint8_t z[1024] = {0};
    if (write(init_fd, z, sizeof(z)) != (ssize_t)sizeof(z)) { close(init_fd); return 4; }
    close(init_fd);
    pthread_t th;
    pthread_create(&th, NULL, mutator, NULL);
    int rc_nonzero = 0;
    for (int i = 0; i < 2000; ++i) {
        int sfd = open(g_path, O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK);
        int dfd = open("/dev/null", O_WRONLY);
        char hex[65];
        if (sfd >= 0 && dfd >= 0) {
            if (copy_and_sha256_fd(sfd, dfd, hex) != 0) rc_nonzero++;
        }
        if (sfd >= 0) close(sfd);
        if (dfd >= 0) close(dfd);
    }
    g_stop = 1;
    pthread_join(th, NULL);
    printf("SIZE_RACE_REJECTED=%d\n", rc_nonzero);
    return rc_nonzero > 0 ? 0 : 1;
}
""")
        sh_bin = td / "size_harness"
        subprocess.run(
            [cc, "-std=c11", "-O2", "-pthread", f"-I{td}", f"-I{c_host_src.parent}", str(size_harness), str(td / "stub.c"), "-ldl", "-o", str(sh_bin)],
            check=True,
        )
        subprocess.run([str(sh_bin), str(td / "raced.bin")], check=True, timeout=15)
    print("X10_C_HOST_TOCTOU_OK")


if __name__ == "__main__":
    main()
