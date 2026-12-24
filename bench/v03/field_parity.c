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
#define ARGS 5
extern void *rust_w3_aos_new(uint32_t,uint32_t);
extern void rust_w3_aos_update(void *,uint32_t);
extern uint32_t rust_w3_aos_field_bits(const void *,uint32_t *,uint32_t);
extern void rust_w3_aos_free(void *);
extern void *rust_w3_vec_soa_new(uint32_t,uint32_t);
extern void rust_w3_vec_soa_update(void *,uint32_t);
extern uint32_t rust_w3_vec_soa_field_bits(const void *,uint32_t *,uint32_t);
extern void rust_w3_vec_soa_free(void *);
extern void *rust_w3_scalar_soa_new(uint32_t,uint32_t);
extern void rust_w3_scalar_soa_update(void *,uint32_t);
extern uint32_t rust_w3_scalar_soa_field_bits(const void *,uint32_t *,uint32_t);
extern void rust_w3_scalar_soa_free(void *);
extern void *rust_w3_id_soa_new(uint32_t,uint32_t);
extern void rust_w3_id_soa_update(void *,uint32_t);
extern uint32_t rust_w3_id_soa_field_bits(const void *,uint32_t *,uint32_t);
extern void rust_w3_id_soa_free(void *);
#else
#include "w2_stable_filter.h"
#define WORLD FilterWorld
#define SLIME_DESTROY slime_filterworld_destroy
#define SLIME_INIT(w,n,a,b,c) w2_init_into(w,n,a,b,c)
#define SLIME_UPDATE(w,a) w2_filter_only(w)
#define SLIME_BITS(w,out) w2_field_bits(w,out)
#define ARGS 6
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
    const char *arm = argv[1];
    uint32_t n = number(argv[2]);
    uint32_t a = number(argv[3]);
#ifdef V03_W3
    uint32_t b = 0, c = number(argv[4]);
    (void)b;
#else
    uint32_t b = number(argv[4]), c = number(argv[5]);
#endif
    if (n > UINT32_MAX / 5) return 2;
    uint32_t cap = n * 5;
    uint32_t *words = calloc(cap ? cap : 1, sizeof(*words));
    if (!words) return 2;
    uint32_t count = 0;
    if (strcmp(arm, "slime_soa") == 0) {
        WORLD world = {0};
        SLIME_INIT(&world,n,a,b,c);
        SLIME_UPDATE(&world,a);
        SlimeMutSlice_U32 out = { words, cap };
        count = SLIME_BITS(&world,out);
        SLIME_DESTROY(&world);
    }
#ifdef V03_W3
#define RUST_ARM(name) else if (strcmp(arm, "rust_" #name) == 0) { \
        void *world = rust_w3_##name##_new(n,c); \
        rust_w3_##name##_update(world,a); \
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
        rust_w2_##name##_filter(world); \
        count = rust_w2_##name##_field_bits(world,words,cap); \
        rust_w2_##name##_free(world); \
    }
    RUST_ARM(aos)
    RUST_ARM(scalar_soa)
    else if (strcmp(arm, "rust_handle_soa") == 0) {
        void *world = rust_w2_handle_soa_new(n,a,b,c,1);
        rust_w2_handle_soa_filter(world);
        count = rust_w2_handle_soa_field_bits(world,words,cap);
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
