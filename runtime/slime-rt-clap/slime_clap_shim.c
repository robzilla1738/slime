/* Generic zero-allocation C11 CLAP 1.2 host shim for Slime `@no_alloc` DSP cartridges.
 *
 * Compiled together with a generated `<stem>_clap_desc.h` header and the compiled
 * Slime LLVM object. Performs zero heap allocations inside all audio-thread paths
 * (`start_processing`, `stop_processing`, `reset`, `process`, active `flush`, and
 * live `slime.hotswap` epoch switches).
 */
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include <clap/clap.h>

#include "slime_clap_desc.h"
#include "slime_clap_hotswap.h"

#define SLIME_STATE_MAGIC 0x4C434C53u /* "SLCL" little-endian */
#define SLIME_STATE_VERSION 1u
#define SLIME_STATE_HEADER_BYTES 16u
#define SLIME_STATE_TOTAL_BYTES \
    (SLIME_STATE_HEADER_BYTES + ((size_t)SLIME_CLAP_PARAM_COUNT * 8u) + (size_t)SLIME_CLAP_STATE_SIZE)
#define SLIME_MAX_PARAMS (SLIME_CLAP_PARAM_COUNT > 0 ? SLIME_CLAP_PARAM_COUNT : 1)

_Static_assert(sizeof(double) == sizeof(uint64_t), "double must be 64-bit");
_Static_assert(ATOMIC_LLONG_LOCK_FREE == 2, "64-bit atomics must be lock-free");
_Static_assert(SLIME_STATE_HEADER_BYTES == 16u, "CLAP state header size mismatch");

static _Atomic int32_t g_last_trap = 0;

/* Strong trap override so hosts never depend on external Slime runtime symbols. */
void __slime_trap(int32_t code) {
    atomic_store_explicit(&g_last_trap, code, memory_order_release);
    abort();
}

static bool slime_is_finite(double v) {
    return __builtin_isfinite(v) != 0;
}

static float slime_sanitize_f32(float v) {
    if (!__builtin_isfinite(v)) return 0.0f;
    float a = v < 0.0f ? -v : v;
    if (a < 1.0e-20f) return 0.0f;
    if (v > 1.0f) return 1.0f;
    if (v < -1.0f) return -1.0f;
    return v;
}

static double slime_clamp_d(double v, double lo, double hi) {
    if (!slime_is_finite(v)) return lo;
    if (v < lo) return lo;
    if (v > hi) return hi;
    if (v == 0.0) return 0.0; /* canonicalize -0.0 to +0.0 */
    return v;
}

static double slime_read_param_raw(const uint8_t *buf, const SlimeClapParamDesc *d) {
    switch (d->kind) {
        case SLIME_PARAM_F32: {
            float v = 0.0f;
            memcpy(&v, buf + d->offset, sizeof(v));
            return (double)v;
        }
        case SLIME_PARAM_F64: {
            double v = 0.0;
            memcpy(&v, buf + d->offset, sizeof(v));
            return v;
        }
        case SLIME_PARAM_I32: {
            int32_t v = 0;
            memcpy(&v, buf + d->offset, sizeof(v));
            return (double)v;
        }
        case SLIME_PARAM_U32: {
            uint32_t v = 0;
            memcpy(&v, buf + d->offset, sizeof(v));
            return (double)v;
        }
        case SLIME_PARAM_BOOL: {
            return buf[d->offset] != 0 ? 1.0 : 0.0;
        }
    }
    return 0.0;
}

static void slime_write_param_raw(uint8_t *buf, const SlimeClapParamDesc *d, double val) {
    switch (d->kind) {
        case SLIME_PARAM_F32: {
            float v = (float)val;
            memcpy(buf + d->offset, &v, sizeof(v));
            break;
        }
        case SLIME_PARAM_F64: {
            memcpy(buf + d->offset, &val, sizeof(val));
            break;
        }
        case SLIME_PARAM_I32: {
            int32_t v = (int32_t)val;
            memcpy(buf + d->offset, &v, sizeof(v));
            break;
        }
        case SLIME_PARAM_U32: {
            uint32_t v = (uint32_t)(val < 0.0 ? 0.0 : val);
            memcpy(buf + d->offset, &v, sizeof(v));
            break;
        }
        case SLIME_PARAM_BOOL: {
            buf[d->offset] = val >= 0.5 ? 1u : 0u;
            break;
        }
    }
}

/* Locale-independent deterministic double formatter (avoids stdio/LC_NUMERIC). */
static bool slime_format_value(double v, bool stepped, char *out, uint32_t cap) {
    if (!out || cap < 2 || !slime_is_finite(v)) return false;
    char tmp[64];
    size_t n = 0;
    if (v == 0.0) v = 0.0;
    if (v < 0.0) {
        tmp[n++] = '-';
        v = -v;
    }
    /* Guard against float->int64/uint64 UB (2^53 is the exact-integer double bound). */
    if (v >= 9007199254740992.0) return false;
    if (stepped) {
        int64_t iv = (int64_t)(v + 0.5);
        char digits[24];
        size_t dn = 0;
        if (iv == 0) {
            digits[dn++] = '0';
        } else {
            while (iv > 0 && dn < sizeof(digits)) {
                digits[dn++] = (char)('0' + (iv % 10));
                iv /= 10;
            }
        }
        while (dn > 0 && n + 1 < sizeof(tmp)) {
            tmp[n++] = digits[--dn];
        }
    } else {
        uint64_t whole = (uint64_t)v;
        double frac = v - (double)whole;
        uint64_t scaled = (uint64_t)(frac * 10000.0 + 0.5);
        if (scaled >= 10000u) {
            whole += 1u;
            scaled -= 10000u;
        }
        char digits[24];
        size_t dn = 0;
        if (whole == 0) {
            digits[dn++] = '0';
        } else {
            while (whole > 0 && dn < sizeof(digits)) {
                digits[dn++] = (char)('0' + (whole % 10));
                whole /= 10;
            }
        }
        while (dn > 0 && n + 1 < sizeof(tmp)) {
            tmp[n++] = digits[--dn];
        }
        if (n + 6 < sizeof(tmp)) {
            tmp[n++] = '.';
            tmp[n++] = (char)('0' + (scaled / 1000u) % 10u);
            tmp[n++] = (char)('0' + (scaled / 100u) % 10u);
            tmp[n++] = (char)('0' + (scaled / 10u) % 10u);
            tmp[n++] = (char)('0' + scaled % 10u);
            while (n > 0 && tmp[n - 1] == '0') n--;
            if (n > 0 && tmp[n - 1] == '.') tmp[n++] = '0';
        }
    }
    if (n + 1 > cap) return false;
    memcpy(out, tmp, n);
    out[n] = '\0';
    return true;
}

static bool slime_parse_value(const char *text, double *out) {
    if (!text || !out) return false;
    const char *s = text;
    while (*s == ' ' || *s == '\t') s++;
    bool neg = false;
    if (*s == '-') {
        neg = true;
        s++;
    } else if (*s == '+') {
        s++;
    }
    bool saw_digit = false;
    double val = 0.0;
    while (*s >= '0' && *s <= '9') {
        saw_digit = true;
        val = val * 10.0 + (double)(*s - '0');
        s++;
    }
    if (*s == '.') {
        s++;
        double scale = 0.1;
        while (*s >= '0' && *s <= '9') {
            saw_digit = true;
            val += (double)(*s - '0') * scale;
            scale *= 0.1;
            s++;
        }
    }
    while (*s == ' ' || *s == '\t') s++;
    if (!saw_digit || *s != '\0') return false;
    val = neg ? -val : val;
    if (!slime_is_finite(val)) return false;
    *out = val;
    return true;
}

static const slime_dsp_vtable_t g_default_vtable = {
    .epoch = 0,
#if SLIME_CLAP_HAS_AUDIO_INPUTS
    .process_fx = slime_clap_bind_process_fx,
#else
    .process = slime_clap_bind_process,
#endif
    .event = slime_clap_bind_event,
};

typedef struct SlimeClapPlugin {
    clap_plugin_t plugin;
    const clap_host_t *host;
    bool initialized;
    bool active;
    bool processing;
    float sample_rate;
    uint32_t min_frames;
    uint32_t max_frames;
    _Alignas(16) uint8_t state[SLIME_CLAP_STATE_SIZE > 0 ? SLIME_CLAP_STATE_SIZE : 16];
    _Alignas(16) uint8_t base_params[SLIME_CLAP_PARAMS_SIZE > 0 ? SLIME_CLAP_PARAMS_SIZE : 16];
    _Alignas(16) uint8_t eff_params[SLIME_CLAP_PARAMS_SIZE > 0 ? SLIME_CLAP_PARAMS_SIZE : 16];
    double param_min[SLIME_MAX_PARAMS];
    double param_max[SLIME_MAX_PARAMS];
    double param_def[SLIME_MAX_PARAMS];
    _Atomic uint64_t param_val_bits[SLIME_MAX_PARAMS];
    double param_mod[SLIME_MAX_PARAMS];
    uint32_t param_cookie_idx[SLIME_MAX_PARAMS];
    uint8_t state_staging[SLIME_STATE_TOTAL_BYTES];
    _Atomic(const slime_dsp_vtable_t *) active_vtable;
    _Atomic uint64_t rt_seq;
    _Atomic uint64_t rt_epoch;
    _Atomic uint64_t retired_epoch;
} SlimeClapPlugin;

static inline double slime_load_param_val(const SlimeClapPlugin *p, uint32_t idx) {
    uint64_t bits = atomic_load_explicit(&p->param_val_bits[idx], memory_order_acquire);
    double v = 0.0;
    memcpy(&v, &bits, sizeof(v));
    return v;
}

static inline void slime_store_param_val(SlimeClapPlugin *p, uint32_t idx, double v) {
    uint64_t bits = 0;
    memcpy(&bits, &v, sizeof(bits));
    atomic_store_explicit(&p->param_val_bits[idx], bits, memory_order_release);
}

static void slime_update_eff_param(SlimeClapPlugin *p, uint32_t idx) {
    const SlimeClapParamDesc *d = &SLIME_CLAP_PARAMS[idx];
    double v = slime_clamp_d(slime_load_param_val(p, idx) + p->param_mod[idx], p->param_min[idx], p->param_max[idx]);
    if (d->stepped) v = (double)(int64_t)v;
    slime_write_param_raw(p->eff_params, d, v);
}

static void slime_sync_eff_params(SlimeClapPlugin *p) {
    memset(p->eff_params, 0, sizeof(p->eff_params));
    for (uint32_t i = 0; i < SLIME_CLAP_PARAM_COUNT; i++) {
        slime_update_eff_param(p, i);
    }
}

static void slime_sync_base_params(SlimeClapPlugin *p) {
    memset(p->base_params, 0, sizeof(p->base_params));
    for (uint32_t i = 0; i < SLIME_CLAP_PARAM_COUNT; i++) {
        const SlimeClapParamDesc *d = &SLIME_CLAP_PARAMS[i];
        double v = slime_clamp_d(slime_load_param_val(p, i), p->param_min[i], p->param_max[i]);
        if (d->stepped) v = (double)(int64_t)v;
        slime_store_param_val(p, i, v);
        slime_write_param_raw(p->base_params, d, v);
    }
    slime_sync_eff_params(p);
}

static int32_t slime_find_param_idx(SlimeClapPlugin *p, clap_id id, void *cookie) {
    if (cookie) {
        uintptr_t base = (uintptr_t)p->param_cookie_idx;
        uintptr_t end = base + sizeof(uint32_t) * SLIME_CLAP_PARAM_COUNT;
        uintptr_t addr = (uintptr_t)cookie;
        if (addr >= base && addr < end && ((addr - base) % sizeof(uint32_t)) == 0) {
            uint32_t idx = *(const uint32_t *)cookie;
            if (idx < SLIME_CLAP_PARAM_COUNT && SLIME_CLAP_PARAMS[idx].id == id) {
                return (int32_t)idx;
            }
        }
    }
    for (uint32_t i = 0; i < SLIME_CLAP_PARAM_COUNT; i++) {
        if (SLIME_CLAP_PARAMS[i].id == id) return (int32_t)i;
    }
    return -1;
}

static void slime_init_param_tables(SlimeClapPlugin *p) {
    _Alignas(16) uint8_t defs[SLIME_CLAP_PARAMS_SIZE > 0 ? SLIME_CLAP_PARAMS_SIZE : 16];
    _Alignas(16) uint8_t mins[SLIME_CLAP_PARAMS_SIZE > 0 ? SLIME_CLAP_PARAMS_SIZE : 16];
    _Alignas(16) uint8_t maxs[SLIME_CLAP_PARAMS_SIZE > 0 ? SLIME_CLAP_PARAMS_SIZE : 16];
    memset(defs, 0, sizeof(defs));
    memset(mins, 0, sizeof(mins));
    memset(maxs, 0, sizeof(maxs));
    slime_clap_bind_defaults(defs);
    slime_clap_bind_mins(mins);
    slime_clap_bind_maxs(maxs);

    for (uint32_t i = 0; i < SLIME_CLAP_PARAM_COUNT; i++) {
        const SlimeClapParamDesc *d = &SLIME_CLAP_PARAMS[i];
        double dv = SLIME_CLAP_HAS_DEFAULTS ? slime_read_param_raw(defs, d) : d->fallback_default;
        double lo = SLIME_CLAP_HAS_MINS ? slime_read_param_raw(mins, d) : d->fallback_min;
        double hi = SLIME_CLAP_HAS_MAXS ? slime_read_param_raw(maxs, d) : d->fallback_max;
        if (!slime_is_finite(lo)) lo = d->fallback_min;
        if (!slime_is_finite(hi)) hi = d->fallback_max;
        if (hi < lo) hi = lo;
        if (!slime_is_finite(dv)) dv = lo;
        if (dv < lo) lo = dv;
        if (dv > hi) hi = dv;
        p->param_min[i] = lo;
        p->param_max[i] = hi;
        p->param_def[i] = slime_clamp_d(dv, lo, hi);
        slime_store_param_val(p, i, p->param_def[i]);
        p->param_mod[i] = 0.0;
        p->param_cookie_idx[i] = i;
    }
    slime_sync_base_params(p);
}

static void slime_apply_event(SlimeClapPlugin *p, const slime_dsp_vtable_t *vt, const clap_event_header_t *hdr) {
    if (!hdr || hdr->size < sizeof(clap_event_header_t) || hdr->space_id != CLAP_CORE_EVENT_SPACE_ID) return;
    switch (hdr->type) {
        case CLAP_EVENT_PARAM_VALUE: {
            if (hdr->size < sizeof(clap_event_param_value_t)) return;
            const clap_event_param_value_t *ev = (const clap_event_param_value_t *)hdr;
            if (!slime_is_finite(ev->value)) return;
            int32_t idx = slime_find_param_idx(p, ev->param_id, ev->cookie);
            if (idx < 0) return;
            uint32_t uidx = (uint32_t)idx;
            double v = slime_clamp_d(ev->value, p->param_min[uidx], p->param_max[uidx]);
            if (SLIME_CLAP_PARAMS[uidx].stepped) v = (double)(int64_t)v;
            slime_store_param_val(p, uidx, v);
            slime_write_param_raw(p->base_params, &SLIME_CLAP_PARAMS[uidx], v);
            slime_update_eff_param(p, uidx);
            break;
        }
        case CLAP_EVENT_PARAM_MOD: {
            if (hdr->size < sizeof(clap_event_param_mod_t)) return;
            const clap_event_param_mod_t *ev = (const clap_event_param_mod_t *)hdr;
            if (!slime_is_finite(ev->amount)) return;
            int32_t idx = slime_find_param_idx(p, ev->param_id, ev->cookie);
            if (idx < 0) return;
            uint32_t uidx = (uint32_t)idx;
            p->param_mod[uidx] = ev->amount;
            slime_update_eff_param(p, uidx);
            break;
        }
        case CLAP_EVENT_NOTE_ON: {
            if (hdr->size < sizeof(clap_event_note_t) || !vt->event) return;
            const clap_event_note_t *ev = (const clap_event_note_t *)hdr;
            if (ev->key < 0 || ev->key > 127 || ev->channel < 0) return;
            float vel = (float)slime_clamp_d(ev->velocity, 0.0, 1.0);
            vt->event(p->state, SLIME_DSP_CMD_NOTE_ON, (uint32_t)ev->channel, (uint32_t)ev->key, vel, p->sample_rate);
            break;
        }
        case CLAP_EVENT_NOTE_OFF:
        case CLAP_EVENT_NOTE_CHOKE: {
            if (hdr->size < sizeof(clap_event_note_t) || !vt->event) return;
            const clap_event_note_t *ev = (const clap_event_note_t *)hdr;
            uint32_t key = ev->key < 0 ? 0xFFFFFFFFu : (uint32_t)ev->key;
            uint32_t ch = ev->channel < 0 ? 0u : (uint32_t)ev->channel;
            vt->event(p->state, SLIME_DSP_CMD_NOTE_OFF, ch, key, 0.0f, p->sample_rate);
            break;
        }
        case CLAP_EVENT_MIDI: {
            if (hdr->size < sizeof(clap_event_midi_t) || !vt->event) return;
            const clap_event_midi_t *ev = (const clap_event_midi_t *)hdr;
            uint8_t status = ev->data[0] & 0xF0u;
            uint32_t ch = ev->data[0] & 0x0Fu;
            uint32_t d1 = ev->data[1] & 0x7Fu;
            uint32_t d2 = ev->data[2] & 0x7Fu;
            if (status == 0x90u && d2 > 0u) {
                vt->event(p->state, SLIME_DSP_CMD_NOTE_ON, ch, d1, (float)d2 / 127.0f, p->sample_rate);
            } else if (status == 0x80u || (status == 0x90u && d2 == 0u)) {
                vt->event(p->state, SLIME_DSP_CMD_NOTE_OFF, ch, d1, 0.0f, p->sample_rate);
            } else if (status == 0xB0u && (d1 == 120u || d1 == 123u)) {
                vt->event(p->state, SLIME_DSP_CMD_ALL_NOTES_OFF, ch, 0u, 0.0f, p->sample_rate);
            }
            break;
        }
        default:
            break;
    }
}

/* ---- clap_plugin_audio_ports ---- */
static uint32_t CLAP_ABI ext_audio_ports_count(const clap_plugin_t *plugin, bool is_input) {
    (void)plugin;
    return is_input ? (uint32_t)SLIME_CLAP_HAS_AUDIO_INPUTS : 1u;
}

static bool CLAP_ABI ext_audio_ports_get(const clap_plugin_t *plugin, uint32_t index, bool is_input, clap_audio_port_info_t *info) {
    (void)plugin;
    if ((is_input && !SLIME_CLAP_HAS_AUDIO_INPUTS) || index != 0u || !info) return false;
    memset(info, 0, sizeof(*info));
    info->id = 0u;
    memcpy(info->name, is_input ? "Main In" : "Main Out", is_input ? 8u : 9u);
    info->flags = CLAP_AUDIO_PORT_IS_MAIN;
    info->channel_count = 2u;
    info->port_type = CLAP_PORT_STEREO;
    info->in_place_pair = CLAP_INVALID_ID;
    return true;
}

static const clap_plugin_audio_ports_t g_ext_audio_ports = {
    .count = ext_audio_ports_count,
    .get = ext_audio_ports_get,
};

/* ---- clap_plugin_note_ports ---- */
static uint32_t CLAP_ABI ext_note_ports_count(const clap_plugin_t *plugin, bool is_input) {
    (void)plugin;
    return is_input ? (uint32_t)SLIME_CLAP_HAS_EVENT : 0u;
}

static bool CLAP_ABI ext_note_ports_get(const clap_plugin_t *plugin, uint32_t index, bool is_input, clap_note_port_info_t *info) {
    (void)plugin;
    if (!is_input || !SLIME_CLAP_HAS_EVENT || index != 0u || !info) return false;
    memset(info, 0, sizeof(*info));
    info->id = 0u;
    info->supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
    info->preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
    memcpy(info->name, "Notes", 6);
    return true;
}

static const clap_plugin_note_ports_t g_ext_note_ports = {
    .count = ext_note_ports_count,
    .get = ext_note_ports_get,
};

/* ---- clap_plugin_params ---- */
static uint32_t CLAP_ABI ext_params_count(const clap_plugin_t *plugin) {
    (void)plugin;
    return SLIME_CLAP_PARAM_COUNT;
}

static bool CLAP_ABI ext_params_get_info(const clap_plugin_t *plugin, uint32_t idx, clap_param_info_t *info) {
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
    if (!p || !info || idx >= SLIME_CLAP_PARAM_COUNT) return false;
    const SlimeClapParamDesc *d = &SLIME_CLAP_PARAMS[idx];
    memset(info, 0, sizeof(*info));
    info->id = d->id;
    info->flags = CLAP_PARAM_IS_AUTOMATABLE | (d->stepped ? CLAP_PARAM_IS_STEPPED : CLAP_PARAM_IS_MODULATABLE);
    info->cookie = &p->param_cookie_idx[idx];
    size_t nlen = strlen(d->name);
    if (nlen >= CLAP_NAME_SIZE) nlen = CLAP_NAME_SIZE - 1;
    memcpy(info->name, d->name, nlen);
    info->name[nlen] = '\0';
    memcpy(info->module, "Params", 7);
    info->min_value = p->param_min[idx];
    info->max_value = p->param_max[idx];
    info->default_value = p->param_def[idx];
    return true;
}

static bool CLAP_ABI ext_params_get_value(const clap_plugin_t *plugin, clap_id param_id, double *out_value) {
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
    if (!p || !out_value) return false;
    int32_t idx = slime_find_param_idx(p, param_id, NULL);
    if (idx < 0) return false;
    *out_value = slime_load_param_val(p, (uint32_t)idx);
    return true;
}

static bool CLAP_ABI ext_params_value_to_text(const clap_plugin_t *plugin, clap_id param_id, double value, char *out_buf, uint32_t cap) {
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
    if (!p) return false;
    int32_t idx = slime_find_param_idx(p, param_id, NULL);
    if (idx < 0) return false;
    return slime_format_value(value, SLIME_CLAP_PARAMS[idx].stepped, out_buf, cap);
}

static bool CLAP_ABI ext_params_text_to_value(const clap_plugin_t *plugin, clap_id param_id, const char *text, double *out_value) {
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
    if (!p || !out_value) return false;
    int32_t idx = slime_find_param_idx(p, param_id, NULL);
    if (idx < 0) return false;
    double parsed = 0.0;
    if (!slime_parse_value(text, &parsed)) return false;
    double clamped = slime_clamp_d(parsed, p->param_min[idx], p->param_max[idx]);
    if (SLIME_CLAP_PARAMS[idx].stepped) clamped = (double)(int64_t)clamped;
    *out_value = clamped;
    return true;
}

static void CLAP_ABI ext_params_flush(const clap_plugin_t *plugin, const clap_input_events_t *in, const clap_output_events_t *out) {
    (void)out;
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
    if (!p || !in || !in->size || !in->get) return;
    const slime_dsp_vtable_t *vt = atomic_load_explicit(&p->active_vtable, memory_order_acquire);
    uint32_t count = in->size(in);
    for (uint32_t i = 0; i < count; i++) {
        slime_apply_event(p, vt, in->get(in, i));
    }
}

static const clap_plugin_params_t g_ext_params = {
    .count = ext_params_count,
    .get_info = ext_params_get_info,
    .get_value = ext_params_get_value,
    .value_to_text = ext_params_value_to_text,
    .text_to_value = ext_params_text_to_value,
    .flush = ext_params_flush,
};

/* ---- clap_plugin_state ---- */
static void put_u32_le(uint8_t *dst, uint32_t v) {
    dst[0] = (uint8_t)(v & 0xFFu);
    dst[1] = (uint8_t)((v >> 8) & 0xFFu);
    dst[2] = (uint8_t)((v >> 16) & 0xFFu);
    dst[3] = (uint8_t)((v >> 24) & 0xFFu);
}

static uint32_t get_u32_le(const uint8_t *src) {
    return (uint32_t)src[0] | ((uint32_t)src[1] << 8) | ((uint32_t)src[2] << 16) | ((uint32_t)src[3] << 24);
}

static bool write_all(const clap_ostream_t *stream, const uint8_t *buf, size_t len) {
    size_t written = 0;
    while (written < len) {
        int64_t n = stream->write(stream, buf + written, len - written);
        if (n <= 0) return false;
        written += (size_t)n;
    }
    return true;
}

static bool read_all(const clap_istream_t *stream, uint8_t *buf, size_t len) {
    size_t got = 0;
    while (got < len) {
        int64_t n = stream->read(stream, buf + got, len - got);
        if (n <= 0) return false;
        got += (size_t)n;
    }
    return true;
}

static bool CLAP_ABI ext_state_save(const clap_plugin_t *plugin, const clap_ostream_t *stream) {
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
    if (!p || !stream || !stream->write) return false;
    uint8_t *buf = p->state_staging;
    memset(buf, 0, SLIME_STATE_TOTAL_BYTES);
    put_u32_le(buf + 0, SLIME_STATE_MAGIC);
    put_u32_le(buf + 4, SLIME_STATE_VERSION);
    put_u32_le(buf + 8, SLIME_CLAP_PARAM_COUNT);
    put_u32_le(buf + 12, SLIME_CLAP_STATE_SIZE);
    size_t off = SLIME_STATE_HEADER_BYTES;
    for (uint32_t i = 0; i < SLIME_CLAP_PARAM_COUNT; i++) {
        double v = slime_clamp_d(slime_load_param_val(p, i), p->param_min[i], p->param_max[i]);
        memcpy(buf + off, &v, sizeof(v));
        off += sizeof(v);
    }
    if (SLIME_CLAP_STATE_SIZE > 0) {
        memcpy(buf + off, p->state, SLIME_CLAP_STATE_SIZE);
    }
    return write_all(stream, buf, SLIME_STATE_TOTAL_BYTES);
}

static bool CLAP_ABI ext_state_load(const clap_plugin_t *plugin, const clap_istream_t *stream) {
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
    if (!p || !stream || !stream->read) return false;
    uint8_t *buf = p->state_staging;
    if (!read_all(stream, buf, SLIME_STATE_TOTAL_BYTES)) return false;
    if (get_u32_le(buf + 0) != SLIME_STATE_MAGIC) return false;
    if (get_u32_le(buf + 4) != SLIME_STATE_VERSION) return false;
    if (get_u32_le(buf + 8) != SLIME_CLAP_PARAM_COUNT) return false;
    if (get_u32_le(buf + 12) != SLIME_CLAP_STATE_SIZE) return false;

    double next_vals[SLIME_MAX_PARAMS];
    size_t off = SLIME_STATE_HEADER_BYTES;
    for (uint32_t i = 0; i < SLIME_CLAP_PARAM_COUNT; i++) {
        double v = 0.0;
        memcpy(&v, buf + off, sizeof(v));
        off += sizeof(v);
        if (!slime_is_finite(v) || v < p->param_min[i] || v > p->param_max[i]) {
            return false;
        }
        next_vals[i] = slime_clamp_d(v, p->param_min[i], p->param_max[i]);
    }
    for (uint32_t i = 0; i < SLIME_CLAP_PARAM_COUNT; i++) {
        slime_store_param_val(p, i, next_vals[i]);
        p->param_mod[i] = 0.0;
    }
    slime_sync_base_params(p);
    if (SLIME_CLAP_STATE_SIZE > 0) {
        memcpy(p->state, buf + off, SLIME_CLAP_STATE_SIZE);
    }
    if (p->host && p->host->get_extension) {
        const clap_host_params_t *hp =
            (const clap_host_params_t *)p->host->get_extension(p->host, CLAP_EXT_PARAMS);
        if (hp && hp->rescan) {
            hp->rescan(p->host, CLAP_PARAM_RESCAN_VALUES);
        }
    }
    return true;
}

static const clap_plugin_state_t g_ext_state = {
    .save = ext_state_save,
    .load = ext_state_load,
};

/* ---- Optional slime.hotswap extension ---- */
static bool CLAP_ABI ext_hotswap_swap(const clap_plugin_t *plugin, const slime_dsp_vtable_t *next_vtable) {
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
#if SLIME_CLAP_HAS_AUDIO_INPUTS
    if (!p || !next_vtable || !next_vtable->process_fx) return false;
#else
    if (!p || !next_vtable || !next_vtable->process) return false;
#endif
    const slime_dsp_vtable_t *prev = atomic_exchange_explicit(&p->active_vtable, next_vtable, memory_order_seq_cst);
    /* Wait for any in-flight audio callback that observed `prev` to exit. */
    uint64_t seen = atomic_load_explicit(&p->rt_seq, memory_order_seq_cst);
    if ((seen & 1u) != 0u) {
        while (atomic_load_explicit(&p->rt_seq, memory_order_acquire) == seen) {
#if defined(__aarch64__)
            __asm__ __volatile__("yield");
#elif defined(__x86_64__)
            __asm__ __volatile__("pause");
#endif
        }
    }
    if (prev) {
        atomic_store_explicit(&p->retired_epoch, prev->epoch, memory_order_release);
    }
    return true;
}

static uint64_t CLAP_ABI ext_hotswap_active_epoch(const clap_plugin_t *plugin) {
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
    if (!p) return 0u;
    const slime_dsp_vtable_t *vt = atomic_load_explicit(&p->active_vtable, memory_order_acquire);
    return vt ? vt->epoch : 0u;
}

static uint64_t CLAP_ABI ext_hotswap_retired_epoch(const clap_plugin_t *plugin) {
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
    return p ? atomic_load_explicit(&p->retired_epoch, memory_order_acquire) : 0u;
}

static const slime_clap_ext_hotswap_t g_ext_hotswap = {
    .abi_version = SLIME_CLAP_HOTSWAP_ABI_VERSION,
    .state_size = SLIME_CLAP_STATE_SIZE,
    .params_size = SLIME_CLAP_PARAMS_SIZE,
    .cmd_size = SLIME_CLAP_CMD_SIZE,
    .swap_dsp = ext_hotswap_swap,
    .active_epoch = ext_hotswap_active_epoch,
    .retired_epoch = ext_hotswap_retired_epoch,
};

/* ---- clap_plugin_render ---- */
static bool CLAP_ABI ext_render_has_hard_realtime_requirement(const clap_plugin_t *plugin) {
    (void)plugin;
    return true;
}

static bool CLAP_ABI ext_render_set(const clap_plugin_t *plugin, clap_plugin_render_mode mode) {
    (void)plugin;
    return mode == CLAP_RENDER_REALTIME || mode == CLAP_RENDER_OFFLINE;
}

static const clap_plugin_render_t g_ext_render = {
    .has_hard_realtime_requirement = ext_render_has_hard_realtime_requirement,
    .set = ext_render_set,
};

/* ---- clap_plugin lifecycle ---- */
static bool CLAP_ABI plugin_init(const clap_plugin_t *plugin) {
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
    if (!p) return false;
    for (uint32_t i = 0; i < SLIME_CLAP_PARAM_COUNT; i++) {
        const SlimeClapParamDesc *d = &SLIME_CLAP_PARAMS[i];
        if ((size_t)d->offset > (size_t)SLIME_CLAP_PARAMS_SIZE ||
            (size_t)d->size > (size_t)SLIME_CLAP_PARAMS_SIZE - (size_t)d->offset) {
            return false;
        }
    }
    p->sample_rate = 48000.0f;
    p->min_frames = 0u;
    p->max_frames = 0u;
    atomic_store_explicit(&p->active_vtable, &g_default_vtable, memory_order_release);
    atomic_store_explicit(&p->rt_seq, 0u, memory_order_release);
    atomic_store_explicit(&p->rt_epoch, 0u, memory_order_release);
    atomic_store_explicit(&p->retired_epoch, 0u, memory_order_release);
    memset(p->state, 0, sizeof(p->state));
    slime_init_param_tables(p);
    slime_clap_bind_init(p->state, p->sample_rate);
    p->initialized = true;
    return true;
}

static void CLAP_ABI plugin_destroy(const clap_plugin_t *plugin) {
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
    free(p);
}

static bool CLAP_ABI plugin_activate(const clap_plugin_t *plugin, double sample_rate, uint32_t min_frames, uint32_t max_frames) {
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
    if (!p || !slime_is_finite(sample_rate) || sample_rate <= 0.0 || max_frames == 0u || min_frames > max_frames) {
        return false;
    }
    p->sample_rate = (float)sample_rate;
    p->min_frames = min_frames;
    p->max_frames = max_frames;
    memset(p->state, 0, sizeof(p->state));
    slime_clap_bind_init(p->state, p->sample_rate);
    p->active = true;
    p->processing = false;
    return true;
}

static void CLAP_ABI plugin_deactivate(const clap_plugin_t *plugin) {
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
    if (!p) return;
    p->processing = false;
    p->active = false;
}

static bool CLAP_ABI plugin_start_processing(const clap_plugin_t *plugin) {
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
    if (!p || !p->active) return false;
    p->processing = true;
    return true;
}

static void CLAP_ABI plugin_stop_processing(const clap_plugin_t *plugin) {
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
    if (!p) return;
    p->processing = false;
}

static void CLAP_ABI plugin_reset(const clap_plugin_t *plugin) {
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
    if (!p) return;
    memset(p->state, 0, sizeof(p->state));
    slime_clap_bind_init(p->state, p->sample_rate);
    for (uint32_t i = 0; i < SLIME_CLAP_PARAM_COUNT; i++) {
        p->param_mod[i] = 0.0;
    }
    slime_sync_eff_params(p);
}

static bool slime_bufs_overlap(const float *a, const float *b, uint32_t frames) {
    size_t nbytes = (size_t)frames * sizeof(float);
    uintptr_t aa = (uintptr_t)a;
    uintptr_t ba = (uintptr_t)b;
    if (nbytes > UINTPTR_MAX - aa || nbytes > UINTPTR_MAX - ba) return true;
    return aa < ba + nbytes && ba < aa + nbytes;
}

static clap_process_status CLAP_ABI plugin_process(const clap_plugin_t *plugin, const clap_process_t *process) {
    SlimeClapPlugin *p = (SlimeClapPlugin *)plugin->plugin_data;
    if (!p || !process || !p->active || !p->processing) return CLAP_PROCESS_ERROR;
    if ((process->audio_inputs_count > 0u && !process->audio_inputs) ||
        (process->audio_outputs_count > 0u && !process->audio_outputs)) {
        return CLAP_PROCESS_ERROR;
    }
    const clap_input_events_t *in_ev = process->in_events;
    if (in_ev && ((in_ev->size != NULL) != (in_ev->get != NULL))) {
        return CLAP_PROCESS_ERROR;
    }
    uint32_t ev_count = (in_ev && in_ev->size) ? in_ev->size(in_ev) : 0u;
    for (uint32_t i = 0u; i < ev_count; i++) {
        const clap_event_header_t *hdr = in_ev->get(in_ev, i);
        if (!hdr) continue;
        if (hdr->size < sizeof(clap_event_header_t)) {
            return CLAP_PROCESS_ERROR;
        }
    }
    uint32_t frames = process->frames_count;
    bool has_out = (frames > 0u && process->audio_outputs_count > 0u && process->audio_outputs != NULL);
    const float *in_left = NULL;
    const float *in_right = NULL;
    float *left = NULL;
    float *right = NULL;
    clap_audio_buffer_t *out = NULL;
    if (has_out) {
        if (frames < p->min_frames || frames > p->max_frames || (size_t)frames > SIZE_MAX / sizeof(float)) {
            return CLAP_PROCESS_ERROR;
        }
        out = &process->audio_outputs[0];
        if (out->channel_count < 2u || !out->data32 || !out->data32[0] || !out->data32[1]) {
            return CLAP_PROCESS_ERROR;
        }
        left = out->data32[0];
        right = out->data32[1];
        if (slime_bufs_overlap(left, right, frames)) {
            return CLAP_PROCESS_ERROR;
        }
#if SLIME_CLAP_HAS_AUDIO_INPUTS
        if (process->audio_inputs_count < 1u || !process->audio_inputs || process->audio_inputs[0].channel_count < 2u || !process->audio_inputs[0].data32 || !process->audio_inputs[0].data32[0] || !process->audio_inputs[0].data32[1]) {
            return CLAP_PROCESS_ERROR;
        }
        in_left = process->audio_inputs[0].data32[0];
        in_right = process->audio_inputs[0].data32[1];
#endif
        for (uint32_t bi = 0u; bi < process->audio_inputs_count; bi++) {
            const clap_audio_buffer_t *in = &process->audio_inputs[bi];
            if (!in->data32) continue;
            for (uint32_t ch = 0u; ch < in->channel_count; ch++) {
                const float *src = in->data32[ch];
                if (!src) continue;
                if (slime_bufs_overlap(src, left, frames) || slime_bufs_overlap(src, right, frames)) {
                    return CLAP_PROCESS_ERROR;
                }
            }
        }
    }

    uint64_t seq = atomic_load_explicit(&p->rt_seq, memory_order_relaxed);
    atomic_store_explicit(&p->rt_seq, seq + 1u, memory_order_seq_cst);
    const slime_dsp_vtable_t *vt = atomic_load_explicit(&p->active_vtable, memory_order_seq_cst);

    if (!has_out) {
        for (uint32_t i = 0u; i < ev_count; i++) {
            const clap_event_header_t *hdr = in_ev->get(in_ev, i);
            if (!hdr) continue;
            slime_apply_event(p, vt, hdr);
        }
        atomic_store_explicit(&p->rt_epoch, vt->epoch, memory_order_release);
        atomic_store_explicit(&p->rt_seq, seq + 2u, memory_order_release);
        return CLAP_PROCESS_CONTINUE;
    }

    uint32_t cursor = 0u;
    for (uint32_t i = 0u; i < ev_count; i++) {
        const clap_event_header_t *hdr = in_ev->get(in_ev, i);
        if (!hdr) continue;
        uint32_t ev_time = hdr->time;
        if (ev_time > frames) ev_time = frames;
        if (ev_time > cursor) {
#if SLIME_CLAP_HAS_AUDIO_INPUTS
            vt->process_fx(p->state, p->eff_params, p->sample_rate, in_left + cursor, in_right + cursor, left + cursor, right + cursor, ev_time - cursor);
#else
            vt->process(p->state, p->eff_params, p->sample_rate, left + cursor, right + cursor, ev_time - cursor);
#endif
            cursor = ev_time;
        }
        slime_apply_event(p, vt, hdr);
    }
    if (cursor < frames) {
#if SLIME_CLAP_HAS_AUDIO_INPUTS
        vt->process_fx(p->state, p->eff_params, p->sample_rate, in_left + cursor, in_right + cursor, left + cursor, right + cursor, frames - cursor);
#else
        vt->process(p->state, p->eff_params, p->sample_rate, left + cursor, right + cursor, frames - cursor);
#endif
    }
    (void)in_left; (void)in_right;

    atomic_store_explicit(&p->rt_epoch, vt->epoch, memory_order_release);
    atomic_store_explicit(&p->rt_seq, seq + 2u, memory_order_release);

    bool const_l = true;
    bool const_r = true;
    float first_l = slime_sanitize_f32(left[0]);
    float first_r = slime_sanitize_f32(right[0]);
    left[0] = first_l;
    right[0] = first_r;
    for (uint32_t i = 1u; i < frames; i++) {
        float l = slime_sanitize_f32(left[i]);
        float r = slime_sanitize_f32(right[i]);
        left[i] = l;
        right[i] = r;
        if (l != first_l) const_l = false;
        if (r != first_r) const_r = false;
    }
    out->constant_mask = (const_l ? 1ULL : 0ULL) | (const_r ? 2ULL : 0ULL);
    return CLAP_PROCESS_CONTINUE;
}

static const void *CLAP_ABI plugin_get_extension(const clap_plugin_t *plugin, const char *id) {
    (void)plugin;
    if (!id) return NULL;
    if (strcmp(id, CLAP_EXT_AUDIO_PORTS) == 0) return &g_ext_audio_ports;
    if (strcmp(id, CLAP_EXT_NOTE_PORTS) == 0) return &g_ext_note_ports;
    if (strcmp(id, CLAP_EXT_PARAMS) == 0) return &g_ext_params;
    if (strcmp(id, CLAP_EXT_STATE) == 0) return &g_ext_state;
    if (strcmp(id, CLAP_EXT_RENDER) == 0) return &g_ext_render;
    if (strcmp(id, SLIME_CLAP_EXT_HOTSWAP) == 0) return &g_ext_hotswap;
    return NULL;
}

static void CLAP_ABI plugin_on_main_thread(const clap_plugin_t *plugin) {
    (void)plugin;
}

static const char *const g_plugin_features[] = {
#if SLIME_CLAP_HAS_AUDIO_INPUTS
    CLAP_PLUGIN_FEATURE_AUDIO_EFFECT, CLAP_PLUGIN_FEATURE_FILTER, CLAP_PLUGIN_FEATURE_STEREO,
#else
    CLAP_PLUGIN_FEATURE_INSTRUMENT, CLAP_PLUGIN_FEATURE_SYNTHESIZER, CLAP_PLUGIN_FEATURE_STEREO,
#endif
    NULL,
};

static const clap_plugin_descriptor_t g_plugin_desc = {
    .clap_version = CLAP_VERSION_INIT,
    .id = SLIME_CLAP_PLUGIN_ID,
    .name = SLIME_CLAP_PLUGIN_NAME,
    .vendor = SLIME_CLAP_PLUGIN_VENDOR,
    .url = "https://github.com/slime-lang/slime",
    .manual_url = "",
    .support_url = "",
    .version = SLIME_CLAP_PLUGIN_VERSION,
    .description = "Zero-allocation Slime DSP cartridge CLAP 1.2 plugin",
    .features = g_plugin_features,
};

static uint32_t CLAP_ABI factory_get_plugin_count(const clap_plugin_factory_t *factory) {
    (void)factory;
    return 1u;
}

static const clap_plugin_descriptor_t *CLAP_ABI factory_get_plugin_descriptor(const clap_plugin_factory_t *factory, uint32_t index) {
    (void)factory;
    return index == 0u ? &g_plugin_desc : NULL;
}

static const clap_plugin_t *CLAP_ABI factory_create_plugin(const clap_plugin_factory_t *factory, const clap_host_t *host, const char *plugin_id) {
    (void)factory;
    if (!host || !plugin_id || !clap_version_is_compatible(host->clap_version)) return NULL;
    if (strcmp(plugin_id, g_plugin_desc.id) != 0) return NULL;
    SlimeClapPlugin *p = (SlimeClapPlugin *)calloc(1, sizeof(SlimeClapPlugin));
    if (!p) return NULL;
    p->host = host;
    p->plugin.desc = &g_plugin_desc;
    p->plugin.plugin_data = p;
    p->plugin.init = plugin_init;
    p->plugin.destroy = plugin_destroy;
    p->plugin.activate = plugin_activate;
    p->plugin.deactivate = plugin_deactivate;
    p->plugin.start_processing = plugin_start_processing;
    p->plugin.stop_processing = plugin_stop_processing;
    p->plugin.reset = plugin_reset;
    p->plugin.process = plugin_process;
    p->plugin.get_extension = plugin_get_extension;
    p->plugin.on_main_thread = plugin_on_main_thread;
    atomic_store_explicit(&p->active_vtable, &g_default_vtable, memory_order_release);
    return &p->plugin;
}

static const clap_plugin_factory_t g_plugin_factory = {
    .get_plugin_count = factory_get_plugin_count,
    .get_plugin_descriptor = factory_get_plugin_descriptor,
    .create_plugin = factory_create_plugin,
};

static _Atomic int32_t g_entry_refs = 0;

static bool CLAP_ABI entry_init(const char *plugin_path) {
    (void)plugin_path;
    atomic_fetch_add_explicit(&g_entry_refs, 1, memory_order_acq_rel);
    return true;
}

static void CLAP_ABI entry_deinit(void) {
    int32_t prev = atomic_load_explicit(&g_entry_refs, memory_order_acquire);
    while (prev > 0) {
        if (atomic_compare_exchange_weak_explicit(&g_entry_refs, &prev, prev - 1, memory_order_acq_rel, memory_order_acquire)) {
            break;
        }
    }
}

static const void *CLAP_ABI entry_get_factory(const char *factory_id) {
    if (!factory_id) return NULL;
    if (strcmp(factory_id, CLAP_PLUGIN_FACTORY_ID) == 0) return &g_plugin_factory;
    return NULL;
}

CLAP_EXPORT const clap_plugin_entry_t clap_entry = {
    .clap_version = CLAP_VERSION_INIT,
    .init = entry_init,
    .deinit = entry_deinit,
    .get_factory = entry_get_factory,
};
