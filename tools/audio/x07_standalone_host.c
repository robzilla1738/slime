/* X07 standalone native C11 host (Host 3) linking directly against generated
 * Slime C headers (`--lib --target c`) with ZERO CLAP shim.
 * Compile once with `-DX07_HOST_SYNTH` + `slime_audio_synth.h` and once with
 * `-DX07_HOST_EFFECT` + `slime_audio_fx.h`.
 */
#if !defined(__APPLE__)
#define _POSIX_C_SOURCE 200809L
#endif

#include <math.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#if defined(__APPLE__)
#include <malloc/malloc.h>
#else
#include <malloc.h>
#endif

#if defined(X07_HOST_EFFECT)
#include "slime_audio_fx.h"
#define X07_KIND "effect"
#else
#include "slime_audio_synth.h"
#define X07_KIND "synth"
#endif

void __slime_trap(int32_t code) {
    fprintf(stderr, "standalone host slime trap %d\n", code);
    abort();
}

static const double TWO_PI = 6.283185307179586;

typedef struct RingCmd {
    uint32_t kind;
    uint32_t key;
    float value;
} RingCmd;

enum { RING_CAP = 256, RING_MASK = 255 };

typedef struct SpscRing {
    RingCmd buf[RING_CAP];
    _Atomic uint32_t head;
    _Atomic uint32_t tail;
    _Atomic uint32_t dropped;
} SpscRing;

static bool ring_push(SpscRing *r, RingCmd c) {
    uint32_t tail = atomic_load_explicit(&r->tail, memory_order_relaxed);
    uint32_t head = atomic_load_explicit(&r->head, memory_order_acquire);
    if ((uint32_t)(tail - head) >= RING_CAP) {
        atomic_fetch_add_explicit(&r->dropped, 1u, memory_order_relaxed);
        return false;
    }
    r->buf[tail & RING_MASK] = c;
    atomic_store_explicit(&r->tail, tail + 1u, memory_order_release);
    return true;
}

static bool ring_pop(SpscRing *r, RingCmd *out) {
    uint32_t head = atomic_load_explicit(&r->head, memory_order_relaxed);
    uint32_t tail = atomic_load_explicit(&r->tail, memory_order_acquire);
    if (head == tail) return false;
    *out = r->buf[head & RING_MASK];
    atomic_store_explicit(&r->head, head + 1u, memory_order_release);
    return true;
}

typedef void (*process_fn_t)(
    DspState *state,
    DspParams params,
    float sr,
#if defined(X07_HOST_EFFECT)
    SlimeSlice_F32 in_l,
    SlimeSlice_F32 in_r,
#endif
    SlimeMutSlice_F32 out_l,
    SlimeMutSlice_F32 out_r
);

static void marker_process(
    DspState *state,
    DspParams params,
    float sr,
#if defined(X07_HOST_EFFECT)
    SlimeSlice_F32 in_l,
    SlimeSlice_F32 in_r,
#endif
    SlimeMutSlice_F32 out_l,
    SlimeMutSlice_F32 out_r
) {
    (void)state; (void)params; (void)sr;
#if defined(X07_HOST_EFFECT)
    (void)in_l; (void)in_r;
#endif
    for (size_t i = 0; i < out_l.len; i++) {
        out_l.ptr[i] = 0.25f;
        out_r.ptr[i] = -0.25f;
    }
}

static void apply_cmd(DspState *st, DspParams *p, RingCmd c, float sr) {
#if defined(X07_HOST_EFFECT)
    (void)st; (void)sr;
    if (c.kind == 2u) {
        if (c.key == 0u) p->cutoff = c.value;
        else if (c.key == 1u) p->resonance = c.value;
        else if (c.key == 2u) p->drive = c.value;
        else if (c.key == 3u) p->delay_ms = c.value;
        else if (c.key == 4u) p->delay_mix = c.value;
        else if (c.key == 5u) p->gain = c.value;
    }
#else
    if (c.kind == 0u || c.kind == 1u || c.kind == 3u) {
        DspCmd dc = { .kind = c.kind, .channel = 0u, .key = c.key, .velocity = c.value };
        dsp_event(st, dc, sr);
    } else if (c.kind == 2u) {
        if (c.key == 0u) p->cutoff = c.value;
        else if (c.key == 1u) p->resonance = c.value;
        else if (c.key == 2u) p->drive = c.value;
        else if (c.key == 3u) p->delay_ms = c.value;
        else if (c.key == 4u) p->delay_mix = c.value;
        else if (c.key == 5u) p->gain = c.value;
        else if (c.key == 6u) p->waveform = (uint32_t)c.value;
        else if (c.key == 7u) p->pan = c.value;
    }
#endif
}

static void run_proc(
    process_fn_t fn,
    DspState *st,
    DspParams p,
    float sr,
    float *in_l,
    float *in_r,
    float *out_l,
    float *out_r,
    size_t frames
) {
    SlimeMutSlice_F32 ol = { out_l, frames };
    SlimeMutSlice_F32 or_ = { out_r, frames };
#if defined(X07_HOST_EFFECT)
    SlimeSlice_F32 il = { in_l, frames };
    SlimeSlice_F32 ir = { in_r, frames };
    fn(st, p, sr, il, ir, ol, or_);
#else
    (void)in_l; (void)in_r;
    fn(st, p, sr, ol, or_);
#endif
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

typedef struct WorkerCtx {
    _Atomic bool stop;
    _Atomic uint64_t render_iters;
    _Atomic uint64_t sink;
} WorkerCtx;

static void *render_thread(void *arg) {
    WorkerCtx *ctx = (WorkerCtx *)arg;
    float acc = 0.0f;
    uint32_t iter = 0u;
    while (!atomic_load_explicit(&ctx->stop, memory_order_acquire)) {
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
    uint64_t x = 0xD1B54A32D192ED03ULL ^ (uintptr_t)pthread_self();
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

int main(int argc, char **argv) {
    uint32_t frames = 64u;
    uint32_t blocks = 50000u;
    uint32_t cpu_burn = 0u;
    const char *out_pcm = NULL;
    const char *preset_path = NULL;
    bool report_only = false;
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--frames") == 0 && i + 1 < argc) frames = (uint32_t)strtoul(argv[++i], NULL, 10);
        else if (strcmp(argv[i], "--blocks") == 0 && i + 1 < argc) blocks = (uint32_t)strtoul(argv[++i], NULL, 10);
        else if (strcmp(argv[i], "--cpu-burn") == 0 && i + 1 < argc) cpu_burn = (uint32_t)strtoul(argv[++i], NULL, 10);
        else if (strcmp(argv[i], "--out-pcm") == 0 && i + 1 < argc) out_pcm = argv[++i];
        else if (strcmp(argv[i], "--preset-file") == 0 && i + 1 < argc) preset_path = argv[++i];
        else if (strcmp(argv[i], "--report-only") == 0) report_only = true;
    }
    if (frames == 0 || frames > 1024) return 2;

    DspState *state = (DspState *)calloc(1, sizeof(DspState));
    if (!state) return 1;
    *state = dsp_init(48000.0f);
    DspParams params = dsp_default_params();
    _Atomic process_fn_t active_fn = dsp_process;
    SpscRing ring;
    memset(&ring, 0, sizeof(ring));

    float in_l[1024] = {0}, in_r[1024] = {0}, out_l[1024] = {0}, out_r[1024] = {0};

    /* 1. Silence test. */
    run_proc(atomic_load(&active_fn), state, params, 48000.0f, in_l, in_r, out_l, out_r, 128);
    for (int i = 0; i < 128; i++) {
        if (out_l[i] != 0.0f || out_r[i] != 0.0f) return 1;
    }

    /* 2. Golden PCM sequence matching x07_clap_host.c and x07_worklet_verify.mjs. */
    enum { TOTAL = 2048 };
    float gold_l[TOTAL], gold_r[TOTAL];
    *state = dsp_init(48000.0f);
    params = dsp_default_params();
    for (uint32_t off = 0; off < TOTAL; off += 128) {
#if !defined(X07_HOST_EFFECT)
        if (off == 0) ring_push(&ring, (RingCmd){ .kind = 0u, .key = 69u, .value = 127.0f / 127.0f });
#endif
        if (off == 1024) ring_push(&ring, (RingCmd){ .kind = 2u, .key = 0u, .value = 0.55f });
        RingCmd c;
        while (ring_pop(&ring, &c)) apply_cmd(state, &params, c, 48000.0f);
#if defined(X07_HOST_EFFECT)
        for (uint32_t i = 0; i < 128; i++) {
            uint32_t idx = off + i;
            float x = (idx == 0) ? 1.0f : 0.4f * sinf((float)(TWO_PI * 440.0 * (double)idx / 48000.0));
            in_l[i] = x;
            in_r[i] = x * 0.75f;
        }
#endif
        run_proc(atomic_load(&active_fn), state, params, 48000.0f, in_l, in_r, out_l, out_r, 128);
        memcpy(gold_l + off, out_l, 128 * sizeof(float));
        memcpy(gold_r + off, out_r, 128 * sizeof(float));
    }
    if (out_pcm) {
        FILE *fp = fopen(out_pcm, "wb");
        if (!fp) return 1;
        fwrite(gold_l, sizeof(float), TOTAL, fp);
        fwrite(gold_r, sizeof(float), TOTAL, fp);
        fclose(fp);
    }

    /* 3. Off-callback preset file save/load round-trip. */
    if (preset_path) {
        FILE *pf = fopen(preset_path, "wb");
        if (!pf || fwrite(state, sizeof(DspState), 1, pf) != 1 || fwrite(&params, sizeof(DspParams), 1, pf) != 1) return 1;
        fclose(pf);
        DspState *loaded = (DspState *)calloc(1, sizeof(DspState));
        DspParams lp;
        pf = fopen(preset_path, "rb");
        if (!pf || fread(loaded, sizeof(DspState), 1, pf) != 1 || fread(&lp, sizeof(DspParams), 1, pf) != 1) return 1;
        fclose(pf);
        float a_l[128], a_r[128], b_l[128], b_r[128];
        run_proc(dsp_process, state, params, 48000.0f, in_l, in_r, a_l, a_r, 128);
        run_proc(dsp_process, loaded, lp, 48000.0f, in_l, in_r, b_l, b_r, 128);
        free(loaded);
        if (memcmp(a_l, b_l, sizeof(a_l)) != 0 || memcmp(a_r, b_r, sizeof(a_r)) != 0) return 1;
    }

    /* 4. Sustained soak under concurrent render thread + full CPU burn. */
    *state = dsp_init(48000.0f);
    params = dsp_default_params();
#if !defined(X07_HOST_EFFECT)
    static const uint32_t chord[8] = { 48, 52, 55, 59, 60, 64, 67, 72 };
    for (int v = 0; v < 8; v++) {
        apply_cmd(state, &params, (RingCmd){ .kind = 0u, .key = chord[v], .value = 0.7f }, 48000.0f);
    }
#else
    for (uint32_t i = 0; i < frames; i++) {
        in_l[i] = 0.35f * sinf((float)(TWO_PI * 220.0 * (double)i / 48000.0)) + 0.25f * sinf((float)(TWO_PI * 1760.0 * (double)i / 48000.0));
        in_r[i] = 0.35f * cosf((float)(TWO_PI * 220.0 * (double)i / 48000.0)) + 0.25f * cosf((float)(TWO_PI * 1760.0 * (double)i / 48000.0));
    }
#endif

    uint64_t *lat_ns = (uint64_t *)calloc(blocks, sizeof(uint64_t));
    pthread_t *burners = cpu_burn > 0 ? (pthread_t *)calloc(cpu_burn, sizeof(pthread_t)) : NULL;
    if (!lat_ns || (cpu_burn > 0 && !burners)) return 1;
    WorkerCtx wctx;
    atomic_init(&wctx.stop, false);
    atomic_init(&wctx.render_iters, 0);
    atomic_init(&wctx.sink, 0);
    pthread_t rth;
    if (pthread_create(&rth, NULL, render_thread, &wctx) != 0) return 1;
    for (uint32_t t = 0; t < cpu_burn; t++) {
        if (pthread_create(&burners[t], NULL, cpu_burn_thread, &wctx) != 0) return 1;
    }

    const uint64_t period_ns = (uint64_t)llround((double)frames * 1000000000.0 / 48000.0);
    int64_t a0 = alloc_bytes_in_use();
    uint32_t underruns = 0u, nan_inf = 0u;
    float peak = 0.0f;
    for (uint32_t b = 0; b < blocks; b++) {
        double ph = (double)(b & 4095u) / 4096.0;
        ring_push(&ring, (RingCmd){ .kind = 2u, .key = 0u, .value = (float)(0.2 + 0.7 * (0.5 + 0.5 * sin(ph * TWO_PI))) });
        ring_push(&ring, (RingCmd){ .kind = 2u, .key = 2u, .value = (float)(0.8 + 1.2 * (0.5 + 0.5 * cos(ph * TWO_PI))) });
        uint64_t t0 = now_ns();
        RingCmd c;
        while (ring_pop(&ring, &c)) apply_cmd(state, &params, c, 48000.0f);
        process_fn_t fn = atomic_load_explicit(&active_fn, memory_order_acquire);
        run_proc(fn, state, params, 48000.0f, in_l, in_r, out_l, out_r, frames);
        uint64_t dt = now_ns() - t0;
        lat_ns[b] = dt;
        if (dt >= period_ns) {
            underruns++;
            if (underruns <= 10u) {
                fprintf(stderr, "[standalone:%s] GLITCH block=%u dt=%.3fus period=%.3fus\n", X07_KIND, b, (double)dt / 1000.0, (double)period_ns / 1000.0);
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

    /* 5. Off-callback atomic hot replacement check. */
    atomic_store_explicit(&active_fn, marker_process, memory_order_release);
    run_proc(atomic_load_explicit(&active_fn, memory_order_acquire), state, params, 48000.0f, in_l, in_r, out_l, out_r, frames);
    bool swap_ok = fabsf(out_l[0] - 0.25f) < 1e-6f && fabsf(out_r[0] + 0.25f) < 1e-6f;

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
    uint32_t dropped = atomic_load(&ring.dropped);
    uint64_t riters = atomic_load(&wctx.render_iters);
    free(lat_ns);
    free(state);

    printf("[standalone:%s] blocks=%u frames=%u period=%.3fus cpuBurn=%u p50=%.3fus p95=%.3fus p99=%.3fus p99.99=%.3fus max=%.3fus underruns=%u allocDelta=%lld nanInf=%u dropped=%u peak=%.4f hotswap=%s renderIters=%llu\n",
           X07_KIND, blocks, frames, (double)period_ns / 1000.0, cpu_burn,
           p50, p95, p99, p9999, mx, underruns, (long long)alloc_delta, nan_inf, dropped, peak,
           swap_ok ? "PASS" : "FAIL", (unsigned long long)riters);
    if (!swap_ok || alloc_delta != 0 || nan_inf != 0 || dropped != 0) return 1;
    if (!report_only && (underruns > 0 || p9999 >= (double)period_ns / 2000.0)) return 1;
    return 0;
}
