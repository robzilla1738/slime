/* G08 in-process zero-RPC vs stdio-pipe RPC live parity and latency benchmark.
 * Compares `libslime_gpu_*.{dylib,so}` (`-DSLIME_GPU_LIB`) directly against
 * the sibling stdio-pipe RPC executable using identical workloads and checks. */
#define _POSIX_C_SOURCE 200809L
#include "../slime_gpu_rt.h"

#include <dlfcn.h>
#include <inttypes.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

typedef int (*FnInit)(char *, size_t, char *, size_t);
typedef void (*FnShutdown)(void);
typedef int (*FnStr)(const char *, char *, size_t);
typedef int (*FnRecover)(uint64_t *, char *, size_t);
typedef int (*FnAlloc)(uint32_t, uint64_t, uint32_t, char *, size_t);
typedef int (*FnFree)(uint32_t, char *, size_t);
typedef int (*FnWrite)(uint32_t, uint64_t, const uint8_t *, uint64_t, char *, size_t);
typedef int (*FnRead)(uint32_t, uint64_t, uint8_t *, uint64_t, char *, size_t);
typedef int (*FnCompile)(uint32_t, uint32_t, uint32_t, uint32_t, const char *, const uint8_t *, uint32_t, char *, size_t);
typedef int (*FnDispatch)(const SlimeGpuInprocDispatch *, uint64_t *, uint64_t *, char *, size_t);
typedef int (*FnCopy)(uint32_t, int, uint32_t, uint64_t, uint32_t, uint64_t, uint64_t, const uint64_t *, uint32_t, uint64_t *, uint64_t *, char *, size_t);
typedef int (*FnPoll)(uint64_t, int *, uint64_t *, char *, size_t);
typedef int (*FnWait)(uint64_t, uint64_t *, char *, size_t);

typedef struct {
    void *dl;
    FnInit init;
    FnShutdown shutdown;
    FnStr math_mode;
    FnStr fault;
    FnRecover recover;
    FnAlloc alloc;
    FnFree free_buf;
    FnWrite write;
    FnRead read;
    FnCompile compile;
    FnDispatch dispatch;
    FnCopy copy;
    FnPoll poll;
    FnWait wait;
} InprocApi;

static double now_us(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec * 1e6 + (double)ts.tv_nsec * 1e-3;
}

static void fail(const char *msg) {
    fprintf(stderr, "FAIL: %s\n", msg);
    exit(1);
}

static void load_api(InprocApi *api, const char *path) {
    memset(api, 0, sizeof(*api));
    api->dl = dlopen(path, RTLD_NOW);
    if (!api->dl) fail(dlerror());
#define LOAD(field, sym) do { \
    void *p = dlsym(api->dl, sym); \
    if (!p) fail("missing symbol " sym); \
    memcpy(&api->field, &p, sizeof(p)); \
} while (0)
    LOAD(init, "slime_gpu_inproc_init");
    LOAD(shutdown, "slime_gpu_inproc_shutdown");
    LOAD(math_mode, "slime_gpu_inproc_math_mode");
    LOAD(fault, "slime_gpu_inproc_fault");
    LOAD(recover, "slime_gpu_inproc_recover");
    LOAD(alloc, "slime_gpu_inproc_alloc");
    LOAD(free_buf, "slime_gpu_inproc_free");
    LOAD(write, "slime_gpu_inproc_write");
    LOAD(read, "slime_gpu_inproc_read");
    LOAD(compile, "slime_gpu_inproc_compile");
    LOAD(dispatch, "slime_gpu_inproc_dispatch");
    LOAD(copy, "slime_gpu_inproc_copy");
    LOAD(poll, "slime_gpu_inproc_poll");
    LOAD(wait, "slime_gpu_inproc_wait");
#undef LOAD
}

static int write_all(int fd, const void *buf, size_t len) {
    const uint8_t *p = (const uint8_t *)buf;
    while (len > 0) {
        ssize_t n = write(fd, p, len);
        if (n <= 0) return -1;
        p += n;
        len -= (size_t)n;
    }
    return 0;
}

static int read_line(FILE *f, char *buf, size_t cap) {
    if (!fgets(buf, (int)cap, f)) return -1;
    return 0;
}

static void rpc_expect_ok(FILE *in_f, FILE *out_f, const char *hdr, const void *payload, size_t plen, char *line, size_t lcap) {
    if (write_all(fileno(in_f), hdr, strlen(hdr)) != 0) fail("rpc write hdr");
    if (plen && write_all(fileno(in_f), payload, plen) != 0) fail("rpc write payload");
    if (read_line(out_f, line, lcap) != 0) fail("rpc read line");
    if (strncmp(line, "OK ", 3) != 0) {
        fprintf(stderr, "FAIL: rpc expected OK for `%s`, got `%s`\n", hdr, line);
        exit(1);
    }
}

static void rpc_expect_err(FILE *in_f, FILE *out_f, const char *hdr, const char *code) {
    char line[1024];
    if (write_all(fileno(in_f), hdr, strlen(hdr)) != 0) fail("rpc write hdr err");
    if (read_line(out_f, line, sizeof(line)) != 0) fail("rpc read err line");
    if (strncmp(line, "ERR ", 4) != 0 || !strstr(line, code)) {
        fprintf(stderr, "FAIL: rpc expected %s for `%s`, got `%s`\n", code, hdr, line);
        exit(1);
    }
}

static void rpc_read_bytes(FILE *in_f, FILE *out_f, uint32_t id, uint64_t len, uint8_t *dst) {
    char hdr[128], line[256];
    snprintf(hdr, sizeof(hdr), "READ %u 0 %" PRIu64 "\n", id, len);
    rpc_expect_ok(in_f, out_f, hdr, NULL, 0, line, sizeof(line));
    unsigned long long got = strtoull(line + 3, NULL, 10);
    if (got != len) fail("rpc READ length mismatch");
    if (len && fread(dst, 1, (size_t)len, out_f) != (size_t)len) fail("rpc READ body");
}

static const uint8_t *load_file(const char *path, size_t *out_len) {
    FILE *f = fopen(path, "rb");
    if (!f) fail("cannot open shader file");
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    fseek(f, 0, SEEK_SET);
    if (sz <= 0) fail("empty shader file");
    uint8_t *buf = (uint8_t *)malloc((size_t)sz);
    if (!buf || fread(buf, 1, (size_t)sz, f) != (size_t)sz) fail("read shader file");
    fclose(f);
    *out_len = (size_t)sz;
    return buf;
}

static const char *DEFAULT_MSL =
    "#pragma clang fp contract(off)\n"
    "#include <metal_stdlib>\n"
    "using namespace metal;\n"
    "kernel void axpy(\n"
    "    device const float *a [[buffer(0)]],\n"
    "    device float *out [[buffer(1)]],\n"
    "    uint3 gid [[thread_position_in_grid]]) {\n"
    "    uint i = gid.x;\n"
    "    out[i] = a[i] * 2.5f + 1.0f;\n"
    "}\n";

int main(int argc, char **argv) {
    if (argc < 4) {
        fprintf(stderr, "usage: %s <rpc_bin> <inproc_lib> <entry> [shader_file] [iters]\n", argv[0]);
        return 2;
    }
    const char *rpc_bin = argv[1];
    const char *inproc_lib = argv[2];
    const char *entry = argv[3];
    size_t shader_len = 0;
    const uint8_t *shader = NULL;
    int is_metal = 0;
    if (argc >= 5 && strcmp(argv[4], "-") != 0) {
        shader = load_file(argv[4], &shader_len);
    } else {
        shader = (const uint8_t *)DEFAULT_MSL;
        shader_len = strlen(DEFAULT_MSL);
        is_metal = 1;
    }
    int iters = (argc >= 6) ? atoi(argv[5]) : 500;
    if (iters < 10) iters = 10;

    enum { N = 1024, BYTES = N * 4, GROUPS = N / 64 };
    float input[N];
    uint32_t expected[N], rpc_out[N], rpc_copy[N], ip_out[N], ip_copy[N];
    for (int i = 0; i < N; i++) {
        input[i] = (float)i * 0.25f - 128.0f;
        float y = input[i] * 2.5f + 1.0f;
        memcpy(&expected[i], &y, 4);
    }

    /* 1. Spawn stdio-pipe RPC helper. */
    int to_child[2], from_child[2];
    if (pipe(to_child) != 0 || pipe(from_child) != 0) fail("pipe");
    pid_t pid = fork();
    if (pid < 0) fail("fork");
    if (pid == 0) {
        dup2(to_child[0], STDIN_FILENO);
        dup2(from_child[1], STDOUT_FILENO);
        close(to_child[0]); close(to_child[1]);
        close(from_child[0]); close(from_child[1]);
        execl(rpc_bin, rpc_bin, (char *)NULL);
        _exit(127);
    }
    close(to_child[0]);
    close(from_child[1]);
    FILE *rpc_in = fdopen(to_child[1], "wb");
    FILE *rpc_out_f = fdopen(from_child[0], "rb");
    setvbuf(rpc_out_f, NULL, _IOFBF, 65536);
    if (!rpc_in || !rpc_out_f) fail("fdopen");

    char line[4096], hdr[512];
    rpc_expect_ok(rpc_in, rpc_out_f, "PROBE\n", NULL, 0, line, sizeof(line));
    if (is_metal) rpc_expect_ok(rpc_in, rpc_out_f, "MATH_MODE safe\n", NULL, 0, line, sizeof(line));

    snprintf(hdr, sizeof(hdr), "COMPILE 1 64 1 1 %zu %zu\n", strlen(entry), shader_len);
    uint8_t *cpay = (uint8_t *)malloc(strlen(entry) + shader_len);
    if (!cpay) fail("malloc cpay");
    memcpy(cpay, entry, strlen(entry));
    memcpy(cpay + strlen(entry), shader, shader_len);
    rpc_expect_ok(rpc_in, rpc_out_f, hdr, cpay, strlen(entry) + shader_len, line, sizeof(line));
    free(cpay);

    rpc_expect_ok(rpc_in, rpc_out_f, "ALLOC 1 4096 1\n", NULL, 0, line, sizeof(line));
    rpc_expect_ok(rpc_in, rpc_out_f, "ALLOC 2 4096 1\n", NULL, 0, line, sizeof(line));
    rpc_expect_ok(rpc_in, rpc_out_f, "ALLOC 3 4096 1\n", NULL, 0, line, sizeof(line));
    rpc_expect_ok(rpc_in, rpc_out_f, "WRITE 1 0 4096\n", input, BYTES, line, sizeof(line));
    rpc_expect_ok(rpc_in, rpc_out_f, "DISPATCH 0 0 0 1 16 1 1 2 0 0 1:0 2:0\n", NULL, 0, line, sizeof(line));

    double t0 = now_us();
    for (int i = 0; i < iters; i++) {
        rpc_expect_ok(rpc_in, rpc_out_f, "DISPATCH 0 0 0 1 16 1 1 2 0 0 1:0 2:0\n", NULL, 0, line, sizeof(line));
    }
    double rpc_disp_us = (now_us() - t0) / iters;

    rpc_expect_ok(rpc_in, rpc_out_f, "DISPATCH 0 1 0 1 16 1 1 2 0 0 1:0 2:0\n", NULL, 0, line, sizeof(line));
    char *fp = strstr(line, "\"fence\":");
    if (!fp) fail("missing async rpc fence");
    uint64_t af = strtoull(fp + 8, NULL, 10);
    snprintf(hdr, sizeof(hdr), "WAIT %" PRIu64 "\n", af);
    rpc_expect_ok(rpc_in, rpc_out_f, hdr, NULL, 0, line, sizeof(line));
    snprintf(hdr, sizeof(hdr), "COPY 0 0 3 0 2 0 %u 1 %" PRIu64 "\n", (unsigned)BYTES, af);
    rpc_expect_ok(rpc_in, rpc_out_f, hdr, NULL, 0, line, sizeof(line));

    double t1 = now_us();
    for (int i = 0; i < iters; i++) {
        rpc_expect_ok(rpc_in, rpc_out_f, "WRITE 1 0 4096\n", input, BYTES, line, sizeof(line));
        rpc_expect_ok(rpc_in, rpc_out_f, "DISPATCH 0 0 0 1 16 1 1 2 0 0 1:0 2:0\n", NULL, 0, line, sizeof(line));
        rpc_read_bytes(rpc_in, rpc_out_f, 2, BYTES, (uint8_t *)rpc_out);
    }
    double rpc_rt_us = (now_us() - t1) / iters;
    rpc_read_bytes(rpc_in, rpc_out_f, 3, BYTES, (uint8_t *)rpc_copy);

    /* RPC fail-closed checks. */
    rpc_expect_ok(rpc_in, rpc_out_f, "FREE 1\n", NULL, 0, line, sizeof(line));
    rpc_expect_err(rpc_in, rpc_out_f, "READ 1 0 4\n", "E_GPU_STALE_HANDLE");
    rpc_expect_err(rpc_in, rpc_out_f, "MATH_MODE bogus\n", "E_GPU_UNSUPPORTED");
    rpc_expect_ok(rpc_in, rpc_out_f, "FAULT queue_fault\n", NULL, 0, line, sizeof(line));
    rpc_expect_err(rpc_in, rpc_out_f, "DISPATCH 0 0 0 1 1 1 1 1 0 0 2:0\n", "E_GPU_QUEUE_FAULT");
    rpc_expect_ok(rpc_in, rpc_out_f, "FAULT device_lost\n", NULL, 0, line, sizeof(line));
    rpc_expect_err(rpc_in, rpc_out_f, "ALLOC 11 16 1\n", "E_GPU_DEVICE_LOST");
    rpc_expect_ok(rpc_in, rpc_out_f, "RECOVER\n", NULL, 0, line, sizeof(line));
    rpc_expect_ok(rpc_in, rpc_out_f, "ALLOC 11 16 1\n", NULL, 0, line, sizeof(line));
    rpc_expect_ok(rpc_in, rpc_out_f, "QUIT\n", NULL, 0, line, sizeof(line));
    fclose(rpc_in);
    fclose(rpc_out_f);
    int status = 0;
    waitpid(pid, &status, 0);

    /* 2. In-process zero-RPC shared library. */
    InprocApi api;
    load_api(&api, inproc_lib);
    char probe[4096], err[512];
    if (api.init(probe, sizeof(probe), err, sizeof(err)) != 0) fail(err);
    if (is_metal && api.math_mode("safe", err, sizeof(err)) != 0) fail(err);
    if (api.compile(1, 64, 1, 1, entry, shader, (uint32_t)shader_len, err, sizeof(err)) != 0) fail(err);
    if (api.alloc(1, BYTES, 1, err, sizeof(err)) != 0) fail(err);
    if (api.alloc(2, BYTES, 1, err, sizeof(err)) != 0) fail(err);
    if (api.alloc(3, BYTES, 1, err, sizeof(err)) != 0) fail(err);
    if (api.write(1, 0, (const uint8_t *)input, BYTES, err, sizeof(err)) != 0) fail(err);

    const uint32_t bids[2] = {1, 2};
    const uint64_t boffs[2] = {0, 0};
    SlimeGpuInprocDispatch d = {
        .indirect = 0, .async_mode = 0, .qidx = 0, .pipe_id = 1,
        .nbufs = 2, .ntexs = 0, .nwaits = 0, ._pad = 0,
        .g0 = GROUPS, .g1 = 1, .g2 = 1,
        .buf_ids = bids, .tex_ids = NULL, .buf_offs = boffs, .wait_fences = NULL,
    };
    uint64_t fence = 0, gpu_ns = 0;
    if (api.dispatch(&d, &fence, &gpu_ns, err, sizeof(err)) != 0) fail(err);

    double t2 = now_us();
    for (int i = 0; i < iters; i++) {
        if (api.dispatch(&d, &fence, &gpu_ns, err, sizeof(err)) != 0) fail(err);
    }
    double ip_disp_us = (now_us() - t2) / iters;

    d.async_mode = 1;
    if (api.dispatch(&d, &af, &gpu_ns, err, sizeof(err)) != 0) fail(err);
    int done = 0;
    if (api.poll(af, &done, &gpu_ns, err, sizeof(err)) != 0) fail(err);
    if (api.wait(af, &gpu_ns, err, sizeof(err)) != 0) fail(err);
    if (api.copy(0, 0, 3, 0, 2, 0, BYTES, &af, 1, &fence, &gpu_ns, err, sizeof(err)) != 0) fail(err);
    d.async_mode = 0;

    double t3 = now_us();
    for (int i = 0; i < iters; i++) {
        if (api.write(1, 0, (const uint8_t *)input, BYTES, err, sizeof(err)) != 0) fail(err);
        if (api.dispatch(&d, &fence, &gpu_ns, err, sizeof(err)) != 0) fail(err);
        if (api.read(2, 0, (uint8_t *)ip_out, BYTES, err, sizeof(err)) != 0) fail(err);
    }
    double ip_rt_us = (now_us() - t3) / iters;
    if (api.read(3, 0, (uint8_t *)ip_copy, BYTES, err, sizeof(err)) != 0) fail(err);

    /* Bit-for-bit parity checks. */
    if (memcmp(rpc_out, expected, BYTES) != 0) fail("rpc_out != expected");
    if (memcmp(ip_out, expected, BYTES) != 0) fail("ip_out != expected");
    if (memcmp(rpc_copy, expected, BYTES) != 0) fail("rpc_copy != expected");
    if (memcmp(ip_copy, expected, BYTES) != 0) fail("ip_copy != expected");

    /* In-process fail-closed checks. */
    if (api.free_buf(1, err, sizeof(err)) != 0) fail(err);
    if (api.read(1, 0, (uint8_t *)ip_out, 4, err, sizeof(err)) == 0 || !strstr(err, "E_GPU_STALE_HANDLE")) fail("ip stale read");
    const char *rw_err = is_metal ? "E_GPU_SHADER_INVALID" : "E_GPU_STALE_HANDLE";
    if (api.write(2, 0, NULL, 4, err, sizeof(err)) == 0 || !strstr(err, rw_err)) fail("ip null src write");
    if (api.read(2, 0, NULL, 4, err, sizeof(err)) == 0 || !strstr(err, rw_err)) fail("ip null dst read");
    if (api.math_mode("bogus", err, sizeof(err)) == 0 || !strstr(err, "E_GPU_UNSUPPORTED")) fail("ip bogus math_mode");
    if (api.fault("queue_fault", err, sizeof(err)) != 0) fail(err);
    uint32_t b2[1] = {2}; uint64_t o2[1] = {0};
    SlimeGpuInprocDispatch d_fault = d; d_fault.nbufs = 1; d_fault.buf_ids = b2; d_fault.buf_offs = o2;
    if (api.dispatch(&d_fault, &fence, &gpu_ns, err, sizeof(err)) == 0 || !strstr(err, "E_GPU_QUEUE_FAULT")) fail("ip queue_fault");
    if (api.fault("device_lost", err, sizeof(err)) != 0) fail(err);
    if (api.alloc(11, 16, 1, err, sizeof(err)) == 0 || !strstr(err, "E_GPU_DEVICE_LOST")) fail("ip device_lost");
    uint64_t ep = 0;
    if (api.recover(&ep, err, sizeof(err)) != 0 || ep < 2) fail("ip recover");
    if (api.alloc(11, 16, 1, err, sizeof(err)) != 0) fail(err);
    api.shutdown();
    dlclose(api.dl);

    printf("PARITY_OK iters=%d words=%d rpc_dispatch_us=%.2f inproc_dispatch_us=%.2f dispatch_speedup=%.2fx rpc_rt_us=%.2f inproc_rt_us=%.2f rt_speedup=%.2fx\n",
           iters, N, rpc_disp_us, ip_disp_us, rpc_disp_us / (ip_disp_us > 0.01 ? ip_disp_us : 0.01),
           rpc_rt_us, ip_rt_us, rpc_rt_us / (ip_rt_us > 0.01 ? ip_rt_us : 0.01));
    printf("PROBE %s\n", probe);
    return 0;
}
