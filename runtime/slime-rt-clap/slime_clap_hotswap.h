/* Optional lock-free live-reload extension for Slime CLAP 1.2 DSP plugins.
 * Allows `slime dev` or host shells to atomically swap compiled DSP function
 * pointers without locking or allocating on the real-time audio thread.
 */
#ifndef SLIME_CLAP_HOTSWAP_H
#define SLIME_CLAP_HOTSWAP_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include <clap/plugin.h>

#ifdef __cplusplus
extern "C" {
#endif

#define SLIME_CLAP_EXT_HOTSWAP "slime.hotswap"
#define SLIME_CLAP_HOTSWAP_ABI_VERSION 1u

typedef struct slime_dsp_vtable {
    uint64_t epoch;
    void (*process)(void *state_bytes,
                    const void *params_bytes,
                    float sample_rate,
                    float *left,
                    float *right,
                    size_t frames);
    void (*event)(void *state_bytes,
                  uint32_t kind,
                  uint32_t channel,
                  uint32_t key,
                  float velocity,
                  float sample_rate);
    void (*process_fx)(void *state_bytes, const void *params_bytes, float sample_rate,
                       const float *in_left, const float *in_right, float *left, float *right, size_t frames);
} slime_dsp_vtable_t;

typedef struct slime_clap_ext_hotswap {
    uint32_t abi_version;
    uint32_t state_size;
    uint32_t params_size;
    uint32_t cmd_size;
    bool(CLAP_ABI *swap_dsp)(const clap_plugin_t *plugin, const slime_dsp_vtable_t *next_vtable);
    uint64_t(CLAP_ABI *active_epoch)(const clap_plugin_t *plugin);
    uint64_t(CLAP_ABI *retired_epoch)(const clap_plugin_t *plugin);
} slime_clap_ext_hotswap_t;

#ifdef __cplusplus
}
#endif

#endif /* SLIME_CLAP_HOTSWAP_H */
