/* Shared RPC/in-process reply, JSON escaping, parsing, and slot helpers
 * for Slime's direct native GPU runtimes (Vulkan, Metal, D3D12). Pure C11. */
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

#define SLIME_GPU_FIND_ID(arr, cap, alive_f, id_f, want) do { for (int _i = 0; _i < (cap); _i++) if ((arr)[_i].alive_f && (arr)[_i].id_f == (want)) return &(arr)[_i]; return NULL; } while (0)
#define SLIME_GPU_FIND_FREE(arr, cap, alive_f, out_slot) do { (out_slot) = -1; for (int _i = 0; _i < (cap); _i++) if (!(arr)[_i].alive_f) { (out_slot) = _i; break; } } while (0)

typedef struct {
    const char *backend, *device_name, *vendor, *architecture, *driver_version, *device_class, *features_json;
    uint32_t vendor_id, device_id, max_queues, subgroup_size;
    uint64_t epoch, max_buffer_bytes, max_workgroup_storage_bytes, max_workgroup_x, max_workgroup_y, max_workgroup_z;
} SlimeGpuProbe;

typedef struct {
    int indirect, async_mode;
    uint32_t qidx, pipe_id, nbufs, ntexs, nwaits;
    uint64_t g0, g1, g2, buf_offs[SLIME_GPU_MAX_DISPATCH_BUFS], wait_fences[SLIME_GPU_MAX_DISPATCH_WAITS];
    uint32_t buf_ids[SLIME_GPU_MAX_DISPATCH_BUFS], tex_ids[SLIME_GPU_MAX_DISPATCH_TEXS];
} SlimeGpuDispatch;

static int g_rt_inproc = 0, g_rt_had_err = 0;
static char *g_rt_err_buf = NULL, *g_rt_probe_buf = NULL;
static size_t g_rt_err_cap = 0, g_rt_probe_cap = 0;

static inline void slime_gpu_begin_inproc(char *err, size_t ecap) {
    g_rt_inproc = 1; g_rt_had_err = 0; g_rt_err_buf = err; g_rt_err_cap = ecap;
    if (err && ecap) err[0] = '\0';
}
static inline int slime_gpu_end_inproc(void) { g_rt_err_buf = NULL; g_rt_err_cap = 0; return g_rt_had_err ? -1 : 0; }
static inline void slime_gpu_reply_err(const char *code, const char *msg) {
    g_rt_had_err = 1;
    if (g_rt_inproc) {
        if (g_rt_err_buf && g_rt_err_cap) {
            snprintf(g_rt_err_buf, g_rt_err_cap, "%s %s", code, msg ? msg : "");
            for (char *q = g_rt_err_buf; *q; q++) if (*q == '\n' || *q == '\r') *q = ' ';
        }
        return;
    }
    fputs("ERR ", stdout); fputs(code, stdout); putchar(' ');
    for (const unsigned char *p = (const unsigned char *)(msg ? msg : ""); *p; p++)
        putchar((*p == '\n' || *p == '\r') ? ' ' : (int)*p);
    putchar('\n'); fflush(stdout);
}
static inline int slime_gpu_read_exact(void *dst, size_t n) {
    uint8_t *p = (uint8_t *)dst; size_t got = 0;
    while (got < n) { size_t r = fread(p + got, 1, n - got, stdin); if (r == 0) return 0; got += r; }
    return 1;
}
static inline uint8_t *slime_gpu_read_bytes(size_t n) {
    if (n == 0) return NULL;
    uint8_t *buf = (uint8_t *)malloc(n);
    if (!buf || !slime_gpu_read_exact(buf, n)) { free(buf); return NULL; }
    return buf;
}
static inline char *slime_gpu_read_cstr(size_t n) {
    if (n == SIZE_MAX) return NULL;
    char *buf = (char *)calloc(1, n + 1u);
    if (!buf || (n > 0 && !slime_gpu_read_exact(buf, n))) { free(buf); return NULL; }
    return buf;
}
static inline void slime_gpu_json_escape_buf(const char *s, char *out, size_t cap) {
    size_t pos = 0;
    for (const unsigned char *p = (const unsigned char *)(s ? s : ""); *p && pos + 6 < cap; p++) {
        if (*p == '"' || *p == '\\') { out[pos++] = '\\'; out[pos++] = (char)*p; }
        else if (*p == '\n') { out[pos++] = '\\'; out[pos++] = 'n'; }
        else if (*p == '\r') { out[pos++] = '\\'; out[pos++] = 'r'; }
        else if (*p < 0x20u) pos += (size_t)snprintf(out + pos, cap - pos, "\\u%04x", *p);
        else out[pos++] = (char)*p;
    }
    if (cap) out[pos < cap ? pos : cap - 1] = '\0';
}
static inline const char *slime_gpu_vendor_name(uint32_t vendor_id) {
    switch (vendor_id) {
        case 0x10deu: return "NVIDIA"; case 0x1002u: return "AMD"; case 0x8086u: return "Intel";
        case 0x106bu: return "Apple"; case 0x10005u: return "Mesa"; default: return "Unknown";
    }
}
static inline int slime_gpu_read_cmd(char *line, size_t cap, char cmd[64]) {
    while (fgets(line, (int)cap, stdin)) {
        size_t len = strlen(line);
        if (len == cap - 1u && line[len - 1u] != '\n') {
            int ch; while ((ch = fgetc(stdin)) != '\n' && ch != EOF) {}
            slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "command line exceeds 65536-byte protocol limit");
            return -1;
        }
        cmd[0] = '\0';
        if (sscanf(line, "%63s", cmd) == 1) return 1;
    }
    return 0;
}
static inline int slime_gpu_parse_math_mode(const char *m, int *out) {
    if (!m) return 0;
    if (strcmp(m, "default") == 0) { *out = 0; return 1; }
    if (strcmp(m, "strict") == 0) { *out = 1; return 1; }
    if (strcmp(m, "safe") == 0) { *out = 2; return 1; }
    if (strcmp(m, "fast") == 0) { *out = 3; return 1; }
    return 0;
}
static inline int slime_gpu_parse_tex_fmt_code(const char *s, uint32_t *bpp) {
    if (!s) return -1;
    if (strcmp(s, "r32uint") == 0) { if (bpp) *bpp = 4; return 0; }
    if (strcmp(s, "r32sint") == 0) { if (bpp) *bpp = 4; return 1; }
    if (strcmp(s, "r32float") == 0) { if (bpp) *bpp = 4; return 2; }
    if (strcmp(s, "rgba8unorm") == 0) { if (bpp) *bpp = 4; return 3; }
    if (strcmp(s, "rgba32float") == 0) { if (bpp) *bpp = 16; return 4; }
    return -1;
}
static inline int slime_gpu_check_tex_bytes(uint32_t w, uint32_t h, uint32_t bpp, uint64_t *out) {
    uint64_t px = (uint64_t)w * (uint64_t)h;
    if (!w || !h || !bpp || px > UINT64_MAX / (uint64_t)bpp) return 0;
    if (out) *out = px * (uint64_t)bpp;
    return 1;
}
static inline int slime_gpu_check_out_buf(uint64_t total, uint8_t *dst, uint64_t cap, uint64_t *out_len) {
    if (!g_rt_inproc) return 1;
    if (out_len) *out_len = total;
    if (cap < total || (total > 0 && !dst)) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "output buffer too small or null"); return 0; }
    return 1;
}
static inline void slime_gpu_apply_fault(const char *mode, int *inject_fault, int *device_lost) {
    if (!mode) return;
    if (inject_fault && strcmp(mode, "queue_fault") == 0) *inject_fault = 1;
    else if (strcmp(mode, "device_lost") == 0) *device_lost = 1;
    else if (strcmp(mode, "clear") == 0) { if (inject_fault) *inject_fault = 0; *device_lost = 0; }
}
static inline void slime_gpu_handle_fault(const char *line, int *inject_fault, int *device_lost) {
    char mode[64] = {0};
    if (sscanf(line, "%*s %63s", mode) == 1) slime_gpu_apply_fault(mode, inject_fault, device_lost);
    puts("OK fault_updated"); fflush(stdout);
}
static inline void slime_gpu_print_probe_json(const SlimeGpuProbe *p) {
    char esc_b[64], esc_n[512], json[2048];
    slime_gpu_json_escape_buf(p->backend, esc_b, sizeof(esc_b));
    slime_gpu_json_escape_buf(p->device_name, esc_n, sizeof(esc_n));
    snprintf(json, sizeof(json),
             "{\"backend\":\"%s\",\"device_name\":\"%s\",\"vendor\":\"%s\",\"vendor_id\":%u,\"device_id\":%u,"
             "\"architecture\":\"%s\",\"driver_version\":\"%s\",\"device_class\":\"%s\","
             "\"epoch\":%" PRIu64 ",\"max_buffer_bytes\":%" PRIu64 ",\"max_workgroup_storage_bytes\":%" PRIu64 ","
             "\"max_workgroup_x\":%" PRIu64 ",\"max_workgroup_y\":%" PRIu64 ",\"max_workgroup_z\":%" PRIu64 ","
             "\"max_queues\":%u,\"subgroup_size\":%u,\"features\":[%s]}",
             esc_b, esc_n, p->vendor, p->vendor_id, p->device_id, p->architecture, p->driver_version, p->device_class,
             p->epoch, p->max_buffer_bytes, p->max_workgroup_storage_bytes,
             p->max_workgroup_x, p->max_workgroup_y, p->max_workgroup_z, p->max_queues, p->subgroup_size, p->features_json);
    if (g_rt_inproc) { if (g_rt_probe_buf && g_rt_probe_cap) snprintf(g_rt_probe_buf, g_rt_probe_cap, "%s", json); return; }
    printf("OK %s\n", json); fflush(stdout);
}
static inline int slime_gpu_validate_dispatch(const SlimeGpuDispatch *d, uint32_t max_queues, uint32_t max_bufs, uint32_t max_texs) {
    if (d->ntexs > max_texs) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, max_texs == 0 ? "storage textures are not supported on this GPU runtime" : "texture binding count exceeds runtime limit"); return 0; }
    if (d->nbufs > max_bufs) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "buffer binding count exceeds runtime limit"); return 0; }
    if (d->nwaits > SLIME_GPU_MAX_DISPATCH_WAITS) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "wait fence count exceeds runtime limit (64)"); return 0; }
    if (d->qidx >= max_queues) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "queue index exceeds runtime queue count"); return 0; }
    return 1;
}
static inline int slime_gpu_parse_dispatch(const char *args, uint32_t max_queues, uint32_t max_bufs, uint32_t max_texs, SlimeGpuDispatch *out) {
    char *p = (char *)args;
    out->indirect = (int)strtol(p, &p, 10); out->async_mode = (int)strtol(p, &p, 10);
    out->qidx = (uint32_t)strtoul(p, &p, 10); out->pipe_id = (uint32_t)strtoul(p, &p, 10);
    out->g0 = strtoull(p, &p, 10); out->g1 = strtoull(p, &p, 10); out->g2 = strtoull(p, &p, 10);
    out->nbufs = (uint32_t)strtoul(p, &p, 10); out->ntexs = (uint32_t)strtoul(p, &p, 10); out->nwaits = (uint32_t)strtoul(p, &p, 10);
    if (!slime_gpu_validate_dispatch(out, max_queues, max_bufs, max_texs)) return 0;
    for (uint32_t i = 0; i < out->nbufs; i++) { out->buf_ids[i] = (uint32_t)strtoul(p, &p, 10); if (*p == ':') p++; out->buf_offs[i] = strtoull(p, &p, 10); }
    for (uint32_t i = 0; i < out->ntexs; i++) out->tex_ids[i] = (uint32_t)strtoul(p, &p, 10);
    for (uint32_t i = 0; i < out->nwaits; i++) out->wait_fences[i] = strtoull(p, &p, 10);
    return 1;
}
static inline int slime_gpu_fill_dispatch(const SlimeGpuInprocDispatch *in, uint32_t max_queues, uint32_t max_bufs, uint32_t max_texs, SlimeGpuDispatch *out) {
    if (!in) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "null dispatch"); return 0; }
    out->indirect = (int)in->indirect; out->async_mode = (int)in->async_mode;
    out->qidx = in->qidx; out->pipe_id = in->pipe_id; out->g0 = in->g0; out->g1 = in->g1; out->g2 = in->g2;
    out->nbufs = in->nbufs; out->ntexs = in->ntexs; out->nwaits = in->nwaits;
    if (!slime_gpu_validate_dispatch(out, max_queues, max_bufs, max_texs)) return 0;
    if (in->nbufs && (!in->buf_ids || !in->buf_offs)) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "null buffer binding"); return 0; }
    if (in->ntexs && !in->tex_ids) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "null texture binding"); return 0; }
    if (in->nwaits && !in->wait_fences) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "null wait fence"); return 0; }
    for (uint32_t i = 0; i < in->nbufs; i++) { out->buf_ids[i] = in->buf_ids[i]; out->buf_offs[i] = in->buf_offs[i]; }
    for (uint32_t i = 0; i < in->ntexs; i++) out->tex_ids[i] = in->tex_ids[i];
    for (uint32_t i = 0; i < in->nwaits; i++) out->wait_fences[i] = in->wait_fences[i];
    return 1;
}
static inline int slime_gpu_stub_err(const char *msg, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, msg); return slime_gpu_end_inproc(); }
static inline int slime_gpu_stub_main(const char *unsupported_msg) {
    char line[4096], cmd[64]; int rc;
    while ((rc = slime_gpu_read_cmd(line, sizeof(line), cmd)) != 0) {
        if (rc < 0) continue;
        if (strcmp(cmd, "QUIT") == 0) { puts("OK bye"); fflush(stdout); return 0; }
        slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, unsupported_msg);
    }
    return 0;
}
#define SLIME_GPU_INPROC_STUBS(msg) \
    SLIME_GPU_EXPORT int slime_gpu_inproc_init(char *p, size_t pc, char *e, size_t ec) { (void)p; (void)pc; return slime_gpu_stub_err(msg, e, ec); } \
    SLIME_GPU_EXPORT void slime_gpu_inproc_shutdown(void) {} \
    SLIME_GPU_EXPORT int slime_gpu_inproc_math_mode(const char *m, char *e, size_t ec) { (void)m; return slime_gpu_stub_err(msg, e, ec); } \
    SLIME_GPU_EXPORT int slime_gpu_inproc_fault(const char *m, char *e, size_t ec) { (void)m; return slime_gpu_stub_err(msg, e, ec); } \
    SLIME_GPU_EXPORT int slime_gpu_inproc_recover(uint64_t *ep, char *e, size_t ec) { (void)ep; return slime_gpu_stub_err(msg, e, ec); } \
    SLIME_GPU_EXPORT int slime_gpu_inproc_alloc(uint32_t id, uint64_t b, uint32_t u, char *e, size_t ec) { (void)id; (void)b; (void)u; return slime_gpu_stub_err(msg, e, ec); } \
    SLIME_GPU_EXPORT int slime_gpu_inproc_free(uint32_t id, char *e, size_t ec) { (void)id; return slime_gpu_stub_err(msg, e, ec); } \
    SLIME_GPU_EXPORT int slime_gpu_inproc_write(uint32_t id, uint64_t o, const uint8_t *s, uint64_t l, char *e, size_t ec) { (void)id; (void)o; (void)s; (void)l; return slime_gpu_stub_err(msg, e, ec); } \
    SLIME_GPU_EXPORT int slime_gpu_inproc_read(uint32_t id, uint64_t o, uint8_t *d, uint64_t l, char *e, size_t ec) { (void)id; (void)o; (void)d; (void)l; return slime_gpu_stub_err(msg, e, ec); } \
    SLIME_GPU_EXPORT int slime_gpu_inproc_compile(uint32_t p, uint32_t x, uint32_t y, uint32_t z, const char *en, const uint8_t *s, uint32_t sl, char *e, size_t ec) { (void)p; (void)x; (void)y; (void)z; (void)en; (void)s; (void)sl; return slime_gpu_stub_err(msg, e, ec); } \
    SLIME_GPU_EXPORT int slime_gpu_inproc_dispatch(const SlimeGpuInprocDispatch *d, uint64_t *f, uint64_t *n, char *e, size_t ec) { (void)d; (void)f; (void)n; return slime_gpu_stub_err(msg, e, ec); } \
    SLIME_GPU_EXPORT int slime_gpu_inproc_copy(uint32_t q, int a, uint32_t di, uint64_t doff, uint32_t si, uint64_t soff, uint64_t l, const uint64_t *w, uint32_t nw, uint64_t *f, uint64_t *n, char *e, size_t ec) { (void)q; (void)a; (void)di; (void)doff; (void)si; (void)soff; (void)l; (void)w; (void)nw; (void)f; (void)n; return slime_gpu_stub_err(msg, e, ec); } \
    SLIME_GPU_EXPORT int slime_gpu_inproc_poll(uint64_t f, int *dn, uint64_t *n, char *e, size_t ec) { (void)f; (void)dn; (void)n; return slime_gpu_stub_err(msg, e, ec); } \
    SLIME_GPU_EXPORT int slime_gpu_inproc_wait(uint64_t f, uint64_t *n, char *e, size_t ec) { (void)f; (void)n; return slime_gpu_stub_err(msg, e, ec); } \
    SLIME_GPU_EXPORT int slime_gpu_inproc_create_tex(uint32_t id, uint32_t w, uint32_t h, const char *fmt, char *e, size_t ec) { (void)id; (void)w; (void)h; (void)fmt; return slime_gpu_stub_err(msg, e, ec); } \
    SLIME_GPU_EXPORT int slime_gpu_inproc_read_tex(uint32_t id, uint8_t *dst, uint64_t cap, uint64_t *ol, char *e, size_t ec) { (void)id; (void)dst; (void)cap; (void)ol; return slime_gpu_stub_err(msg, e, ec); } \
    SLIME_GPU_EXPORT int slime_gpu_inproc_render_quad(uint32_t w, uint32_t h, const char *vs, const char *fs, const uint8_t *s, uint32_t sl, uint8_t *dst, uint64_t cap, uint64_t *ol, char *e, size_t ec) { (void)w; (void)h; (void)vs; (void)fs; (void)s; (void)sl; (void)dst; (void)cap; (void)ol; return slime_gpu_stub_err(msg, e, ec); }
#endif /* SLIME_GPU_RPC_COMMON_H */
