/* Untimed full-field evidence for W2/W3. Emits a u32 word count followed by
 * the exact IEEE-754 words in dense row order. Compiled once per workload. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef V03_W3
#include "w3_particles.h"
#define WORLD ParticleWorld
#define SLIME_DESTROY slime_particleworld_destroy
#define SLIME_INIT(w,n,a,b,c) w3_init_into(w,n,c)
#define SLIME_UPDATE(w,a) w3_update(w,a)
#define SLIME_BITS(w,out) w3_field_bits(w,out)
#define ARGS 6
extern void *rust_w3_aos_new(uint32_t,uint32_t);
extern void rust_w3_aos_reset(void *,uint32_t);
extern void rust_w3_aos_update(void *,uint32_t);
extern uint32_t rust_w3_aos_field_bits(const void *,uint32_t *,uint32_t);
extern void rust_w3_aos_free(void *);
extern void *rust_w3_vec_soa_new(uint32_t,uint32_t);
extern void rust_w3_vec_soa_reset(void *,uint32_t);
extern void rust_w3_vec_soa_update(void *,uint32_t);
extern uint32_t rust_w3_vec_soa_field_bits(const void *,uint32_t *,uint32_t);
extern void rust_w3_vec_soa_free(void *);
extern void *rust_w3_scalar_soa_new(uint32_t,uint32_t);
extern void rust_w3_scalar_soa_reset(void *,uint32_t);
extern void rust_w3_scalar_soa_update(void *,uint32_t);
extern uint32_t rust_w3_scalar_soa_field_bits(const void *,uint32_t *,uint32_t);
extern void rust_w3_scalar_soa_free(void *);
extern void *rust_w3_id_soa_new(uint32_t,uint32_t);
extern void rust_w3_id_soa_reset(void *,uint32_t);
extern void rust_w3_id_soa_update(void *,uint32_t);
extern uint32_t rust_w3_id_soa_field_bits(const void *,uint32_t *,uint32_t);
extern void rust_w3_id_soa_free(void *);
#else
#include "w2_stable_filter.h"
#define WORLD FilterWorld
#define SLIME_DESTROY slime_filterworld_destroy
#define SLIME_INIT(w,n,a,b,c) w2_init_plain_into(w,n,a,b,c)
#define SLIME_UPDATE(w,a) w2_filter_only(w)
#define SLIME_BITS(w,out) w2_field_bits(w,out)
#define ARGS 7
extern void *rust_w2_aos_new(uint32_t,uint32_t,uint32_t,uint32_t);
extern void rust_w2_aos_filter(void *);
extern uint32_t rust_w2_aos_field_bits(const void *,uint32_t *,uint32_t);
extern void rust_w2_aos_free(void *);
extern void *rust_w2_scalar_soa_new(uint32_t,uint32_t,uint32_t,uint32_t);
extern void rust_w2_scalar_soa_filter(void *);
extern uint32_t rust_w2_scalar_soa_field_bits(const void *,uint32_t *,uint32_t);
extern void rust_w2_scalar_soa_free(void *);
extern void *rust_w2_handle_soa_new(uint32_t,uint32_t,uint32_t,uint32_t,uint32_t);
extern void rust_w2_handle_soa_filter(void *);
extern uint32_t rust_w2_handle_soa_field_bits(const void *,uint32_t *,uint32_t);
extern uint32_t rust_w2_handle_soa_probe_bits(const void *,uint32_t *,uint32_t);
extern void rust_w2_handle_soa_free(void *);
#endif

static uint32_t number(const char *arg) {
    char *end;
    unsigned long value = strtoul(arg, &end, 10);
    if (!*arg || *end || value > UINT32_MAX) {
        fprintf(stderr, "invalid u32 argument: %s\n", arg);
        exit(2);
    }
    return (uint32_t)value;
}

int main(int argc, char **argv) {
    if (argc != ARGS) return 2;
    const char *arm = argv[1], *phase = argv[2];
    uint32_t n = number(argv[3]);
    uint32_t a = number(argv[4]);
#ifdef V03_W3
    uint32_t b = 0, c = number(argv[5]);
    (void)b;
    int constructed = strcmp(phase, "constructed") == 0;
    int warm = strcmp(phase, "warm_updated") == 0;
    if (!constructed && !warm && strcmp(phase, "updated") != 0) return 2;
#else
    uint32_t b = number(argv[5]), c = number(argv[6]);
    int constructed = strcmp(phase, "constructed") == 0;
    int probes = strcmp(phase, "probes") == 0;
    if (!constructed && !probes && strcmp(phase, "filtered") != 0) return 2;
#endif
    if (n > UINT32_MAX / 7) return 2;
    uint32_t cap = n * 7;
    uint32_t *words = calloc(cap ? cap : 1, sizeof(*words));
    if (!words) return 2;
    uint32_t count = 0;
    if (strcmp(arm, "slime_soa") == 0) {
        WORLD world = {0};
#ifdef V03_W2
        if (probes) w2_init_into(&world,n,a,b,c);
        else SLIME_INIT(&world,n,a,b,c);
#else
        SLIME_INIT(&world,n,a,b,c);
#endif
        if (!constructed) SLIME_UPDATE(&world,a);
#ifdef V03_W3
        if (warm) { w3_reset_in_place(&world,c); w3_update(&world,a); }
#endif
        SlimeMutSlice_U32 out = { words, cap };
#ifdef V03_W2
        count = probes ? w2_probe_bits(&world,out) : SLIME_BITS(&world,out);
#else
        count = SLIME_BITS(&world,out);
#endif
        SLIME_DESTROY(&world);
    }
#ifdef V03_W3
#define RUST_ARM(name) else if (strcmp(arm, "rust_" #name) == 0) { \
        void *world = rust_w3_##name##_new(n,c); \
        if (!constructed) rust_w3_##name##_update(world,a); \
        if (warm) { rust_w3_##name##_reset(world,c); rust_w3_##name##_update(world,a); } \
        count = rust_w3_##name##_field_bits(world,words,cap); \
        rust_w3_##name##_free(world); \
    }
    RUST_ARM(aos)
    RUST_ARM(vec_soa)
    RUST_ARM(scalar_soa)
    RUST_ARM(id_soa)
#else
#define RUST_ARM(name) else if (strcmp(arm, "rust_" #name) == 0) { \
        void *world = rust_w2_##name##_new(n,a,b,c); \
        if (!constructed) rust_w2_##name##_filter(world); \
        count = rust_w2_##name##_field_bits(world,words,cap); \
        rust_w2_##name##_free(world); \
    }
    RUST_ARM(aos)
    RUST_ARM(scalar_soa)
    else if (strcmp(arm, "rust_handle_soa") == 0) {
        void *world = rust_w2_handle_soa_new(n,a,b,c,probes ? 1 : 0);
        if (!constructed) rust_w2_handle_soa_filter(world);
        count = probes ? rust_w2_handle_soa_probe_bits(world,words,cap)
                       : rust_w2_handle_soa_field_bits(world,words,cap);
        rust_w2_handle_soa_free(world);
    }
#endif
    else { fprintf(stderr, "unknown arm: %s\n", arm); free(words); return 2; }
    if (count > cap || fwrite(&count,sizeof(count),1,stdout) != 1 ||
        fwrite(words,sizeof(*words),count,stdout) != count) {
        free(words);
        return 2;
    }
    free(words);
    return 0;
}
