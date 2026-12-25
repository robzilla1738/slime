/* Minimal C11 CLAP 1.2 host verifier for Slime Studio's `.clap` plugin.
 * Loads the bundle via `dlopen(..., RTLD_LOCAL | RTLD_NOW)`, renders the shared
 * 2048-frame golden PCM sequence, tests state save/load reproducibility, and
 * verifies zero steady-state allocations during audio processing.
 */
#include <clap/clap.h>
#include <dlfcn.h>
#include <malloc/malloc.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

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

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <plugin-dylib> <out-golden.pcm>\n", argv[0]);
        return 2;
    }
    void *handle = dlopen(argv[1], RTLD_LOCAL | RTLD_NOW);
    if (!handle) { fprintf(stderr, "dlopen failed: %s\n", dlerror()); return 1; }
    const clap_plugin_entry_t *entry = (const clap_plugin_entry_t *)dlsym(handle, "clap_entry");
    if (!entry || !entry->init(argv[1])) { fprintf(stderr, "clap_entry init failed\n"); return 1; }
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
    if (!params_ext || !state_ext) { fprintf(stderr, "missing params/state ext\n"); return 1; }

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

    FILE *fp = fopen(argv[2], "wb");
    if (!fp) { fprintf(stderr, "cannot open %s\n", argv[2]); return 1; }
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

    /* Zero-alloc check across 1000 steady-state audio blocks (~2.67s @ 48 kHz). */
    malloc_statistics_t st0 = { 0 }, st1 = { 0 };
    malloc_zone_statistics(NULL, &st0);
    for (int b = 0; b < 1000; b++) {
        plugin->process(plugin, &p1);
    }
    malloc_zone_statistics(NULL, &st1);
    if (st1.blocks_in_use != st0.blocks_in_use) {
        fprintf(stderr, "CLAP process allocated %d block(s)\n", (int)(st1.blocks_in_use - st0.blocks_in_use));
        return 1;
    }

    printf("[clap] id=%s params=%u stateBytes=%zu stateRoundTrip=PASS mallocBlocksDelta=0\n",
           desc->id, params_ext->count(plugin), ms.len);
    free(ms.buf);
    plugin->stop_processing(plugin);
    plugin->deactivate(plugin);
    plugin->destroy(plugin);
    entry->deinit();
    dlclose(handle);
    return 0;
}
