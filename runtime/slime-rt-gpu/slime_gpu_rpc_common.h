/*
 * Shared stdio RPC, JSON escaping, command parsing, probe formatting, and slot
 * lookup helpers for Slime's direct native GPU runtimes (`slime_gpu_vulkan.c`,
 * `slime_gpu_metal.m`, `slime_gpu_d3d12.c`).
 *
 * Pure C11 header so both C11 drivers and Objective-C ARC Metal compile cleanly
 * with `-Wall -Wextra -Werror`.
 */

#ifndef SLIME_GPU_RPC_COMMON_H
#define SLIME_GPU_RPC_COMMON_H

#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "slime_gpu_rt.h"

#define SLIME_GPU_CMD_LINE_CAP 65536
#define SLIME_GPU_MAX_DISPATCH_BUFS 30u
#define SLIME_GPU_MAX_DISPATCH_TEXS 32u
#define SLIME_GPU_MAX_DISPATCH_WAITS 64u

#define SLIME_GPU_FIND_ID(arr, cap, alive_f, id_f, want) \
    do {                                                 \
        for (int _i = 0; _i < (cap); _i++) {             \
            if ((arr)[_i].alive_f && (arr)[_i].id_f == (want)) \
                return &(arr)[_i];                       \
        }                                                \
        return NULL;                                     \
    } while (0)

#define SLIME_GPU_FIND_FREE(arr, cap, alive_f, out_slot) \
    do {                                                 \
        (out_slot) = -1;                                 \
        for (int _i = 0; _i < (cap); _i++) {             \
            if (!(arr)[_i].alive_f) { (out_slot) = _i; break; } \
        }                                                \
    } while (0)

typedef struct {
    const char *backend;
    const char *device_name;
    const char *vendor;
    uint32_t vendor_id;
    uint32_t device_id;
    const char *architecture;
    const char *driver_version;
    const char *device_class;
    uint64_t epoch;
    uint64_t max_buffer_bytes;
    uint64_t max_workgroup_storage_bytes;
    uint64_t max_workgroup_x;
    uint64_t max_workgroup_y;
    uint64_t max_workgroup_z;
    uint32_t max_queues;
    uint32_t subgroup_size;
    const char *features_json;
} SlimeGpuProbe;

typedef struct {
    int indirect;
    int async_mode;
    uint32_t qidx;
    uint32_t pipe_id;
    uint64_t g0, g1, g2;
    uint32_t nbufs;
    uint32_t ntexs;
    uint32_t nwaits;
    uint32_t buf_ids[SLIME_GPU_MAX_DISPATCH_BUFS];
    uint64_t buf_offs[SLIME_GPU_MAX_DISPATCH_BUFS];
    uint32_t tex_ids[SLIME_GPU_MAX_DISPATCH_TEXS];
    uint64_t wait_fences[SLIME_GPU_MAX_DISPATCH_WAITS];
} SlimeGpuDispatch;

static inline void slime_gpu_reply_err(const char *code, const char *msg) {
    fputs("ERR ", stdout);
    fputs(code, stdout);
    putchar(' ');
    for (const unsigned char *p = (const unsigned char *)msg; *p; p++) {
        putchar((*p == '\n' || *p == '\r') ? ' ' : (int)*p);
    }
    putchar('\n');
    fflush(stdout);
}

static inline int slime_gpu_read_exact(void *dst, size_t n) {
    uint8_t *p = (uint8_t *)dst;
    size_t got = 0;
    while (got < n) {
        size_t r = fread(p + got, 1, n - got, stdin);
        if (r == 0) return 0;
        got += r;
    }
    return 1;
}

static inline uint8_t *slime_gpu_read_bytes(size_t n) {
    if (n == 0) return NULL;
    uint8_t *buf = (uint8_t *)malloc(n);
    if (!buf || !slime_gpu_read_exact(buf, n)) {
        free(buf);
        return NULL;
    }
    return buf;
}

static inline char *slime_gpu_read_cstr(size_t n) {
    if (n == SIZE_MAX) return NULL;
    char *buf = (char *)calloc(1, n + 1u);
    if (!buf || (n > 0 && !slime_gpu_read_exact(buf, n))) {
        free(buf);
        return NULL;
    }
    return buf;
}

static inline void slime_gpu_json_escape_print(const char *s) {
    for (const unsigned char *p = (const unsigned char *)s; *p; p++) {
        if (*p == '"' || *p == '\\') { putchar('\\'); putchar(*p); }
        else if (*p == '\n') fputs("\\n", stdout);
        else if (*p == '\r') fputs("\\r", stdout);
        else if (*p < 0x20u) printf("\\u%04x", *p);
        else putchar(*p);
    }
}

static inline const char *slime_gpu_vendor_name(uint32_t vendor_id) {
    switch (vendor_id) {
        case 0x10deu: return "NVIDIA";
        case 0x1002u: return "AMD";
        case 0x8086u: return "Intel";
        case 0x106bu: return "Apple";
        case 0x10005u: return "Mesa";
        default: return "Unknown";
    }
}

/* Returns 1 on parsed command, 0 on EOF, -1 when an oversized line was rejected. */
static inline int slime_gpu_read_cmd(char *line, size_t cap, char cmd[64]) {
    while (fgets(line, (int)cap, stdin)) {
        size_t len = strlen(line);
        if (len == cap - 1u && line[len - 1u] != '\n') {
            int ch;
            while ((ch = fgetc(stdin)) != '\n' && ch != EOF) {}
            slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED,
                                "command line exceeds 65536-byte protocol limit");
            return -1;
        }
        cmd[0] = '\0';
        if (sscanf(line, "%63s", cmd) == 1) return 1;
    }
    return 0;
}

static inline void slime_gpu_handle_fault(const char *line, int *inject_fault, int *device_lost) {
    char mode[64] = {0};
    if (sscanf(line, "%*s %63s", mode) == 1) {
        if (inject_fault && strcmp(mode, "queue_fault") == 0) *inject_fault = 1;
        else if (strcmp(mode, "device_lost") == 0) *device_lost = 1;
        else if (strcmp(mode, "clear") == 0) {
            if (inject_fault) *inject_fault = 0;
            *device_lost = 0;
        }
    }
    puts("OK fault_updated");
    fflush(stdout);
}

static inline void slime_gpu_print_probe_json(const SlimeGpuProbe *p) {
    fputs("OK {\"backend\":\"", stdout);
    slime_gpu_json_escape_print(p->backend);
    fputs("\",\"device_name\":\"", stdout);
    slime_gpu_json_escape_print(p->device_name);
    printf("\",\"vendor\":\"%s\",\"vendor_id\":%u,\"device_id\":%u,"
           "\"architecture\":\"%s\",\"driver_version\":\"%s\",\"device_class\":\"%s\","
           "\"epoch\":%" PRIu64 ","
           "\"max_buffer_bytes\":%" PRIu64 ",\"max_workgroup_storage_bytes\":%" PRIu64 ","
           "\"max_workgroup_x\":%" PRIu64 ",\"max_workgroup_y\":%" PRIu64 ",\"max_workgroup_z\":%" PRIu64 ","
           "\"max_queues\":%u,\"subgroup_size\":%u,\"features\":[%s]}\n",
           p->vendor, p->vendor_id, p->device_id, p->architecture, p->driver_version,
           p->device_class, p->epoch, p->max_buffer_bytes, p->max_workgroup_storage_bytes,
           p->max_workgroup_x, p->max_workgroup_y, p->max_workgroup_z,
           p->max_queues, p->subgroup_size, p->features_json);
    fflush(stdout);
}

static inline int slime_gpu_parse_dispatch(
    const char *args,
    uint32_t max_queues,
    uint32_t max_bufs,
    uint32_t max_texs,
    SlimeGpuDispatch *out
) {
    char *p = (char *)args;
    out->indirect = (int)strtol(p, &p, 10);
    out->async_mode = (int)strtol(p, &p, 10);
    out->qidx = (uint32_t)strtoul(p, &p, 10);
    out->pipe_id = (uint32_t)strtoul(p, &p, 10);
    out->g0 = strtoull(p, &p, 10);
    out->g1 = strtoull(p, &p, 10);
    out->g2 = strtoull(p, &p, 10);
    out->nbufs = (uint32_t)strtoul(p, &p, 10);
    out->ntexs = (uint32_t)strtoul(p, &p, 10);
    out->nwaits = (uint32_t)strtoul(p, &p, 10);
    if (out->ntexs > max_texs) {
        slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED,
                            max_texs == 0
                                ? "storage textures are not supported on the Vulkan runtime"
                                : "texture binding count exceeds runtime limit");
        return 0;
    }
    if (out->nbufs > max_bufs) {
        slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "buffer binding count exceeds runtime limit");
        return 0;
    }
    if (out->nwaits > SLIME_GPU_MAX_DISPATCH_WAITS) {
        slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "wait fence count exceeds runtime limit (64)");
        return 0;
    }
    if (out->qidx >= max_queues) {
        slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "queue index exceeds runtime queue count");
        return 0;
    }
    for (uint32_t i = 0; i < out->nbufs; i++) {
        out->buf_ids[i] = (uint32_t)strtoul(p, &p, 10);
        if (*p == ':') p++;
        out->buf_offs[i] = strtoull(p, &p, 10);
    }
    for (uint32_t i = 0; i < out->ntexs; i++) out->tex_ids[i] = (uint32_t)strtoul(p, &p, 10);
    for (uint32_t i = 0; i < out->nwaits; i++) out->wait_fences[i] = strtoull(p, &p, 10);
    return 1;
}

static inline int slime_gpu_stub_main(const char *unsupported_msg) {
    char line[4096];
    char cmd[64];
    int rc;
    while ((rc = slime_gpu_read_cmd(line, sizeof(line), cmd)) != 0) {
        if (rc < 0) continue;
        if (strcmp(cmd, "QUIT") == 0) {
            puts("OK bye");
            fflush(stdout);
            return 0;
        }
        slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, unsupported_msg);
    }
    return 0;
}

#endif /* SLIME_GPU_RPC_COMMON_H */
