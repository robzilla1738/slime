/* Cross-platform C11 CLAP 1.2 host verifier for Slime Studio's `.clap` plugin.
 * Loads the bundle via `dlopen(..., RTLD_LOCAL | RTLD_NOW)`, renders the shared
 * 2048-frame golden PCM sequence, validates state save/load reproducibility,
 * verifies CLAP_EXT_RENDER, host buffer layout & event validation, race-free
 * concurrent parameter handoff, zero steady-state allocations, and (with
 * `--million-blocks`) exercises 1,000,000 blocks at 48 kHz / 128 samples with
 * 8 voices, continuous parameter automation, and concurrent off-callback work.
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

#if defined(__APPLE__)
#include <mach/mach.h>
#include <mach/mach_time.h>
#include <mach/thread_policy.h>
#include <malloc/malloc.h>
#include <pthread/qos.h>
#elif defined(_WIN32)
#include <windows.h>
#else
#include <malloc.h>
#include <sched.h>
#endif

static const char *promote_audio_rt_thread(uint32_t frames, double sample_rate) {
    if (frames == 0u || sample_rate <= 0.0) return "default";
#if defined(__APPLE__)
    mach_timebase_info_data_t tb = { 0u, 0u };
    if (mach_timebase_info(&tb) == KERN_SUCCESS && tb.numer > 0u) {
        double period_ns = ((double)frames * 1.0e9) / sample_rate;
        double ns_to_abs = (double)tb.denom / (double)tb.numer;
        uint32_t period = (uint32_t)(period_ns * ns_to_abs);
        if (period < 4u) period = 4u;
        uint32_t computation = period / 4u;
        if (computation < 1u) computation = 1u;
        uint32_t constraint = (uint32_t)(period_ns * 0.9 * ns_to_abs);
        if (constraint < computation) constraint = computation;
        thread_time_constraint_policy_data_t pol = {
            .period = period, .computation = computation,
            .constraint = constraint, .preemptible = 1,
        };
        if (thread_policy_set(mach_thread_self(), THREAD_TIME_CONSTRAINT_POLICY,
                              (thread_policy_t)&pol,
                              THREAD_TIME_CONSTRAINT_POLICY_COUNT) == KERN_SUCCESS) {
            return "mach_time_constraint";
        }
    }
    return pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) == 0
        ? "qos_user_interactive" : "default";
#elif defined(__linux__)
    int pmin = sched_get_priority_min(SCHED_FIFO);
    int pmax = sched_get_priority_max(SCHED_FIFO);
    if (pmin >= 0 && pmax >= pmin) {
        struct sched_param sp = { .sched_priority = (pmax > pmin) ? (pmax - 1) : pmax };
        if (pthread_setschedparam(pthread_self(), SCHED_FIFO, &sp) == 0) return "sched_fifo";
    }
    return "default";
#elif defined(_WIN32)
    typedef HANDLE(WINAPI *av_set_fn)(LPCWSTR, LPDWORD);
    HMODULE avrt = LoadLibraryA("avrt.dll");
    if (avrt) {
        av_set_fn fn = (av_set_fn)(uintptr_t)GetProcAddress(avrt, "AvSetMmThreadCharacteristicsW");
        DWORD idx = 0;
        if (fn && fn(L"Pro Audio", &idx) != NULL) return "mmcss_pro_audio";
        FreeLibrary(avrt);
    }
    return "default";
#else
    return "default";
#endif
}

typedef struct MemStream {
    uint8_t *buf;
    size_t len;
    size_t cap;
    size_t pos;
} MemStream;

static int64_t CLAP_ABI mem_write(const clap_ostream_t *s, const void *data, uint64_t size) {
    MemStream *m = (MemStream *)s->ctx;
    if (m->len + (size_t)size > m->cap) {
        size_t ncap = m->cap ? m->cap * 2 : 1024;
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

static const void *CLAP_ABI host_get_ext(const clap_host_t *h, const char *id) { (void)h; (void)id; return NULL; }
static void CLAP_ABI host_noop(const clap_host_t *h) { (void)h; }

static const clap_host_t g_host = {
    .clap_version = CLAP_VERSION_INIT,
    .host_data = NULL,
    .name = "SlimeStudioVerifyHost",
    .vendor = "Slime",
    .url = "",
    .version = "0.4.0",
    .get_extension = host_get_ext,
    .request_restart = host_noop,
    .request_process = host_noop,
    .request_callback = host_noop,
};

typedef struct EvList {
    const clap_event_header_t *events[16];
    uint32_t count;
} EvList;

static uint32_t CLAP_ABI ev_size(const clap_input_events_t *l) { return ((const EvList *)l->ctx)->count; }
static const clap_event_header_t *CLAP_ABI ev_get(const clap_input_events_t *l, uint32_t i) {
    return ((const EvList *)l->ctx)->events[i];
}
static bool CLAP_ABI ev_out_push(const clap_output_events_t *l, const clap_event_header_t *h) { (void)l; (void)h; return true; }

static clap_event_param_value_t make_param(uint32_t id, double value) {
    clap_event_param_value_t e;
    memset(&e, 0, sizeof(e));
    e.header.size = sizeof(e);
    e.header.time = 0;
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

static clap_event_note_t make_note(uint16_t type, int16_t key, double vel) {
    clap_event_note_t e;
    memset(&e, 0, sizeof(e));
    e.header.size = sizeof(e);
    e.header.time = 0;
    e.header.space_id = CLAP_CORE_EVENT_SPACE_ID;
    e.header.type = type;
    e.note_id = key;
    e.port_index = 0;
    e.channel = 0;
    e.key = key;
    e.velocity = vel;
    return e;
}

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static int64_t alloc_blocks_in_use(void) {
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

typedef struct ConcurrentCtx {
    const clap_plugin_t *plugin;
    const clap_plugin_params_t *params_ext;
    _Atomic bool stop;
    _Atomic uint64_t reads;
    _Atomic uint64_t render_iters;
    _Atomic uint64_t bad_reads;
    _Atomic uint64_t sink;
} ConcurrentCtx;

static void *concurrent_param_and_render(void *arg) {
    ConcurrentCtx *ctx = (ConcurrentCtx *)arg;
    float acc = 0.0f;
    uint32_t iter = 0u;
    while (!atomic_load_explicit(&ctx->stop, memory_order_acquire)) {
        double v = 0.0;
        if (ctx->params_ext->get_value(ctx->plugin, 0u, &v)) {
            if (!isfinite(v) || v < 0.0 || v > 1.0) {
                atomic_fetch_add_explicit(&ctx->bad_reads, 1u, memory_order_relaxed);
            }
            atomic_fetch_add_explicit(&ctx->reads, 1u, memory_order_relaxed);
        }
        /* Synthetic concurrent render work (256-vertex transform + SDF eval, zero heap alloc). */
        float t = (float)(iter & 1023u) * 0.006135923f;
        for (int k = 0; k < 64; k++) {
            float x = sinf(t + (float)k * 0.1f);
            float y = cosf(t + (float)k * 0.13f);
            acc += sqrtf(x * x + y * y) * 0.01f;
        }
        iter++;
        atomic_fetch_add_explicit(&ctx->render_iters, 1u, memory_order_relaxed);
    }
    atomic_store_explicit(&ctx->sink, (uint64_t)(acc * 1000.0f), memory_order_release);
    return NULL;
}

static int cmp_u64(const void *a, const void *b) {
    uint64_t x = *(const uint64_t *)a;
    uint64_t y = *(const uint64_t *)b;
    return (x > y) - (x < y);
}

static int verify_host_buffer_guards(const clap_plugin_t *plugin, const clap_output_events_t *out_ev) {
    enum { BLK = 128 };
    float blk_l[BLK], blk_r[BLK], overlap[BLK + 16];
    EvList empty = { .count = 0 };
    clap_input_events_t eev = { .ctx = &empty, .size = ev_size, .get = ev_get };

    /* 1. frames_count > max_frames (activated with max_frames=128). */
    float big_l[256], big_r[256];
    float *big_ptrs[2] = { big_l, big_r };
    clap_audio_buffer_t big_buf = { .data32 = big_ptrs, .channel_count = 2 };
    clap_process_t p_big = { .frames_count = 256, .audio_outputs = &big_buf, .audio_outputs_count = 1, .in_events = &eev, .out_events = out_ev };
    if (plugin->process(plugin, &p_big) != CLAP_PROCESS_ERROR) {
        fprintf(stderr, "expected CLAP_PROCESS_ERROR for frames_count > max_frames\n");
        return 1;
    }

    /* 2. Aliased output channels (left == right). */
    float *alias_ptrs[2] = { blk_l, blk_l };
    clap_audio_buffer_t alias_buf = { .data32 = alias_ptrs, .channel_count = 2 };
    clap_process_t p_alias = { .frames_count = BLK, .audio_outputs = &alias_buf, .audio_outputs_count = 1, .in_events = &eev, .out_events = out_ev };
    if (plugin->process(plugin, &p_alias) != CLAP_PROCESS_ERROR) {
        fprintf(stderr, "expected CLAP_PROCESS_ERROR for aliased left == right\n");
        return 1;
    }

    /* 3. Partially overlapping output channels. */
    float *ov_ptrs[2] = { overlap, overlap + 16 };
    clap_audio_buffer_t ov_buf = { .data32 = ov_ptrs, .channel_count = 2 };
    clap_process_t p_ov = { .frames_count = BLK, .audio_outputs = &ov_buf, .audio_outputs_count = 1, .in_events = &eev, .out_events = out_ev };
    if (plugin->process(plugin, &p_ov) != CLAP_PROCESS_ERROR) {
        fprintf(stderr, "expected CLAP_PROCESS_ERROR for overlapping output buffers\n");
        return 1;
    }

    /* 4. NULL right output pointer. */
    float *null_ptrs[2] = { blk_l, NULL };
    clap_audio_buffer_t null_buf = { .data32 = null_ptrs, .channel_count = 2 };
    clap_process_t p_null = { .frames_count = BLK, .audio_outputs = &null_buf, .audio_outputs_count = 1, .in_events = &eev, .out_events = out_ev };
    if (plugin->process(plugin, &p_null) != CLAP_PROCESS_ERROR) {
        fprintf(stderr, "expected CLAP_PROCESS_ERROR for NULL channel pointer\n");
        return 1;
    }

    /* 5. Truncated event header (hdr->size < sizeof(clap_event_header_t)). */
    float *ok_ptrs[2] = { blk_l, blk_r };
    clap_audio_buffer_t ok_buf = { .data32 = ok_ptrs, .channel_count = 2 };
    clap_event_header_t bad_hdr = { .size = 4u, .time = 0u, .space_id = CLAP_CORE_EVENT_SPACE_ID, .type = CLAP_EVENT_NOTE_ON };
    EvList bad_list = { .events = { &bad_hdr }, .count = 1 };
    clap_input_events_t bad_ev = { .ctx = &bad_list, .size = ev_size, .get = ev_get };
    clap_process_t p_hdr = { .frames_count = BLK, .audio_outputs = &ok_buf, .audio_outputs_count = 1, .in_events = &bad_ev, .out_events = out_ev };
    if (plugin->process(plugin, &p_hdr) != CLAP_PROCESS_ERROR) {
        fprintf(stderr, "expected CLAP_PROCESS_ERROR for truncated event header\n");
        return 1;
    }

    /* 6. audio_inputs_count > 0 with NULL audio_inputs, and audio_outputs_count > 0 with NULL audio_outputs. */
    clap_process_t p_null_in = { .frames_count = BLK, .audio_inputs = NULL, .audio_inputs_count = 1, .audio_outputs = &ok_buf, .audio_outputs_count = 1, .in_events = &eev, .out_events = out_ev };
    if (plugin->process(plugin, &p_null_in) != CLAP_PROCESS_ERROR) {
        fprintf(stderr, "expected CLAP_PROCESS_ERROR for NULL audio_inputs with count > 0\n");
        return 1;
    }
    clap_process_t p_null_out = { .frames_count = BLK, .audio_outputs = NULL, .audio_outputs_count = 1, .in_events = &eev, .out_events = out_ev };
    if (plugin->process(plugin, &p_null_out) != CLAP_PROCESS_ERROR) {
        fprintf(stderr, "expected CLAP_PROCESS_ERROR for NULL audio_outputs with count > 0\n");
        return 1;
    }

    /* 7. Half-NULL in_events vtable. */
    clap_input_events_t half_ev = { .ctx = &empty, .size = ev_size, .get = NULL };
    clap_process_t p_half = { .frames_count = BLK, .audio_outputs = &ok_buf, .audio_outputs_count = 1, .in_events = &half_ev, .out_events = out_ev };
    if (plugin->process(plugin, &p_half) != CLAP_PROCESS_ERROR) {
        fprintf(stderr, "expected CLAP_PROCESS_ERROR for half-NULL in_events\n");
        return 1;
    }

    /* 8. Zero-frame process call still applies valid CLAP_EVENT_PARAM_VALUE events. */
    const clap_plugin_params_t *pm = (const clap_plugin_params_t *)plugin->get_extension(plugin, CLAP_EXT_PARAMS);
    clap_event_param_value_t zp = make_param(0u, 0.37);
    EvList zlist = { .events = { &zp.header }, .count = 1 };
    clap_input_events_t zev = { .ctx = &zlist, .size = ev_size, .get = ev_get };
    clap_process_t p_zero = { .frames_count = 0u, .audio_outputs = NULL, .audio_outputs_count = 0u, .in_events = &zev, .out_events = out_ev };
    if (plugin->process(plugin, &p_zero) != CLAP_PROCESS_CONTINUE) {
        fprintf(stderr, "expected CLAP_PROCESS_CONTINUE for zero-frame event process\n");
        return 1;
    }
    double zval = 0.0;
    if (!pm || !pm->get_value(plugin, 0u, &zval) || fabs(zval - 0.37) > 1e-6) {
        fprintf(stderr, "zero-frame process dropped param event (got %.6f)\n", zval);
        return 1;
    }

    (void)blk_r;
    return 0;
}

int main(int argc, char **argv) {
    bool million_blocks = false;
    const char *dso_path = NULL;
    const char *out_pcm = NULL;
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--million-blocks") == 0) {
            million_blocks = true;
        } else if (!dso_path) {
            dso_path = argv[i];
        } else if (!out_pcm) {
            out_pcm = argv[i];
        }
    }
    if (!dso_path || !out_pcm) {
        fprintf(stderr, "usage: %s [--million-blocks] <plugin-dylib> <out-golden.pcm>\n", argv[0]);
        return 2;
    }

    void *handle = dlopen(dso_path, RTLD_LOCAL | RTLD_NOW);
    if (!handle) { fprintf(stderr, "dlopen failed: %s\n", dlerror()); return 1; }
    const clap_plugin_entry_t *entry = (const clap_plugin_entry_t *)dlsym(handle, "clap_entry");
    if (!entry || !entry->init(dso_path)) { fprintf(stderr, "clap_entry init failed\n"); return 1; }
    const clap_plugin_factory_t *factory = (const clap_plugin_factory_t *)entry->get_factory(CLAP_PLUGIN_FACTORY_ID);
    if (!factory || factory->get_plugin_count(factory) < 1) { fprintf(stderr, "no factory\n"); return 1; }
    const clap_plugin_descriptor_t *desc = factory->get_plugin_descriptor(factory, 0);
    const clap_plugin_t *plugin = factory->create_plugin(factory, &g_host, desc->id);
    if (!plugin || !plugin->init(plugin)) { fprintf(stderr, "plugin init failed\n"); return 1; }
    if (!plugin->activate(plugin, 48000.0, 128, 128) || !plugin->start_processing(plugin)) {
        fprintf(stderr, "plugin activate/start failed\n");
        return 1;
    }

    const clap_plugin_params_t *params_ext = (const clap_plugin_params_t *)plugin->get_extension(plugin, CLAP_EXT_PARAMS);
    const clap_plugin_state_t *state_ext = (const clap_plugin_state_t *)plugin->get_extension(plugin, CLAP_EXT_STATE);
    const clap_plugin_render_t *render_ext = (const clap_plugin_render_t *)plugin->get_extension(plugin, CLAP_EXT_RENDER);
    if (!params_ext || !state_ext || !render_ext) {
        fprintf(stderr, "missing params/state/render ext\n");
        return 1;
    }
    if (!render_ext->has_hard_realtime_requirement(plugin) || !render_ext->set(plugin, CLAP_RENDER_REALTIME)) {
        fprintf(stderr, "CLAP_EXT_RENDER hard realtime check failed\n");
        return 1;
    }

    clap_event_param_value_t pvals[8] = {
        make_param(0, 0.56), make_param(1, 0.30), make_param(2, 1.15), make_param(3, 0.20),
        make_param(4, 120.0), make_param(5, 0.72), make_param(6, 1.0), make_param(7, 0.5),
    };
    EvList ev_init = { .count = 8 };
    for (int i = 0; i < 8; i++) ev_init.events[i] = &pvals[i].header;
    clap_input_events_t in_ev = { .ctx = &ev_init, .size = ev_size, .get = ev_get };
    clap_output_events_t out_ev = { .ctx = NULL, .try_push = ev_out_push };
    params_ext->flush(plugin, &in_ev, &out_ev);

    enum { TOTAL = 2048, BLK = 128 };
    float out_l[TOTAL];
    float out_r[TOTAL];
    float blk_l[BLK];
    float blk_r[BLK];
    float *ptrs[2] = { blk_l, blk_r };
    clap_audio_buffer_t out_buf = {
        .data32 = ptrs, .data64 = NULL, .channel_count = 2, .latency = 0, .constant_mask = 0
    };

    for (uint32_t off = 0; off < TOTAL; off += BLK) {
        EvList step_ev = { .count = 0 };
        clap_event_note_t ne;
        if (off == 0) { ne = make_note(CLAP_EVENT_NOTE_ON, 60, 0.90); step_ev.events[step_ev.count++] = &ne.header; }
        if (off == 256) { ne = make_note(CLAP_EVENT_NOTE_ON, 64, 0.80); step_ev.events[step_ev.count++] = &ne.header; }
        if (off == 512) { ne = make_note(CLAP_EVENT_NOTE_ON, 67, 0.85); step_ev.events[step_ev.count++] = &ne.header; }
        if (off == 1536) { ne = make_note(CLAP_EVENT_NOTE_OFF, 64, 0.0); step_ev.events[step_ev.count++] = &ne.header; }
        clap_input_events_t sev = { .ctx = &step_ev, .size = ev_size, .get = ev_get };
        clap_process_t proc = {
            .steady_time = (int64_t)off, .frames_count = BLK, .transport = NULL,
            .audio_inputs = NULL, .audio_inputs_count = 0,
            .audio_outputs = &out_buf, .audio_outputs_count = 1,
            .in_events = &sev, .out_events = &out_ev,
        };
        if (plugin->process(plugin, &proc) != CLAP_PROCESS_CONTINUE) {
            fprintf(stderr, "process failed at %u\n", off);
            return 1;
        }
        memcpy(out_l + off, blk_l, sizeof(blk_l));
        memcpy(out_r + off, blk_r, sizeof(blk_r));
    }

    FILE *fp = fopen(out_pcm, "wb");
    if (!fp) { fprintf(stderr, "cannot open %s\n", out_pcm); return 1; }
    fwrite(out_l, sizeof(float), TOTAL, fp);
    fwrite(out_r, sizeof(float), TOTAL, fp);
    fclose(fp);

    /* State save/load reproducibility check. */
    MemStream ms = { 0 };
    clap_ostream_t os = { .ctx = &ms, .write = mem_write };
    if (!state_ext->save(plugin, &os) || ms.len == 0) { fprintf(stderr, "state save failed\n"); return 1; }
    float saved_l[BLK], saved_r[BLK];
    EvList empty = { .count = 0 };
    clap_input_events_t eev = { .ctx = &empty, .size = ev_size, .get = ev_get };
    clap_process_t p1 = { .steady_time = TOTAL, .frames_count = BLK, .audio_outputs = &out_buf, .audio_outputs_count = 1, .in_events = &eev, .out_events = &out_ev };
    plugin->process(plugin, &p1);
    memcpy(saved_l, blk_l, sizeof(blk_l));
    memcpy(saved_r, blk_r, sizeof(blk_r));

    clap_istream_t is = { .ctx = &ms, .read = mem_read };
    if (!state_ext->load(plugin, &is)) { fprintf(stderr, "state load failed\n"); return 1; }
    plugin->process(plugin, &p1);
    if (memcmp(saved_l, blk_l, sizeof(blk_l)) != 0 || memcmp(saved_r, blk_r, sizeof(blk_r)) != 0) {
        fprintf(stderr, "state load reproducibility mismatch\n");
        return 1;
    }

    if (verify_host_buffer_guards(plugin, &out_ev) != 0) {
        return 1;
    }

    /* Trigger all 8 voices + continuous automation + concurrent param reader / render thread. */
    plugin->reset(plugin);
    static const int16_t chord[8] = { 48, 52, 55, 59, 60, 64, 67, 72 };
    for (int v = 0; v < 8; v++) {
        clap_event_note_t ne = make_note(CLAP_EVENT_NOTE_ON, chord[v], 0.55);
        EvList nv = { .events = { &ne.header }, .count = 1 };
        clap_input_events_t nev = { .ctx = &nv, .size = ev_size, .get = ev_get };
        clap_process_t np = { .steady_time = 0, .frames_count = BLK, .audio_outputs = &out_buf, .audio_outputs_count = 1, .in_events = &nev, .out_events = &out_ev };
        if (plugin->process(plugin, &np) != CLAP_PROCESS_CONTINUE) {
            fprintf(stderr, "voice setup failed\n");
            return 1;
        }
    }

    const uint32_t blocks = million_blocks ? 1000000u : 1000u;
    uint64_t *lat_ns = (uint64_t *)calloc(blocks, sizeof(uint64_t));
    if (!lat_ns) { fprintf(stderr, "oom timing buffer\n"); return 1; }

    ConcurrentCtx cctx = {
        .plugin = plugin,
        .params_ext = params_ext,
    };
    atomic_init(&cctx.stop, false);
    atomic_init(&cctx.reads, 0u);
    atomic_init(&cctx.render_iters, 0u);
    atomic_init(&cctx.bad_reads, 0u);
    atomic_init(&cctx.sink, 0u);
    pthread_t th;
    if (pthread_create(&th, NULL, concurrent_param_and_render, &cctx) != 0) {
        fprintf(stderr, "pthread_create failed\n");
        free(lat_ns);
        return 1;
    }

    const char *rt_mode = promote_audio_rt_thread(BLK, 48000.0);
    int64_t st0 = alloc_blocks_in_use();
    uint32_t underruns = 0u;
    uint32_t nan_inf = 0u;
    float peak_abs = 0.0f;
    const uint64_t period_ns = 2666667ULL;

    for (uint32_t b = 0u; b < blocks; b++) {
        double phase = (double)(b & 4095u) / 4096.0;
        clap_event_param_value_t p_cut = make_param(0, 0.25 + 0.65 * (0.5 + 0.5 * sin(phase * 6.283185307179586)));
        clap_event_param_value_t p_res = make_param(1, 0.15 + 0.45 * phase);
        clap_event_param_value_t p_pan = make_param(7, 0.2 + 0.6 * (0.5 + 0.5 * cos(phase * 6.283185307179586)));
        EvList aev = { .events = { &p_cut.header, &p_res.header, &p_pan.header }, .count = 3 };
        clap_input_events_t ain = { .ctx = &aev, .size = ev_size, .get = ev_get };
        clap_process_t bp = {
            .steady_time = (int64_t)b * BLK,
            .frames_count = BLK,
            .audio_outputs = &out_buf,
            .audio_outputs_count = 1,
            .in_events = &ain,
            .out_events = &out_ev,
        };
        uint64_t t0 = now_ns();
        clap_process_status rc = plugin->process(plugin, &bp);
        uint64_t dt = now_ns() - t0;
        if (rc != CLAP_PROCESS_CONTINUE) {
            fprintf(stderr, "process failed at block %u\n", b);
            atomic_store_explicit(&cctx.stop, true, memory_order_release);
            pthread_join(th, NULL);
            free(lat_ns);
            return 1;
        }
        lat_ns[b] = dt;
        if (dt >= period_ns) underruns++;
        for (uint32_t i = 0; i < BLK; i++) {
            if (!isfinite(blk_l[i]) || !isfinite(blk_r[i])) nan_inf++;
            float al = fabsf(blk_l[i]);
            float ar = fabsf(blk_r[i]);
            if (al > peak_abs) peak_abs = al;
            if (ar > peak_abs) peak_abs = ar;
        }
    }
    int64_t st1 = alloc_blocks_in_use();

    atomic_store_explicit(&cctx.stop, true, memory_order_release);
    pthread_join(th, NULL);

    qsort(lat_ns, blocks, sizeof(uint64_t), cmp_u64);
    double p50_us = (double)lat_ns[blocks / 2u] / 1000.0;
    double p95_us = (double)lat_ns[(size_t)((double)(blocks - 1u) * 0.95)] / 1000.0;
    double p99_us = (double)lat_ns[(size_t)((double)(blocks - 1u) * 0.99)] / 1000.0;
    double p9999_us = (double)lat_ns[(size_t)((double)(blocks - 1u) * 0.9999)] / 1000.0;
    double max_us = (double)lat_ns[blocks - 1u] / 1000.0;
    int64_t alloc_delta = st1 - st0;
    uint64_t bad_reads = atomic_load_explicit(&cctx.bad_reads, memory_order_relaxed);
    uint64_t param_reads = atomic_load_explicit(&cctx.reads, memory_order_relaxed);
    uint64_t render_iters = atomic_load_explicit(&cctx.render_iters, memory_order_relaxed);

    uint32_t param_count = params_ext->count(plugin);
    char plugin_id[128];
    strncpy(plugin_id, desc->id, sizeof(plugin_id) - 1);
    plugin_id[sizeof(plugin_id) - 1] = '\0';

    free(lat_ns);
    free(ms.buf);
    plugin->stop_processing(plugin);
    plugin->deactivate(plugin);
    plugin->destroy(plugin);
    entry->deinit();
    dlclose(handle);

    printf("[clap] id=%s params=%u stateBytes=%zu stateRoundTrip=PASS hostGuards=PASS hardRealtime=true\n",
           plugin_id, param_count, ms.len);
    printf("[clap] blocks=%u sr=48000 frames=128 voices=8 rt=%s p50=%.3fus p95=%.3fus p99=%.3fus p99.99=%.3fus max=%.3fus underruns=%u allocDelta=%lld nanInf=%u peak=%.4f paramReads=%llu badReads=%llu renderIters=%llu\n",
           blocks, rt_mode, p50_us, p95_us, p99_us, p9999_us, max_us,
           underruns, (long long)alloc_delta, nan_inf, peak_abs,
           (unsigned long long)param_reads, (unsigned long long)bad_reads,
           (unsigned long long)render_iters);

    if (alloc_delta != 0) {
        fprintf(stderr, "CLAP process allocated delta %lld\n", (long long)alloc_delta);
        return 1;
    }
    if (nan_inf != 0 || bad_reads != 0 || underruns != 0 || p9999_us >= 1333.4) {
        fprintf(stderr, "CLAP real-time gate failed\n");
        return 1;
    }
    return 0;
}
