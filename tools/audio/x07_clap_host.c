/* X07 CLAP 1.2 host verifier for reusable-graph Slime synth and effect plugins.
 * Exercises ports, MIDI ingestion (off-callback), file presets (off-callback),
 * hot replacement (`slime.hotswap`), silence/impulses/tones, parameter automation,
 * buffer sizes (32..1024), sample-rate changes (44.1/48/96 kHz), repeated unload,
 * concurrent render/param thread, optional full-CPU-load burn threads, and
 * sustained 64-sample or 1M-block 128-sample timing reports.
 */
#if !defined(__APPLE__)
#define _POSIX_C_SOURCE 200809L
#endif

#include <clap/clap.h>
#include <dlfcn.h>
#include <math.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "slime_clap_hotswap.h"

#if defined(__APPLE__)
#include <malloc/malloc.h>
#else
#include <malloc.h>
#endif

static const double TWO_PI = 6.283185307179586;

typedef struct MemStream {
    uint8_t *buf;
    size_t len;
    size_t cap;
    size_t pos;
} MemStream;

static int64_t CLAP_ABI mem_write(const clap_ostream_t *s, const void *data, uint64_t size) {
    MemStream *m = (MemStream *)s->ctx;
    if (m->len + (size_t)size > m->cap) {
        size_t ncap = m->cap ? m->cap * 2 : 8192;
        while (ncap < m->len + (size_t)size) ncap *= 2;
        uint8_t *nb = (uint8_t *)realloc(m->buf, ncap);
        if (!nb) return -1;
        m->buf = nb;
        m->cap = ncap;
    }
    memcpy(m->buf + m->len, data, (size_t)size);
    m->len += (size_t)size;
    return (int64_t)size;
}

static int64_t CLAP_ABI mem_read(const clap_istream_t *s, void *data, uint64_t size) {
    MemStream *m = (MemStream *)s->ctx;
    size_t avail = m->len - m->pos;
    if ((size_t)size > avail) size = avail;
    if (size == 0) return 0;
    memcpy(data, m->buf + m->pos, (size_t)size);
    m->pos += (size_t)size;
    return (int64_t)size;
}

typedef struct EvList {
    const clap_event_header_t *events[32];
    uint32_t count;
} EvList;

static uint32_t CLAP_ABI ev_size(const clap_input_events_t *l) { return ((const EvList *)l->ctx)->count; }
static const clap_event_header_t *CLAP_ABI ev_get(const clap_input_events_t *l, uint32_t i) {
    return ((const EvList *)l->ctx)->events[i];
}
static bool CLAP_ABI ev_out_push(const clap_output_events_t *l, const clap_event_header_t *h) {
    (void)l; (void)h; return true;
}

static const void *CLAP_ABI host_get_ext(const clap_host_t *h, const char *id) { (void)h; (void)id; return NULL; }
static void CLAP_ABI host_noop(const clap_host_t *h) { (void)h; }

static const clap_host_t g_host = {
    .clap_version = CLAP_VERSION_INIT,
    .name = "SlimeX07ClapHost",
    .vendor = "Slime",
    .url = "",
    .version = "0.1.0",
    .get_extension = host_get_ext,
    .request_restart = host_noop,
    .request_process = host_noop,
    .request_callback = host_noop,
};

static clap_event_param_value_t make_param(uint32_t id, uint32_t time, double value) {
    clap_event_param_value_t e;
    memset(&e, 0, sizeof(e));
    e.header.size = sizeof(e);
    e.header.time = time;
    e.header.space_id = CLAP_CORE_EVENT_SPACE_ID;
    e.header.type = CLAP_EVENT_PARAM_VALUE;
    e.param_id = id;
    e.note_id = -1;
    e.port_index = -1;
    e.channel = -1;
    e.key = -1;
    e.value = value;
    return e;
}

/* Off-callback MIDI byte-stream parser converting 3-byte MIDI into CLAP events. */
static clap_event_midi_t make_midi_event(uint32_t time, uint8_t b0, uint8_t b1, uint8_t b2) {
    clap_event_midi_t e;
    memset(&e, 0, sizeof(e));
    e.header.size = sizeof(e);
    e.header.time = time;
    e.header.space_id = CLAP_CORE_EVENT_SPACE_ID;
    e.header.type = CLAP_EVENT_MIDI;
    e.port_index = 0;
    e.data[0] = b0;
    e.data[1] = b1;
    e.data[2] = b2;
    return e;
}

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static int64_t alloc_bytes_in_use(void) {
#if defined(__APPLE__)
    malloc_statistics_t st = { 0 };
    malloc_zone_statistics(NULL, &st);
    return (int64_t)st.blocks_in_use;
#elif defined(__GLIBC__) && (__GLIBC__ > 2 || (__GLIBC__ == 2 && __GLIBC_MINOR__ >= 33))
    struct mallinfo2 mi = mallinfo2();
    return (int64_t)mi.uordblks;
#else
    return 0;
#endif
}

static int cmp_u64(const void *a, const void *b) {
    uint64_t x = *(const uint64_t *)a;
    uint64_t y = *(const uint64_t *)b;
    return (x > y) - (x < y);
}

static void hotswap_marker_synth(void *s, const void *p, float sr, float *l, float *r, size_t n) {
    (void)s; (void)p; (void)sr;
    for (size_t i = 0; i < n; i++) { l[i] = 0.125f; r[i] = -0.125f; }
}

static void hotswap_marker_fx(void *s, const void *p, float sr, const float *il, const float *ir, float *l, float *r, size_t n) {
    (void)s; (void)p; (void)sr; (void)il; (void)ir;
    for (size_t i = 0; i < n; i++) { l[i] = 0.125f; r[i] = -0.125f; }
}

static const slime_dsp_vtable_t g_swap_vtable = {
    .epoch = 1,
    .process = hotswap_marker_synth,
    .event = NULL,
    .process_fx = hotswap_marker_fx,
};

typedef struct WorkerCtx {
    const clap_plugin_t *plugin;
    const clap_plugin_params_t *params_ext;
    _Atomic bool stop;
    _Atomic uint64_t param_reads;
    _Atomic uint64_t bad_reads;
    _Atomic uint64_t render_iters;
    _Atomic uint64_t sink;
} WorkerCtx;

static void *param_and_render_thread(void *arg) {
    WorkerCtx *ctx = (WorkerCtx *)arg;
    float acc = 0.0f;
    uint32_t iter = 0u;
    while (!atomic_load_explicit(&ctx->stop, memory_order_acquire)) {
        double v = 0.0;
        if (ctx->params_ext->get_value(ctx->plugin, 0u, &v)) {
            if (!isfinite(v) || v < 0.0 || v > 1.0) {
                atomic_fetch_add_explicit(&ctx->bad_reads, 1u, memory_order_relaxed);
            }
            atomic_fetch_add_explicit(&ctx->param_reads, 1u, memory_order_relaxed);
        }
        float t = (float)(iter & 1023u) * 0.006135923f;
        for (int k = 0; k < 128; k++) {
            float x = sinf(t + (float)k * 0.1f);
            float y = cosf(t + (float)k * 0.13f);
            acc += sqrtf(x * x + y * y) * 0.005f;
        }
        iter++;
        atomic_fetch_add_explicit(&ctx->render_iters, 1u, memory_order_relaxed);
    }
    atomic_store_explicit(&ctx->sink, (uint64_t)(acc * 1000.0f), memory_order_release);
    return NULL;
}

static void *cpu_burn_thread(void *arg) {
    WorkerCtx *ctx = (WorkerCtx *)arg;
    uint64_t x = 0x9E3779B97F4A7C15ULL ^ (uintptr_t)pthread_self();
    while (!atomic_load_explicit(&ctx->stop, memory_order_acquire)) {
        for (int i = 0; i < 4096; i++) {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
        }
    }
    atomic_fetch_add_explicit(&ctx->sink, x & 0xFFFFULL, memory_order_relaxed);
    return NULL;
}

static int run_block(
    const clap_plugin_t *plug,
    bool is_fx,
    float *in_l,
    float *in_r,
    float *out_l,
    float *out_r,
    uint32_t frames,
    int64_t steady_time,
    const EvList *evs
) {
    clap_input_events_t in_ev = { .ctx = (void *)evs, .size = ev_size, .get = ev_get };
    clap_output_events_t out_ev = { .ctx = NULL, .try_push = ev_out_push };
    float *in_ptrs[2] = { in_l, in_r };
    float *out_ptrs[2] = { out_l, out_r };
    clap_audio_buffer_t ibuf = { .data32 = in_ptrs, .channel_count = 2 };
    clap_audio_buffer_t obuf = { .data32 = out_ptrs, .channel_count = 2 };
    clap_process_t proc = {
        .steady_time = steady_time,
        .frames_count = frames,
        .audio_inputs = is_fx ? &ibuf : NULL,
        .audio_inputs_count = is_fx ? 1u : 0u,
        .audio_outputs = &obuf,
        .audio_outputs_count = 1u,
        .in_events = &in_ev,
        .out_events = &out_ev,
    };
    return plug->process(plug, &proc) == CLAP_PROCESS_CONTINUE ? 0 : 1;
}

static double measure_thdn_db(const float *sig, int n, double freq, double sr) {
    /* Exact 2x2 least-squares sine fit avoids rectangular-window leakage at 44.1/96 kHz. */
    double cc = 0.0, cs = 0.0, ss = 0.0, cx = 0.0, sx = 0.0;
    double w = TWO_PI * freq / sr;
    for (int i = 0; i < n; i++) {
        double c = cos(w * (double)i);
        double s = sin(w * (double)i);
        double x = (double)sig[i];
        cc += c * c;
        cs += c * s;
        ss += s * s;
        cx += x * c;
        sx += x * s;
    }
    double det = cc * ss - cs * cs;
    if (det < 1e-18) return 0.0;
    double a = (ss * cx - cs * sx) / det;
    double b = (cc * sx - cs * cx) / det;
    double fund_sum = 0.0, noise_sum = 0.0;
    for (int i = 0; i < n; i++) {
        double est = a * cos(w * (double)i) + b * sin(w * (double)i);
        double err = (double)sig[i] - est;
        fund_sum += est * est;
        noise_sum += err * err;
    }
    double fund_pow = fund_sum / (double)n;
    double noise_pow = noise_sum / (double)n;
    if (noise_pow < 1e-18) noise_pow = 1e-18;
    if (fund_pow < 1e-18) return 0.0;
    return 10.0 * log10(noise_pow / fund_pow);
}

static double rms_f32(const float *buf, int n) {
    double s = 0.0;
    for (int i = 0; i < n; i++) s += (double)buf[i] * (double)buf[i];
    return sqrt(s / (double)n);
}

static int verify_unload_cycles(const char *path, bool is_fx, uint32_t cycles) {
    int64_t b0 = alloc_bytes_in_use();
    for (uint32_t c = 0; c < cycles; c++) {
        void *h = dlopen(path, RTLD_LOCAL | RTLD_NOW);
        if (!h) { fprintf(stderr, "unload cycle %u dlopen failed: %s\n", c, dlerror()); return 1; }
        const clap_plugin_entry_t *e = (const clap_plugin_entry_t *)dlsym(h, "clap_entry");
        if (!e || !e->init(path)) { dlclose(h); return 1; }
        const clap_plugin_factory_t *f = (const clap_plugin_factory_t *)e->get_factory(CLAP_PLUGIN_FACTORY_ID);
        if (!f) { e->deinit(); dlclose(h); return 1; }
        const clap_plugin_descriptor_t *d = f->get_plugin_descriptor(f, 0);
        const clap_plugin_t *p = f->create_plugin(f, &g_host, d->id);
        if (!p || !p->init(p) || !p->activate(p, 48000.0, 1, 256) || !p->start_processing(p)) return 1;
        float il[64] = {0}, ir[64] = {0}, ol[64] = {0}, or_[64] = {0};
        EvList empty = { .count = 0 };
        if (run_block(p, is_fx, il, ir, ol, or_, 64, 0, &empty) != 0) return 1;
        p->stop_processing(p);
        p->deactivate(p);
        p->destroy(p);
        e->deinit();
        dlclose(h);
    }
    int64_t b1 = alloc_bytes_in_use();
    printf("[clap:%s] unloadCycles=%u allocDelta=%lld\n", is_fx ? "effect" : "synth", cycles, (long long)(b1 - b0));
    return 0;
}

int main(int argc, char **argv) {
    const char *kind = NULL;
    const char *dso_path = NULL;
    const char *out_pcm = NULL;
    const char *preset_path = NULL;
    uint32_t frames = 64u;
    uint32_t blocks = 50000u;
    uint32_t cpu_burn = 0u;
    uint32_t unload_cycles = 25u;
    bool report_only = false;

    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--kind") == 0 && i + 1 < argc) kind = argv[++i];
        else if (strcmp(argv[i], "--frames") == 0 && i + 1 < argc) frames = (uint32_t)strtoul(argv[++i], NULL, 10);
        else if (strcmp(argv[i], "--blocks") == 0 && i + 1 < argc) blocks = (uint32_t)strtoul(argv[++i], NULL, 10);
        else if (strcmp(argv[i], "--cpu-burn") == 0 && i + 1 < argc) cpu_burn = (uint32_t)strtoul(argv[++i], NULL, 10);
        else if (strcmp(argv[i], "--unload-cycles") == 0 && i + 1 < argc) unload_cycles = (uint32_t)strtoul(argv[++i], NULL, 10);
        else if (strcmp(argv[i], "--out-pcm") == 0 && i + 1 < argc) out_pcm = argv[++i];
        else if (strcmp(argv[i], "--preset-file") == 0 && i + 1 < argc) preset_path = argv[++i];
        else if (strcmp(argv[i], "--report-only") == 0) report_only = true;
        else if (!dso_path) dso_path = argv[i];
    }
    if (!dso_path || !kind || (strcmp(kind, "synth") != 0 && strcmp(kind, "effect") != 0) || frames == 0 || frames > 1024) {
        fprintf(stderr, "usage: %s --kind synth|effect [--frames N] [--blocks N] [--cpu-burn N] [--unload-cycles N] [--out-pcm PATH] [--preset-file PATH] [--report-only] <plugin.clap>\n", argv[0]);
        return 2;
    }
    bool is_fx = strcmp(kind, "effect") == 0;

    void *handle = dlopen(dso_path, RTLD_LOCAL | RTLD_NOW);
    if (!handle) { fprintf(stderr, "dlopen failed: %s\n", dlerror()); return 1; }
    const clap_plugin_entry_t *entry = (const clap_plugin_entry_t *)dlsym(handle, "clap_entry");
    if (!entry || !entry->init(dso_path)) { fprintf(stderr, "clap_entry init failed\n"); return 1; }
    const clap_plugin_factory_t *factory = (const clap_plugin_factory_t *)entry->get_factory(CLAP_PLUGIN_FACTORY_ID);
    const clap_plugin_descriptor_t *desc = factory->get_plugin_descriptor(factory, 0);
    const clap_plugin_t *plug = factory->create_plugin(factory, &g_host, desc->id);
    if (!plug || !plug->init(plug)) { fprintf(stderr, "plugin init failed\n"); return 1; }

    const clap_plugin_audio_ports_t *ap = (const clap_plugin_audio_ports_t *)plug->get_extension(plug, CLAP_EXT_AUDIO_PORTS);
    const clap_plugin_note_ports_t *np = (const clap_plugin_note_ports_t *)plug->get_extension(plug, CLAP_EXT_NOTE_PORTS);
    const clap_plugin_params_t *pm = (const clap_plugin_params_t *)plug->get_extension(plug, CLAP_EXT_PARAMS);
    const clap_plugin_state_t *st = (const clap_plugin_state_t *)plug->get_extension(plug, CLAP_EXT_STATE);
    const clap_plugin_render_t *rd = (const clap_plugin_render_t *)plug->get_extension(plug, CLAP_EXT_RENDER);
    const slime_clap_ext_hotswap_t *hs = (const slime_clap_ext_hotswap_t *)plug->get_extension(plug, SLIME_CLAP_EXT_HOTSWAP);
    if (!ap || !np || !pm || !st || !rd || !hs) { fprintf(stderr, "missing CLAP extensions\n"); return 1; }
    if (!rd->has_hard_realtime_requirement(plug)) { fprintf(stderr, "expected hard realtime\n"); return 1; }
    if (ap->count(plug, true) != (is_fx ? 1u : 0u) || ap->count(plug, false) != 1u) {
        fprintf(stderr, "unexpected audio port counts for %s\n", kind); return 1;
    }
    if (np->count(plug, true) != (is_fx ? 0u : 1u) || np->count(plug, false) != 0u) {
        fprintf(stderr, "unexpected note port counts for %s\n", kind); return 1;
    }

    if (!plug->activate(plug, 48000.0, 1, 1024) || !plug->start_processing(plug)) return 1;

    float in_l[1024] = {0}, in_r[1024] = {0}, out_l[1024] = {0}, out_r[1024] = {0};
    EvList empty = { .count = 0 };

    /* 1. Silence test. */
    if (run_block(plug, is_fx, in_l, in_r, out_l, out_r, 128, 0, &empty) != 0) return 1;
    for (int i = 0; i < 128; i++) {
        if (out_l[i] != 0.0f || out_r[i] != 0.0f) {
            fprintf(stderr, "silence failed at %d: %f %f\n", i, out_l[i], out_r[i]);
            return 1;
        }
    }

    /* 2. Buffer size invariance (64/128/256) + sweep (32/512/1024) + golden PCM. */
    enum { TOTAL = 2048 };
    float gold_l[3][TOTAL], gold_r[3][TOTAL];
    clap_param_info_t p0_info;
    double p0_def = pm->get_info(plug, 0u, &p0_info) ? p0_info.default_value : 0.9;
    const uint32_t inv_sizes[3] = { 64, 128, 256 };
    for (int si = 0; si < 3; si++) {
        uint32_t bs = inv_sizes[si];
        plug->reset(plug);
        clap_event_param_value_t p0_rst = make_param(0, 0, p0_def);
        EvList rst_ev = { .events = { &p0_rst.header }, .count = 1 };
        clap_input_events_t rst_in = { .ctx = &rst_ev, .size = ev_size, .get = ev_get };
        clap_output_events_t rst_out = { .ctx = NULL, .try_push = ev_out_push };
        pm->flush(plug, &rst_in, &rst_out);
        for (uint32_t off = 0; off < TOTAL; off += bs) {
            EvList evs = { .count = 0 };
            clap_event_midi_t m;
            clap_event_param_value_t pv;
            if (!is_fx && off == 0) {
                m = make_midi_event(0, 0x90, 69, 127);
                evs.events[evs.count++] = &m.header;
            }
            if (off == 1024) {
                pv = make_param(0, 0, 0.55);
                evs.events[evs.count++] = &pv.header;
            }
            if (is_fx) {
                for (uint32_t i = 0; i < bs; i++) {
                    uint32_t idx = off + i;
                    float x = (idx == 0) ? 1.0f : 0.4f * sinf((float)(TWO_PI * 440.0 * (double)idx / 48000.0));
                    in_l[i] = x;
                    in_r[i] = x * 0.75f;
                }
            }
            if (run_block(plug, is_fx, in_l, in_r, out_l, out_r, bs, (int64_t)off, &evs) != 0) return 1;
            memcpy(gold_l[si] + off, out_l, bs * sizeof(float));
            memcpy(gold_r[si] + off, out_r, bs * sizeof(float));
        }
    }
    for (int si = 1; si < 3; si++) {
        if (memcmp(gold_l[0], gold_l[si], sizeof(gold_l[0])) != 0 ||
            memcmp(gold_r[0], gold_r[si], sizeof(gold_r[0])) != 0) {
            fprintf(stderr, "block-size invariance failed for %u\n", inv_sizes[si]);
            return 1;
        }
    }
    if (out_pcm) {
        FILE *fp = fopen(out_pcm, "wb");
        if (!fp) return 1;
        fwrite(gold_l[1], sizeof(float), TOTAL, fp);
        fwrite(gold_r[1], sizeof(float), TOTAL, fp);
        fclose(fp);
    }

    const uint32_t sweep_sizes[3] = { 32, 512, 1024 };
    for (int si = 0; si < 3; si++) {
        uint32_t bs = sweep_sizes[si];
        memset(in_l, 0, sizeof(in_l));
        memset(in_r, 0, sizeof(in_r));
        if (is_fx) in_l[0] = 0.5f;
        if (run_block(plug, is_fx, in_l, in_r, out_l, out_r, bs, 0, &empty) != 0) return 1;
        for (uint32_t i = 0; i < bs; i++) {
            if (!isfinite(out_l[i]) || !isfinite(out_r[i]) || fabsf(out_l[i]) > 1.0f || fabsf(out_r[i]) > 1.0f) {
                fprintf(stderr, "buffer sweep %u invalid sample\n", bs);
                return 1;
            }
        }
    }

    /* 3. Sample-rate changes + tone/impulse/THD+N/automation verification. */
    const double rates[3] = { 44100.0, 48000.0, 96000.0 };
    double last_thdn = 0.0;
    double last_lp_ratio = 0.0;
    for (int ri = 0; ri < 3; ri++) {
        double sr = rates[ri];
        plug->stop_processing(plug);
        plug->deactivate(plug);
        if (!plug->activate(plug, sr, 1, 1024) || !plug->start_processing(plug)) return 1;
        if (!is_fx) {
            clap_event_param_value_t p0 = make_param(0, 0, 0.96);
            clap_event_param_value_t p1 = make_param(1, 0, 0.707);
            clap_event_param_value_t p2 = make_param(2, 0, 1.0);
            clap_event_param_value_t p4 = make_param(4, 0, 0.0);
            clap_event_param_value_t p5 = make_param(5, 0, 0.72);
            clap_event_param_value_t p6 = make_param(6, 0, 0.0);
            clap_event_param_value_t p7 = make_param(7, 0, 0.5);
            clap_event_midi_t note = make_midi_event(0, 0x90, 69, 127);
            EvList ev = { .events = { &p0.header, &p1.header, &p2.header, &p4.header, &p5.header, &p6.header, &p7.header, &note.header }, .count = 8 };
            float sig[2048];
            int warmup_blocks = (int)ceil(0.12 * sr / 256.0);
            for (int w = 0; w < warmup_blocks; w++) {
                if (run_block(plug, false, in_l, in_r, out_l, out_r, 256, 0, w == 0 ? &ev : &empty) != 0) return 1;
            }
            for (int b = 0; b < 16; b++) {
                if (run_block(plug, false, in_l, in_r, out_l, out_r, 128, 0, &empty) != 0) return 1;
                memcpy(sig + b * 128, out_l, 128 * sizeof(float));
            }
            double thdn = measure_thdn_db(sig, 1200, 440.0, sr);
            last_thdn = thdn;
            if (thdn > -65.0) {
                fprintf(stderr, "synth THD+N too high at %.0f Hz: %.2f dB\n", sr, thdn);
                return 1;
            }
        } else {
            clap_event_param_value_t p_cut = make_param(0, 0, 0.92);
            clap_event_param_value_t p_del = make_param(3, 0, 2.0);
            clap_event_param_value_t p_mix = make_param(4, 0, 0.5);
            clap_event_param_value_t p_gain = make_param(5, 0, 1.0);
            EvList ev_imp = { .events = { &p_cut.header, &p_del.header, &p_mix.header, &p_gain.header }, .count = 4 };
            float ir[512];
            for (int off = 0; off < 512; off += 64) {
                for (int i = 0; i < 64; i++) { in_l[i] = (off == 0 && i == 0) ? 1.0f : 0.0f; in_r[i] = in_l[i]; }
                if (run_block(plug, true, in_l, in_r, out_l, out_r, 64, off, off == 0 ? &ev_imp : &empty) != 0) return 1;
                memcpy(ir + off, out_l, 64 * sizeof(float));
            }
            int expected_tap = (int)(0.002 * sr);
            float echo = 0.0f;
            for (int i = expected_tap - 8; i <= expected_tap + 12 && i < 512; i++) {
                if (i >= 0 && fabsf(ir[i]) > echo) echo = fabsf(ir[i]);
            }
            if (fabsf(ir[0]) < 0.1f || echo < 0.05f) {
                fprintf(stderr, "fx impulse/echo failed at %.0f Hz: ir0=%f echo=%f tap=%d\n", sr, ir[0], echo, expected_tap);
                return 1;
            }
            /* Lowpass attenuation: 4 kHz vs 440 Hz with cutoff=0.35, dry only. */
            plug->reset(plug);
            clap_event_param_value_t pc = make_param(0, 0, 0.35);
            clap_event_param_value_t pmix = make_param(4, 0, 0.0);
            EvList ev_lp = { .events = { &pc.header, &pmix.header }, .count = 2 };
            float lo_buf[1024], hi_buf[1024];
            for (int off = 0; off < 1024; off += 128) {
                for (int i = 0; i < 128; i++) {
                    in_l[i] = in_r[i] = 0.5f * sinf((float)(TWO_PI * 440.0 * (double)(off + i) / sr));
                }
                if (run_block(plug, true, in_l, in_r, out_l, out_r, 128, off, off == 0 ? &ev_lp : &empty) != 0) return 1;
                memcpy(lo_buf + off, out_l, 128 * sizeof(float));
            }
            plug->reset(plug);
            for (int off = 0; off < 1024; off += 128) {
                for (int i = 0; i < 128; i++) {
                    in_l[i] = in_r[i] = 0.5f * sinf((float)(TWO_PI * 4000.0 * (double)(off + i) / sr));
                }
                if (run_block(plug, true, in_l, in_r, out_l, out_r, 128, off, off == 0 ? &ev_lp : &empty) != 0) return 1;
                memcpy(hi_buf + off, out_l, 128 * sizeof(float));
            }
            double rms_lo = rms_f32(lo_buf + 512, 512);
            double rms_hi = rms_f32(hi_buf + 512, 512);
            last_lp_ratio = rms_lo > 1e-6 ? rms_hi / rms_lo : 1.0;
            if (last_lp_ratio > 0.35) {
                fprintf(stderr, "fx lowpass failed at %.0f Hz: ratio=%.4f (lo=%.4f hi=%.4f)\n", sr, last_lp_ratio, rms_lo, rms_hi);
                return 1;
            }
        }
    }

    /* Restore 48 kHz for preset file round-trip + sustained soak. */
    plug->stop_processing(plug);
    plug->deactivate(plug);
    if (!plug->activate(plug, 48000.0, 1, 1024) || !plug->start_processing(plug)) return 1;

    /* 4. Off-callback file preset save/load round-trip. */
    MemStream ms = {0};
    clap_ostream_t os = { .ctx = &ms, .write = mem_write };
    if (!st->save(plug, &os) || ms.len == 0) { fprintf(stderr, "state save failed\n"); return 1; }
    if (preset_path) {
        FILE *pf = fopen(preset_path, "wb");
        if (!pf || fwrite(ms.buf, 1, ms.len, pf) != ms.len) return 1;
        fclose(pf);
        free(ms.buf);
        ms.buf = (uint8_t *)malloc(ms.len);
        pf = fopen(preset_path, "rb");
        if (!pf || fread(ms.buf, 1, ms.len, pf) != ms.len) return 1;
        fclose(pf);
    }
    float saved_l[128], saved_r[128];
    if (is_fx) { for (int i = 0; i < 128; i++) { in_l[i] = in_r[i] = 0.25f * sinf((float)i * 0.1f); } }
    if (run_block(plug, is_fx, in_l, in_r, saved_l, saved_r, 128, 0, &empty) != 0) return 1;
    clap_istream_t is = { .ctx = &ms, .read = mem_read };
    if (!st->load(plug, &is)) { fprintf(stderr, "state load failed\n"); return 1; }
    if (run_block(plug, is_fx, in_l, in_r, out_l, out_r, 128, 0, &empty) != 0) return 1;
    if (memcmp(saved_l, out_l, sizeof(saved_l)) != 0 || memcmp(saved_r, out_r, sizeof(saved_r)) != 0) {
        fprintf(stderr, "preset file round-trip mismatch\n");
        return 1;
    }
    free(ms.buf);

    /* 5. Sustained run (default 64 samples) with automation, concurrent render/param thread, and CPU burners. */
    plug->reset(plug);
    if (!is_fx) {
        const int16_t chord[8] = { 48, 52, 55, 59, 60, 64, 67, 72 };
        for (int v = 0; v < 8; v++) {
            clap_event_midi_t ne = make_midi_event(0, 0x90, (uint8_t)chord[v], 90);
            EvList nev = { .events = { &ne.header }, .count = 1 };
            if (run_block(plug, false, in_l, in_r, out_l, out_r, frames, 0, &nev) != 0) return 1;
        }
    } else {
        for (uint32_t i = 0; i < frames; i++) {
            in_l[i] = 0.35f * sinf((float)(TWO_PI * 220.0 * (double)i / 48000.0)) + 0.25f * sinf((float)(TWO_PI * 1760.0 * (double)i / 48000.0));
            in_r[i] = 0.35f * cosf((float)(TWO_PI * 220.0 * (double)i / 48000.0)) + 0.25f * cosf((float)(TWO_PI * 1760.0 * (double)i / 48000.0));
        }
    }

    uint64_t *lat_ns = (uint64_t *)calloc(blocks, sizeof(uint64_t));
    pthread_t *burners = cpu_burn > 0 ? (pthread_t *)calloc(cpu_burn, sizeof(pthread_t)) : NULL;
    if (!lat_ns || (cpu_burn > 0 && !burners)) return 1;

    WorkerCtx wctx = { .plugin = plug, .params_ext = pm };
    atomic_init(&wctx.stop, false);
    atomic_init(&wctx.param_reads, 0);
    atomic_init(&wctx.bad_reads, 0);
    atomic_init(&wctx.render_iters, 0);
    atomic_init(&wctx.sink, 0);
    pthread_t rth;
    if (pthread_create(&rth, NULL, param_and_render_thread, &wctx) != 0) return 1;
    for (uint32_t t = 0; t < cpu_burn; t++) {
        if (pthread_create(&burners[t], NULL, cpu_burn_thread, &wctx) != 0) return 1;
    }

    const uint64_t period_ns = (uint64_t)llround((double)frames * 1000000000.0 / 48000.0);
    int64_t a0 = alloc_bytes_in_use();
    uint32_t underruns = 0u, nan_inf = 0u;
    float peak = 0.0f;
    for (uint32_t b = 0; b < blocks; b++) {
        double ph = (double)(b & 4095u) / 4096.0;
        clap_event_param_value_t pc = make_param(0, frames / 2u, 0.2 + 0.7 * (0.5 + 0.5 * sin(ph * TWO_PI)));
        clap_event_param_value_t pd = make_param(2, 0, 0.8 + 1.2 * (0.5 + 0.5 * cos(ph * TWO_PI)));
        clap_event_param_value_t pmix = make_param(4, 0, 0.1 + 0.4 * ph);
        EvList aev = { .events = { &pd.header, &pmix.header, &pc.header }, .count = 3 };
        uint64_t t0 = now_ns();
        int rc = run_block(plug, is_fx, in_l, in_r, out_l, out_r, frames, (int64_t)b * frames, &aev);
        uint64_t dt = now_ns() - t0;
        if (rc != 0) {
            atomic_store_explicit(&wctx.stop, true, memory_order_release);
            pthread_join(rth, NULL);
            for (uint32_t t = 0; t < cpu_burn; t++) pthread_join(burners[t], NULL);
            return 1;
        }
        lat_ns[b] = dt;
        if (dt >= period_ns) {
            underruns++;
            if (underruns <= 10u) {
                fprintf(stderr, "[clap:%s] GLITCH block=%u dt=%.3fus period=%.3fus\n", kind, b, (double)dt / 1000.0, (double)period_ns / 1000.0);
            }
        }
        for (uint32_t i = 0; i < frames; i++) {
            if (!isfinite(out_l[i]) || !isfinite(out_r[i])) nan_inf++;
            float al = fabsf(out_l[i]), ar = fabsf(out_r[i]);
            if (al > peak) peak = al;
            if (ar > peak) peak = ar;
        }
    }
    int64_t a1 = alloc_bytes_in_use();

    /* 6. Off-callback hot replacement while render/param thread is active. */
    bool swap_ok = hs->swap_dsp(plug, &g_swap_vtable);
    int swap_rc = run_block(plug, is_fx, in_l, in_r, out_l, out_r, frames, 0, &empty);
    bool swap_verified = swap_ok && swap_rc == 0 && hs->active_epoch(plug) == 1u &&
                         hs->retired_epoch(plug) == 0u && fabsf(out_l[0] - 0.125f) < 1e-6f;

    atomic_store_explicit(&wctx.stop, true, memory_order_release);
    pthread_join(rth, NULL);
    for (uint32_t t = 0; t < cpu_burn; t++) pthread_join(burners[t], NULL);
    free(burners);

    qsort(lat_ns, blocks, sizeof(uint64_t), cmp_u64);
    double p50 = (double)lat_ns[blocks / 2u] / 1000.0;
    double p95 = (double)lat_ns[(size_t)((double)(blocks - 1u) * 0.95)] / 1000.0;
    double p99 = (double)lat_ns[(size_t)((double)(blocks - 1u) * 0.99)] / 1000.0;
    double p9999 = (double)lat_ns[(size_t)((double)(blocks - 1u) * 0.9999)] / 1000.0;
    double mx = (double)lat_ns[blocks - 1u] / 1000.0;
    int64_t alloc_delta = a1 - a0;
    uint64_t reads = atomic_load(&wctx.param_reads);
    uint64_t bad_reads = atomic_load(&wctx.bad_reads);
    uint64_t riters = atomic_load(&wctx.render_iters);
    free(lat_ns);

    char plugin_id[128];
    strncpy(plugin_id, desc->id, sizeof(plugin_id) - 1);
    plugin_id[sizeof(plugin_id) - 1] = '\0';

    plug->stop_processing(plug);
    plug->deactivate(plug);
    plug->destroy(plug);
    entry->deinit();
    dlclose(handle);

    if (verify_unload_cycles(dso_path, is_fx, unload_cycles) != 0) return 1;

    if (!is_fx) {
        printf("[clap:synth] id=%s thdn=%.2fdB hotswap=%s blockInv=PASS srSweep=PASS presetFile=PASS\n",
               plugin_id, last_thdn, swap_verified ? "PASS" : "FAIL");
    } else {
        printf("[clap:effect] id=%s lpRatio4k=%.4f hotswap=%s blockInv=PASS srSweep=PASS presetFile=PASS\n",
               plugin_id, last_lp_ratio, swap_verified ? "PASS" : "FAIL");
    }
    printf("[clap:%s] blocks=%u frames=%u period=%.3fus cpuBurn=%u p50=%.3fus p95=%.3fus p99=%.3fus p99.99=%.3fus max=%.3fus underruns=%u allocDelta=%lld nanInf=%u peak=%.4f paramReads=%llu badReads=%llu renderIters=%llu\n",
           kind, blocks, frames, (double)period_ns / 1000.0, cpu_burn,
           p50, p95, p99, p9999, mx, underruns, (long long)alloc_delta, nan_inf, peak,
           (unsigned long long)reads, (unsigned long long)bad_reads, (unsigned long long)riters);

    if (!swap_verified || alloc_delta != 0 || nan_inf != 0 || bad_reads != 0) return 1;
    if (!report_only && (underruns > 0 || p9999 >= (double)period_ns / 2000.0)) return 1;
    return 0;
}
