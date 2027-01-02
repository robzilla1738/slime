/*
 * Minimal standalone C11 runtime for binaries emitted by the Slime self-hosted
 * compiler (`compiler/src/backend_c.slime`).
 *
 * Uses only ISO C11 + POSIX libc (zero Rust runtime dependency).
 * All arithmetic overflow helpers, slice bounds checks, and allocation
 * failures trap deterministically with non-zero exit code and stderr message.
 */

#ifndef _POSIX_C_SOURCE
#define _POSIX_C_SOURCE 200809L
#endif
#include <stdatomic.h>
#include <poll.h>
#include <signal.h>
#include <spawn.h>
#include <time.h>
#include <errno.h>
#include <inttypes.h>
#include <limits.h>
#include <math.h>
#include <float.h>
#include <stdbool.h>
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <dirent.h>
#include <fcntl.h>
#include <unistd.h>
#include <pthread.h>

/* Each entry and its captures live in the declaring lexical scope.
 * Pop before calling a guard so a trap there unwinds only older entries. */
typedef struct slime_guard {
    struct slime_guard *previous;
    void (*run)(void **);
    void **captures;
    bool on_error;
} slime_guard;

/* Branch-local view receivers need storage in the consuming scope.
 * Each slot starts empty. No heap box or duplicate backing is needed. */
typedef struct {
    void (*drop)(void **);
    void *slot;
} slime_receiver_slot;

static void slime_release_receivers(void **captures) {
    for (slime_receiver_slot *it = captures[0]; it->drop; ++it)
        it->drop(&it->slot);
}

static _Thread_local slime_guard *slime_top_guard;

static void slime_push_guard(slime_guard *guard, void (*run)(void **),
                             void **captures, bool on_error) {
    *guard = (slime_guard){slime_top_guard, run, captures, on_error};
    slime_top_guard = guard;
}

static void slime_pop_guard(bool failed) {
    slime_guard *entry = slime_top_guard;
    slime_top_guard = entry->previous;
    if (failed || !entry->on_error) entry->run(entry->captures);
}

static _Noreturn void slime_trap(const char *msg) {
    while (slime_top_guard) slime_pop_guard(true);
    fprintf(stderr, "slime trap: %s\n", msg);
    exit(101);
}

static void slime_unwind(size_t count, bool failed) {
    while (count-- > 0) {
        if (!slime_top_guard) slime_trap("invalid cleanup depth");
        slime_pop_guard(failed);
    }
}

typedef struct {
    const uint8_t *ptr;
    size_t len;
} slime_str;

typedef struct {
    uint8_t *ptr;
    size_t len;
    size_t cap;
} slime_string;

typedef struct {
    uint8_t *ptr;
    size_t len;
} slime_bytes_slice;

typedef struct {
    uint8_t *ptr;
    size_t len;
    size_t cap;
} slime_bytes_vec;

static inline void *slime_vec_reserve(void *ptr, size_t width, size_t *cap,
                                      size_t len, size_t extra) {
    if (extra > SIZE_MAX - len || len + extra > SIZE_MAX / width)
        slime_trap("vector capacity overflow");
    size_t required = len + extra;
    if (required <= *cap) return ptr;
    size_t next = *cap ? *cap : 8;
    if (next < required && next <= SIZE_MAX / width / 2) next *= 2;
    if (next < required || next > SIZE_MAX / width) next = required;
    void *grown = realloc(ptr, next * width);
    if (!grown) slime_trap("out of memory");
    *cap = next;
    return grown;
}

enum slime_vec_op { SLIME_GET, SLIME_REMOVE, SLIME_SWAP_REMOVE };

typedef enum { SL_HASH, SL_DUP, SL_FREE } slime_order_action;
typedef uint32_t (*slime_walk)(void *, slime_order_action, uint32_t);

/* A table owns dense typed rows and a two-way index. The reverse mapping
 * occupies the same slot array but is indexed by dense position. Slot reuse
 * is FIFO, and a handle is valid only for one arena and generation. */
typedef struct { uint32_t arena, slot, generation; } slime_table_id;
typedef struct { uint32_t dense, reverse, generation, next; } slime_table_slot;
typedef struct {
    unsigned char *rows;
    slime_table_slot *slots;
    size_t width;
    slime_walk visit_row;
    uint32_t len, capacity, slot_capacity, count, first, last, arena, retired, growth;
    bool visiting;
} slime_table;

static void slime_table_require_exclusive(const slime_table *t) {
    if (t->visiting) slime_trap("table callback alias");
}

static void slime_table_end(void **captures) {
    slime_table *t = captures[0];
    t->visiting = false;
}

static void slime_table_begin(slime_guard *guard, void **captures) {
    slime_table *t = captures[0];
    slime_table_require_exclusive(t);
    t->visiting = true;
    slime_push_guard(guard, slime_table_end, captures, false);
}

static _Atomic uint32_t slime_table_arena;

static slime_table slime_table_take(slime_table *source) {
    slime_table_require_exclusive(source);
    slime_table value = *source;
    *source = (slime_table){0};
    return value;
}

static void slime_table_replace(slime_table *target, slime_table value) {
    slime_table_require_exclusive(target);
    if (target->visit_row) {
        for (uint32_t i = 0; i < target->len; ++i)
            target->visit_row(target->rows + i * target->width, SL_FREE, 0);
    }
    free(target->rows);
    free(target->slots);
    *target = value;
}

static void slime_table_drop(void **captures) {
    slime_table_replace(captures[0], (slime_table){0});
}

typedef struct {
    size_t f_len, f_capacity, f_holes, f_retired_slots, f_growth_count, f_bytes_used;
} slime_table_stats;

static slime_table_stats slime_table_snapshot(const slime_table *t, size_t width) {
    if (width && t->len > SIZE_MAX / width) slime_trap("table byte count overflow");
    return (slime_table_stats){t->len, t->capacity, t->count - t->retired - t->len,
                               t->retired, t->growth, width * t->len};
}

static void slime_table_grow(slime_table *t, size_t cap) {
    if (cap > UINT32_MAX - t->retired || !t->width || cap > SIZE_MAX / t->width)
        slime_trap("table capacity overflow");
    size_t need = cap + t->retired;
    if (need > SIZE_MAX / sizeof(slime_table_slot)) slime_trap("table slot overflow");
    bool dense = cap > t->capacity;
    bool sparse = need > t->slot_capacity;
    if (!dense && !sparse) return;
    /* Leave both old buffers usable by unwinding guards on allocation failure. */
    slime_table_slot *slots = sparse ? malloc(need * sizeof(*slots)) : NULL;
    unsigned char *rows = dense ? malloc(cap * t->width) : NULL;
    if ((sparse && !slots) || (dense && !rows)) {
        free(slots);
        free(rows);
        slime_trap("out of memory");
    }
    if (dense) {
        if (t->len) memcpy(rows, t->rows, t->len * t->width);
        free(t->rows);
        t->rows = rows;
        t->capacity = (uint32_t)cap;
        t->growth++;
    }
    if (sparse) {
        if (t->count) memcpy(slots, t->slots, t->count * sizeof(*slots));
        free(t->slots);
        t->slots = slots;
        t->slot_capacity = (uint32_t)need;
    }
}

static slime_table slime_table_new(size_t width, size_t capacity, slime_walk visit_row) {
    uint32_t arena = atomic_load(&slime_table_arena);
    do {
        if (arena == UINT32_MAX) slime_trap("table arena exhausted");
    } while (!atomic_compare_exchange_weak(&slime_table_arena, &arena, arena + 1));
    slime_table t = {.width = width, .visit_row = visit_row, .arena = arena + 1,
                     .first = UINT32_MAX, .last = UINT32_MAX};
    slime_table_grow(&t, capacity);
    t.growth = 0;
    return t;
}

static void slime_table_reserve(slime_table *t, size_t extra) {
    slime_table_require_exclusive(t);
    size_t used = t->len;
    if (extra > UINT32_MAX - used) slime_trap("table capacity overflow");
    slime_table_grow(t, used + extra);
}

static slime_table_id slime_table_at(const slime_table *t, uint32_t dense) {
    if (dense >= t->len) slime_trap("table index out of bounds");
    uint32_t slot = t->slots[dense].reverse;
    return (slime_table_id){t->arena, slot, t->slots[slot].generation};
}

static bool slime_table_equal(slime_table_id a, slime_table_id b) {
    return a.arena == b.arena && a.slot == b.slot && a.generation == b.generation;
}

static void *slime_table_row(slime_table *t, uint32_t dense, size_t width) {
    if (dense >= t->len || width != t->width) slime_trap("invalid table projection");
    return t->rows + t->width * dense;
}

static uint32_t slime_table_lookup(const slime_table *t, slime_table_id id) {
    if (id.arena != t->arena || id.slot >= t->count ||
        id.generation != t->slots[id.slot].generation) return UINT32_MAX;
    return t->slots[id.slot].dense;
}

static bool slime_table_insert(slime_table *t, void *value, slime_table_id *out, bool fixed, size_t width) {
    slime_table_require_exclusive(t);
    if (width != t->width) slime_trap("table row width mismatch");
    if (t->len == t->capacity || (t->first == UINT32_MAX && t->count >= t->slot_capacity)) {
        if (fixed) {
            if (t->visit_row) t->visit_row(value, SL_FREE, 0);
            return false;
        }
        slime_table_reserve(t, t->len < t->capacity ? 1 : (t->len ? t->len : 4));
    }
    uint32_t slot = t->first;
    if (slot == UINT32_MAX) {
        slot = t->count++;
        t->slots[slot].generation = 1;
    } else {
        t->first = t->slots[slot].next;
        if (t->first == UINT32_MAX) t->last = UINT32_MAX;
    }
    t->slots[slot].dense = t->len;
    t->slots[t->len].reverse = slot;
    memcpy(t->rows + t->width * t->len, value, t->width);
    t->len++;
    *out = slime_table_at(t, t->len - 1);
    return true;
}

static bool slime_table_set(slime_table *t, slime_table_id id, void *value, size_t width) {
    slime_table_require_exclusive(t);
    if (width != t->width) slime_trap("table row width mismatch");
    uint32_t dense = slime_table_lookup(t, id);
    if (dense == UINT32_MAX) {
        if (t->visit_row) t->visit_row(value, SL_FREE, 0);
        return false;
    }
    void *destination = t->rows + t->width * dense;
    if (t->visit_row) t->visit_row(destination, SL_FREE, 0);
    memcpy(destination, value, t->width);
    return true;
}

static void slime_table_release_slot(slime_table *t, uint32_t dense) {
    uint32_t slot = t->slots[dense].reverse;
    slime_table_slot *entry = &t->slots[slot];
    entry->dense = UINT32_MAX;
    if (entry->generation == UINT32_MAX) { t->retired++; return; }
    entry->generation++;
    entry->next = UINT32_MAX;
    if (t->last == UINT32_MAX) t->first = slot;
    else t->slots[t->last].next = slot;
    t->last = slot;
}

// A retain callback may unwind during compaction. Until the final length
// is committed, all moved and discarded source rows must remain droppable.
static void slime_table_discard(slime_table *t, uint32_t dense) {
    if (t->visit_row) {
        void *row = t->rows + t->width * dense;
        t->visit_row(row, SL_FREE, 0);
        memset(row, 0, t->width);
    }
    slime_table_release_slot(t, dense);
}

static void slime_table_relocate(slime_table *t, uint32_t dst, uint32_t src) {
    if (dst == src) return;
    memcpy(t->rows + t->width * dst, t->rows + t->width * src, t->width);
    if (t->visit_row) memset(t->rows + t->width * src, 0, t->width);
    uint32_t moved = t->slots[src].reverse;
    t->slots[dst].reverse = moved;
    t->slots[moved].dense = dst;
}

static bool slime_table_read(slime_table *t, slime_table_id id, void *out, size_t width, enum slime_vec_op op) {
    if (op != SLIME_GET) slime_table_require_exclusive(t);
    if (width != t->width) slime_trap("table row width mismatch");
    uint32_t dense = slime_table_lookup(t, id);
    if (dense == UINT32_MAX) return false;
    memcpy(out, t->rows + t->width * dense, t->width);
    if (op == SLIME_GET) {
        if (t->visit_row) t->visit_row(out, SL_DUP, 0);
        return true;
    }
    slime_table_release_slot(t, dense);
    t->len--;
    if (op == SLIME_SWAP_REMOVE) slime_table_relocate(t, dense, t->len);
    else for (uint32_t i = dense; i < t->len; i++) slime_table_relocate(t, i, i + 1);
    return true;
}

static void slime_table_clear(slime_table *t) {
    slime_table_require_exclusive(t);
    while (t->len) slime_table_discard(t, --t->len);
}

static inline bool slime_vec_read(void *data, size_t width, size_t *len,
                                  size_t index, void *out, enum slime_vec_op op) {
    if (index >= *len) return false;
    uint8_t *ptr = data;
    uint8_t *row = ptr + index * width;
    memcpy(out, row, width);
    if (op == SLIME_GET) return true;
    size_t last = --*len;
    if (index != last) {
        if (op == SLIME_SWAP_REMOVE) memcpy(row, ptr + last * width, width);
        else memmove(row, row + width, (last - index) * width);
    }
    return true;
}

static inline void slime_vec_swap(void *ptr, size_t width, size_t len, size_t i, size_t j) {
    if (i >= len || j >= len) slime_trap("swap index out of bounds");
    uint8_t *a = (uint8_t *)ptr + i * width;
    uint8_t *b = (uint8_t *)ptr + j * width;
    for (size_t k = 0; k < width; k++) {
        uint8_t tmp = a[k];
        a[k] = b[k];
        b[k] = tmp;
    }
}

static inline slime_bytes_vec slime_bytes_vec_new(void) { slime_bytes_vec v = { NULL, 0, 0 }; return v; }
static inline slime_bytes_vec slime_bytes_vec_with_cap(size_t c) {
    slime_bytes_vec v = { c ? (uint8_t *)malloc(c) : NULL, 0, c };
    if (c && !v.ptr) slime_trap("out of memory");
    return v;
}
static inline void slime_bytes_vec_push(slime_bytes_vec *v, uint8_t val) {
    v->ptr = slime_vec_reserve(v->ptr, sizeof(*v->ptr), &v->cap, v->len, 1);
    v->ptr[v->len++] = val;
}
static inline void slime_bytes_vec_clear(slime_bytes_vec *v) { v->len = 0; }
static inline slime_bytes_slice slime_bytes_vec_as_slice(slime_bytes_vec v) {
    slime_bytes_slice s = { v.ptr, v.len }; return s;
}

typedef struct {
    uint8_t tag;
    slime_bytes_vec ok;
    int32_t err;
} slime_res_bytes;

typedef struct {
    uint8_t tag;
    int32_t err;
} slime_res_unit;

typedef struct {
    uint8_t tag;
    uint8_t ok;
    int32_t err;
} slime_res_bool;

typedef struct {
    uint8_t tag;
    uint64_t ok;
    int32_t err;
} slime_res_u64;

typedef struct {
    uint8_t tag;
    int32_t ok;
    int32_t err;
} slime_res_i32;

typedef struct {
    uint8_t tag;
    slime_string val;
} slime_opt_string;

static int g_argc = 0;
static char **g_argv = NULL;

static void slime_init_args(int argc, char **argv) {
    g_argc = argc;
    g_argv = argv;
}

static void *slime_xmalloc(size_t n) {
    void *p = malloc(n == 0 ? 1 : n);
    if (!p) slime_trap("out of memory");
    return p;
}

static void *slime_xrealloc(void *ptr, size_t n) {
    void *p = realloc(ptr, n == 0 ? 1 : n);
    if (!p) slime_trap("out of memory");
    return p;
}

/* Fixed vector widths have distinct C types. Arguments are passed by value
 * so broadcasts, normalization and swizzles never re-evaluate a source. */
#define SLIME_VECTOR(T, N)                                                     \
typedef struct { float v[N]; } T;                                              \
static inline T T##_splat(float x) {                                           \
    T a; for (size_t i=0; i<N; ++i) a.v[i]=x; return a;                        \
}                                                                               \
static inline T T##_add(T a, T b) {                                            \
    for (size_t i=0; i<N; ++i) a.v[i]+=b.v[i]; return a;                       \
}                                                                               \
static inline T T##_sub(T a, T b) {                                            \
    for (size_t i=0; i<N; ++i) a.v[i]-=b.v[i]; return a;                       \
}                                                                               \
static inline T T##_mul(T a, T b) {                                            \
    for (size_t i=0; i<N; ++i) a.v[i]*=b.v[i]; return a;                       \
}                                                                               \
static inline T T##_div(T a, T b) {                                            \
    for (size_t i=0; i<N; ++i) a.v[i]/=b.v[i]; return a;                       \
}                                                                               \
static inline T T##_neg(T a) {                                                 \
    for (size_t i=0; i<N; ++i) a.v[i]=-a.v[i]; return a;                       \
}                                                                               \
static inline T T##_abs(T a) {                                                 \
    for (size_t i=0; i<N; ++i) a.v[i]=fabsf(a.v[i]); return a;                 \
}                                                                               \
static inline bool T##_eq(T a, T b) {                                          \
    for (size_t i=0; i<N; ++i) if (a.v[i]!=b.v[i]) return false; return true;  \
}                                                                               \
static inline float T##_dot(T a, T b) {                                        \
    float d = a.v[0]*b.v[0];                                                  \
    for (size_t i=1; i<N; ++i) d+=a.v[i]*b.v[i]; return d;                    \
}                                                                               \
static inline float T##_len_sq(T a) { return T##_dot(a,a); }                   \
static inline float T##_length(T a) { return sqrtf(T##_len_sq(a)); }           \
static inline float T##_distance(T a, T b) { return T##_length(T##_sub(a,b)); }\
static inline T T##_normalize(T a) {                                           \
    float length = T##_length(a);                                             \
    return length == 0.0f ? T##_splat(0.0f) : T##_div(a,T##_splat(length));   \
}
SLIME_VECTOR(slime_vec2, 2)
SLIME_VECTOR(slime_vec3, 3)
SLIME_VECTOR(slime_vec4, 4)
#undef SLIME_VECTOR
static inline slime_vec3 slime_vec3_cross(slime_vec3 a, slime_vec3 b) {
    return (slime_vec3){{
        a.v[1]*b.v[2] - a.v[2]*b.v[1],
        a.v[2]*b.v[0] - a.v[0]*b.v[2],
        a.v[0]*b.v[1] - a.v[1]*b.v[0],
    }};
}

/* Columns use the same representation as vector operands. */
#define SLIME_MATRIX(T,V,N)                                                    \
typedef struct { V col[N]; } T;                                                \
static inline T T##_identity(void) {                                           \
    T result = {0};                                                            \
    for (size_t i=0; i<N; ++i) result.col[i].v[i] = 1.0f;                     \
    return result;                                                             \
}                                                                               \
static inline V T##_apply(T a, V x) {                                          \
    V result = V##_mul(a.col[0], V##_splat(x.v[0]));                           \
    for (size_t i=1; i<N; ++i)                                                 \
        result = V##_add(result, V##_mul(a.col[i], V##_splat(x.v[i])));         \
    return result;                                                             \
}                                                                               \
static inline T T##_mul(T a, T b) {                                            \
    for (size_t j=0; j<N; ++j) b.col[j] = T##_apply(a,b.col[j]);               \
    return b;                                                                  \
}
SLIME_MATRIX(slime_mat2, slime_vec2, 2)
SLIME_MATRIX(slime_mat3, slime_vec3, 3)
SLIME_MATRIX(slime_mat4, slime_vec4, 4)
#undef SLIME_MATRIX
#define slime_mat2_from_cols(...) ((slime_mat2){{__VA_ARGS__}})
#define slime_mat3_from_cols(...) ((slime_mat3){{__VA_ARGS__}})
#define slime_mat4_from_cols(...) ((slime_mat4){{__VA_ARGS__}})

/* Arguments are saved into typed locals before clamping. */
#define slime_min_int(x,y) ((x) < (y) ? (x) : (y))
#define slime_max_int(x,y) ((x) > (y) ? (x) : (y))
#define slime_clamp_int(x,lo,hi) ((x) < (lo) ? (lo) : (x) > (hi) ? (hi) : (x))

/* Clang and GCC provide the full-width integer used by Slime's u128.
 * Keep both limbs through checked casts and shifts. */
typedef unsigned __int128 slime_u128;

enum slime_shift_kind {
    SLIME_wrapping_shl, SLIME_wrapping_shr, SLIME_rotate_left, SLIME_rotate_right
};
static inline slime_u128 slime_shift_unsigned(slime_u128 x, uint32_t count, unsigned width, enum slime_shift_kind op) {
    const slime_u128 mask = ~(slime_u128)0 >> (128 - width);
    const unsigned k = count % width;
    x &= mask;
    if (!k) return x;
    if (op == SLIME_wrapping_shl) return (x << k) & mask;
    if (op == SLIME_wrapping_shr) return x >> k;
    unsigned left = op == SLIME_rotate_left ? k : width - k;
    return ((x << left) & mask) | (x >> (width - left));
}
static inline int64_t slime_shift_signed(int64_t x, uint32_t count, unsigned width, enum slime_shift_kind op) {
    const uint64_t mask = UINT64_MAX >> (64 - width);
    uint64_t raw = (uint64_t)slime_shift_unsigned((uint64_t)x, count, width, op);
    if (op == SLIME_wrapping_shr && x < 0) raw |= mask ^ (mask >> (count % width));
    return raw <= (mask >> 1) ? (int64_t)raw : -1 - (int64_t)(mask - raw);
}

/* Count advances after the first element. A full inclusive domain still
 * fits in one unsigned word. Traversal wraps only in the unsigned ring. */
typedef struct {
    slime_u128 first, stride, advances;
    bool nonempty;
} slime_range;

static inline slime_range slime_range_new(slime_u128 first, slime_u128 end,
                                          bool inclusive, bool nonempty) {
    return (slime_range){first, 1, nonempty ? end - first - !inclusive : 0, nonempty};
}
static inline slime_range slime_range_reverse(slime_range value) {
    value.first += value.stride * value.advances;
    value.stride = 0 - value.stride;
    return value;
}
static inline slime_range slime_range_step(slime_range value, slime_u128 step) {
    if (!step) slime_trap("INVALID_REFINEMENT");
    value.advances /= step;
    value.stride *= step;
    return value;
}
static inline slime_u128 slime_range_next(slime_range *value) {
    slime_u128 first = value->first;
    if (!value->advances) value->nonempty = false;
    else {
        value->first += value->stride;
        --value->advances;
    }
    return first;
}
static inline int64_t slime_range_signed(slime_range *value) {
    uint64_t bits = (uint64_t)slime_range_next(value);
    return bits <= INT64_MAX ? (int64_t)bits : -1 - (int64_t)(UINT64_MAX - bits);
}


/* Match the Rust runtime's midpoint tree. Worker ownership is lexical.
 * The parent computes the left subtree and joins its right sibling.
 * Each callback gets the same read-only environment and a unique index. */
typedef union {
    slime_u128 integer;
    float single;
    double real;
} slime_partial;

enum slime_reduce_kind { SL_INTEGER, SL_F32, SL_F64, SL_BOOL, SL_UNIT };
typedef slime_partial (*slime_element)(void **, size_t);

typedef struct {
    void **env;
    slime_element map;
    enum slime_reduce_kind kind;
    size_t leaf;
} slime_partition;

typedef struct {
    const slime_partition *plan;
    size_t start, end;
    unsigned workers;
    slime_partial result;
} slime_half;

static slime_partial slime_merge(enum slime_reduce_kind kind, slime_partial a, slime_partial b) {
    switch (kind) {
    case SL_INTEGER: a.integer += b.integer; break;
    case SL_BOOL: a.integer ^= b.integer; break;
    case SL_F32: a.single += b.single; break;
    case SL_F64: a.real += b.real; break;
    case SL_UNIT: break;
    }
    return a;
}

static _Thread_local unsigned slime_parallel_depth;

static void *slime_solve(void *arg) {
    slime_half *task = arg;
    const slime_partition *p = task->plan;
    size_t n = task->end - task->start;
    if (n <= p->leaf) {
        slime_partial sum = {0};
        if (p->kind == SL_F64) sum.real = 0.0;
        if (p->kind == SL_F32) sum.single = 0.0f;
        ++slime_parallel_depth;
        for (size_t i = task->start; i < task->end; ++i)
            sum = slime_merge(p->kind, sum, p->map(p->env, i));
        --slime_parallel_depth;
        task->result = sum;
        return NULL;
    }

    size_t mid = task->start + n / 2;
    unsigned next = task->workers > 1 ? task->workers / 2 : 1;
    slime_half left = {p, task->start, mid, next, {0}};
    slime_half right = {p, mid, task->end, next, {0}};
    if (task->workers > 1) {
        pthread_t sibling;
        if (pthread_create(&sibling, NULL, slime_solve, &right))
            slime_trap("cannot start parallel worker");
        slime_solve(&left);
        if (pthread_join(sibling, NULL))
            slime_trap("cannot join parallel worker");
    } else {
        slime_solve(&left);
        slime_solve(&right);
    }
    task->result = slime_merge(p->kind, left.result, right.result);
    return NULL;
}

static slime_partial slime_reduce(void **env, slime_element map, size_t len,
                                  enum slime_reduce_kind kind) {
    const slime_partition plan = {env, map, kind, len / 256 + (len % 256 != 0)};
    slime_half task = {&plan, 0, len, slime_parallel_depth ? 1u : 4u, {0}};
    slime_solve(&task);
    return task.result;
}

static size_t slime_parallel_length(slime_range r) {
    if (!r.nonempty) return 0;
    if (r.advances >= SIZE_MAX) slime_trap("parallel range length overflow");
    return (size_t)r.advances + 1;
}

/* The overflow intrinsics store the low bits even when the exact result
 * is out of range. Wrapping consumes those bits, checked consumes the flag
 * and saturating selects a bound by the sign of the exact result. */
enum slime_arithmetic { SLIME_OP_add, SLIME_OP_sub, SLIME_OP_mul, SLIME_OP_div, SLIME_OP_rem };
#define SLIME_NUMERIC_METHODS(name, T, low, high, negative, bad_div)              \
static inline bool slime_try_##name(T a, T b, enum slime_arithmetic op,          \
                                    bool saturate, T *out) {                      \
    bool overflow;                                                                \
    switch (op) {                                                                 \
        case SLIME_OP_add: overflow = __builtin_add_overflow(a,b,out); break;     \
        case SLIME_OP_sub: overflow = __builtin_sub_overflow(a,b,out); break;     \
        case SLIME_OP_mul: overflow = __builtin_mul_overflow(a,b,out); break;     \
        case SLIME_OP_div:                                                        \
        case SLIME_OP_rem:                                                        \
            if (b == 0 || (bad_div)) return false;                                \
            *out = op == SLIME_OP_div ? a / b : a % b;                            \
            return true;                                                          \
        default: return false;                                                    \
    }                                                                             \
    if (overflow && saturate) *out = (negative) ? low : high;                      \
    return !overflow;                                                             \
}
#define SLIME_SIGNED_METHODS(name, T, low, high) \
    SLIME_NUMERIC_METHODS(name, T, low, high, (op == SLIME_OP_mul ? (a < 0) != (b < 0) : a < 0), (a == low && b == -1))
#define SLIME_UNSIGNED_METHODS(name, T, high) \
    SLIME_NUMERIC_METHODS(name, T, 0, high, op == SLIME_OP_sub, false)
SLIME_SIGNED_METHODS(i8, int8_t, INT8_MIN, INT8_MAX)
SLIME_SIGNED_METHODS(i16, int16_t, INT16_MIN, INT16_MAX)
SLIME_SIGNED_METHODS(i32, int32_t, INT32_MIN, INT32_MAX)
SLIME_SIGNED_METHODS(i64, int64_t, INT64_MIN, INT64_MAX)
SLIME_SIGNED_METHODS(isize, ptrdiff_t, PTRDIFF_MIN, PTRDIFF_MAX)
SLIME_UNSIGNED_METHODS(u8, uint8_t, UINT8_MAX)
SLIME_UNSIGNED_METHODS(u16, uint16_t, UINT16_MAX)
SLIME_UNSIGNED_METHODS(u32, uint32_t, UINT32_MAX)
SLIME_UNSIGNED_METHODS(u64, uint64_t, UINT64_MAX)
SLIME_UNSIGNED_METHODS(usize, size_t, SIZE_MAX)
SLIME_UNSIGNED_METHODS(u128, slime_u128, ~(slime_u128)0)
#undef SLIME_SIGNED_METHODS
#undef SLIME_UNSIGNED_METHODS
#undef SLIME_NUMERIC_METHODS

/* Checked arithmetic traps (overflow checks preserved matching Slime contract). */
static inline int32_t slime_neg_i32(int32_t a) {
    if (a == INT32_MIN) slime_trap("i32 neg overflow");
    return -a;
}
static inline int32_t slime_add_i32(int32_t a, int32_t b) {
    int32_t r; if (__builtin_add_overflow(a, b, &r)) slime_trap("i32 add overflow"); return r;
}
static inline int32_t slime_sub_i32(int32_t a, int32_t b) {
    int32_t r; if (__builtin_sub_overflow(a, b, &r)) slime_trap("i32 sub overflow"); return r;
}
static inline int32_t slime_mul_i32(int32_t a, int32_t b) {
    int32_t r; if (__builtin_mul_overflow(a, b, &r)) slime_trap("i32 mul overflow"); return r;
}
static inline int32_t slime_div_i32(int32_t a, int32_t b) {
    if (b == 0) slime_trap("i32 divide by zero");
    if (a == INT32_MIN && b == -1) slime_trap("i32 div overflow");
    return a / b;
}
static inline int32_t slime_rem_i32(int32_t a, int32_t b) {
    if (b == 0) slime_trap("i32 rem by zero");
    if (a == INT32_MIN && b == -1) slime_trap("i32 rem overflow");
    return a % b;
}
static inline int64_t slime_neg_i64(int64_t a) {
    if (a == INT64_MIN) slime_trap("i64 neg overflow");
    return -a;
}
static inline int64_t slime_add_i64(int64_t a, int64_t b) {
    int64_t r; if (__builtin_add_overflow(a, b, &r)) slime_trap("i64 add overflow"); return r;
}
static inline int64_t slime_sub_i64(int64_t a, int64_t b) {
    int64_t r; if (__builtin_sub_overflow(a, b, &r)) slime_trap("i64 sub overflow"); return r;
}
static inline int64_t slime_mul_i64(int64_t a, int64_t b) {
    int64_t r; if (__builtin_mul_overflow(a, b, &r)) slime_trap("i64 mul overflow"); return r;
}
static inline int64_t slime_div_i64(int64_t a, int64_t b) {
    if (b == 0) slime_trap("i64 divide by zero");
    if (a == INT64_MIN && b == -1) slime_trap("i64 div overflow");
    return a / b;
}
static inline int64_t slime_rem_i64(int64_t a, int64_t b) {
    if (b == 0) slime_trap("i64 rem by zero");
    if (a == INT64_MIN && b == -1) slime_trap("i64 rem overflow");
    return a % b;
}
static inline int8_t slime_neg_i8(int8_t a) {
    if (a == INT8_MIN) slime_trap("i8 neg overflow");
    return (int8_t)(-a);
}
static inline int8_t slime_add_i8(int8_t a, int8_t b) {
    int8_t r; if (__builtin_add_overflow(a, b, &r)) slime_trap("i8 add overflow"); return r;
}
static inline int8_t slime_sub_i8(int8_t a, int8_t b) {
    int8_t r; if (__builtin_sub_overflow(a, b, &r)) slime_trap("i8 sub overflow"); return r;
}
static inline int8_t slime_mul_i8(int8_t a, int8_t b) {
    int8_t r; if (__builtin_mul_overflow(a, b, &r)) slime_trap("i8 mul overflow"); return r;
}
static inline int8_t slime_div_i8(int8_t a, int8_t b) {
    if (b == 0) slime_trap("i8 divide by zero");
    if (a == INT8_MIN && b == -1) slime_trap("i8 div overflow");
    return (int8_t)(a / b);
}
static inline int8_t slime_rem_i8(int8_t a, int8_t b) {
    if (b == 0) slime_trap("i8 rem by zero");
    if (a == INT8_MIN && b == -1) slime_trap("i8 rem overflow");
    return (int8_t)(a % b);
}
static inline int16_t slime_neg_i16(int16_t a) {
    if (a == INT16_MIN) slime_trap("i16 neg overflow");
    return (int16_t)(-a);
}
static inline int16_t slime_add_i16(int16_t a, int16_t b) {
    int16_t r; if (__builtin_add_overflow(a, b, &r)) slime_trap("i16 add overflow"); return r;
}
static inline int16_t slime_sub_i16(int16_t a, int16_t b) {
    int16_t r; if (__builtin_sub_overflow(a, b, &r)) slime_trap("i16 sub overflow"); return r;
}
static inline int16_t slime_mul_i16(int16_t a, int16_t b) {
    int16_t r; if (__builtin_mul_overflow(a, b, &r)) slime_trap("i16 mul overflow"); return r;
}
static inline int16_t slime_div_i16(int16_t a, int16_t b) {
    if (b == 0) slime_trap("i16 divide by zero");
    if (a == INT16_MIN && b == -1) slime_trap("i16 div overflow");
    return (int16_t)(a / b);
}
static inline int16_t slime_rem_i16(int16_t a, int16_t b) {
    if (b == 0) slime_trap("i16 rem by zero");
    if (a == INT16_MIN && b == -1) slime_trap("i16 rem overflow");
    return (int16_t)(a % b);
}
static inline uint16_t slime_add_u16(uint16_t a, uint16_t b) {
    uint16_t r; if (__builtin_add_overflow(a, b, &r)) slime_trap("u16 add overflow"); return r;
}
static inline uint16_t slime_sub_u16(uint16_t a, uint16_t b) {
    uint16_t r; if (__builtin_sub_overflow(a, b, &r)) slime_trap("u16 sub overflow"); return r;
}
static inline uint16_t slime_mul_u16(uint16_t a, uint16_t b) {
    uint16_t r; if (__builtin_mul_overflow(a, b, &r)) slime_trap("u16 mul overflow"); return r;
}
static inline uint8_t slime_add_u8(uint8_t a, uint8_t b) {
    uint8_t r; if (__builtin_add_overflow(a, b, &r)) slime_trap("u8 add overflow"); return r;
}
static inline uint8_t slime_sub_u8(uint8_t a, uint8_t b) {
    uint8_t r; if (__builtin_sub_overflow(a, b, &r)) slime_trap("u8 sub overflow"); return r;
}
static inline uint8_t slime_mul_u8(uint8_t a, uint8_t b) {
    uint8_t r; if (__builtin_mul_overflow(a, b, &r)) slime_trap("u8 mul overflow"); return r;
}
static inline uint32_t slime_add_u32(uint32_t a, uint32_t b) {
    uint32_t r; if (__builtin_add_overflow(a, b, &r)) slime_trap("u32 add overflow"); return r;
}
static inline uint32_t slime_sub_u32(uint32_t a, uint32_t b) {
    uint32_t r; if (__builtin_sub_overflow(a, b, &r)) slime_trap("u32 sub overflow"); return r;
}
static inline uint32_t slime_mul_u32(uint32_t a, uint32_t b) {
    uint32_t r; if (__builtin_mul_overflow(a, b, &r)) slime_trap("u32 mul overflow"); return r;
}
static inline uint64_t slime_add_u64(uint64_t a, uint64_t b) {
    uint64_t r; if (__builtin_add_overflow(a, b, &r)) slime_trap("u64 add overflow"); return r;
}
static inline uint64_t slime_sub_u64(uint64_t a, uint64_t b) {
    uint64_t r; if (__builtin_sub_overflow(a, b, &r)) slime_trap("u64 sub overflow"); return r;
}
static inline uint64_t slime_mul_u64(uint64_t a, uint64_t b) {
    uint64_t r; if (__builtin_mul_overflow(a, b, &r)) slime_trap("u64 mul overflow"); return r;
}
static inline size_t slime_add_usize(size_t a, size_t b) {
    size_t r; if (__builtin_add_overflow(a, b, &r)) slime_trap("usize add overflow"); return r;
}
static inline size_t slime_sub_usize(size_t a, size_t b) {
    size_t r; if (__builtin_sub_overflow(a, b, &r)) slime_trap("usize sub overflow"); return r;
}
static inline size_t slime_mul_usize(size_t a, size_t b) {
    size_t r; if (__builtin_mul_overflow(a, b, &r)) slime_trap("usize mul overflow"); return r;
}

static inline slime_u128 slime_add_u128(slime_u128 x, slime_u128 y) {
    slime_u128 r;
    if (__builtin_add_overflow(x, y, &r)) slime_trap("u128 add overflow");
    return r;
}
static inline slime_u128 slime_sub_u128(slime_u128 x, slime_u128 y) {
    slime_u128 r;
    if (__builtin_sub_overflow(x, y, &r)) slime_trap("u128 sub overflow");
    return r;
}
static inline slime_u128 slime_mul_u128(slime_u128 x, slime_u128 y) {
    slime_u128 r;
    if (__builtin_mul_overflow(x, y, &r)) slime_trap("u128 mul overflow");
    return r;
}
static inline uint64_t slime_f64_bits(double x) {
    uint64_t u; memcpy(&u, &x, sizeof(u)); return u;
}
static inline uint32_t slime_f32_bits(float x) {
    uint32_t u; memcpy(&u, &x, sizeof(u)); return u;
}
static inline double slime_f64_from_bits(uint64_t u) {
    double x; memcpy(&x, &u, sizeof(x)); return x;
}
static inline float slime_f32_from_bits(uint32_t u) {
    float x; memcpy(&x, &u, sizeof(x)); return x;
}

/* Validate the full count before narrowing. Arithmetic right shift and sign
 * restoration use unsigned limbs, even for a negative left operand. */
#define SLIME_SIGNED_SHIFTS(name, type)                                      \
    static inline type slime_shl_##name(type x, slime_u128 y) {               \
        if (y >= CHAR_BIT * sizeof(type)) slime_trap(#name " shift overflow");\
        return (type)slime_shift_signed(x, (uint32_t)y, sizeof(type) * CHAR_BIT, SLIME_wrapping_shl); \
    }                                                                        \
    static inline type slime_shr_##name(type x, slime_u128 y) {               \
        if (y >= CHAR_BIT * sizeof(type)) slime_trap(#name " shift overflow");\
        return (type)slime_shift_signed(x, (uint32_t)y, sizeof(type) * CHAR_BIT, SLIME_wrapping_shr); \
    }
SLIME_SIGNED_SHIFTS(i8, int8_t)
SLIME_SIGNED_SHIFTS(i16, int16_t)
SLIME_SIGNED_SHIFTS(i32, int32_t)
SLIME_SIGNED_SHIFTS(i64, int64_t)
SLIME_SIGNED_SHIFTS(isize, ptrdiff_t)

#define SLIME_UNSIGNED_OPS(name, type)                                        \
    static inline type slime_div_##name(type x, type y) {                    \
        if (!y) slime_trap(#name " divide by zero");                         \
        return x / y;                                                       \
    }                                                                       \
    static inline type slime_rem_##name(type x, type y) {                    \
        if (!y) slime_trap(#name " remainder by zero");                      \
        return x % y;                                                       \
    }                                                                       \
    static inline type slime_shl_##name(type x, slime_u128 y) {                \
        if (y >= CHAR_BIT * sizeof(type)) slime_trap(#name " shift overflow"); \
        return (type)((slime_u128)x << y);                                    \
    }                                                                       \
    static inline type slime_shr_##name(type x, slime_u128 y) {                \
        if (y >= CHAR_BIT * sizeof(type)) slime_trap(#name " shift overflow"); \
        return x >> y;                                                      \
    }
SLIME_UNSIGNED_OPS(u8, uint8_t)
SLIME_UNSIGNED_OPS(u16, uint16_t)
SLIME_UNSIGNED_OPS(u32, uint32_t)
SLIME_UNSIGNED_OPS(u64, uint64_t)
SLIME_UNSIGNED_OPS(u128, slime_u128)
SLIME_UNSIGNED_OPS(usize, size_t)

/* Integer overflow builtins check the mathematical value before truncation.
 * Floating upper bounds are exclusive, including when MAX rounds to 2^64. */
#define SLIME_CASTS(name, type, min, max)                                      \
    static inline type slime_cast_##name##_signed(int64_t x) {                 \
        type out;                                                              \
        if (__builtin_add_overflow(x, 0, &out)) slime_trap(#name " cast overflow"); \
        return out;                                                            \
    }                                                                          \
    static inline type slime_cast_##name##_unsigned(slime_u128 x) {               \
        type out;                                                              \
        if (__builtin_add_overflow(x, 0, &out)) slime_trap(#name " cast overflow"); \
        return out;                                                            \
    }                                                                          \
    static inline type slime_cast_##name##_float(double x) {                    \
        if (!(x >= (double)(min) && x < (double)(max) + 1.0))                  \
            slime_trap(#name " cast overflow");                                 \
        return (type)x;                                                        \
    }

SLIME_CASTS(i8, int8_t, INT8_MIN, INT8_MAX)
SLIME_CASTS(i16, int16_t, INT16_MIN, INT16_MAX)
SLIME_CASTS(i32, int32_t, INT32_MIN, INT32_MAX)
SLIME_CASTS(i64, int64_t, INT64_MIN, INT64_MAX)
SLIME_CASTS(isize, ptrdiff_t, PTRDIFF_MIN, PTRDIFF_MAX)
SLIME_CASTS(u8, uint8_t, 0, UINT8_MAX)
SLIME_CASTS(u16, uint16_t, 0, UINT16_MAX)
SLIME_CASTS(u32, uint32_t, 0, UINT32_MAX)
SLIME_CASTS(u64, uint64_t, 0, UINT64_MAX)
SLIME_CASTS(u128, slime_u128, 0, ~(slime_u128)0)
SLIME_CASTS(usize, size_t, 0, SIZE_MAX)

/* _Generic's controlling expression is unevaluated. Unary + promotes smaller
 * integer types, so no typedef aliases can produce duplicate associations. */
#define SLIME_CAST(name, x) _Generic(+(x),                      \
    slime_u128: slime_cast_##name##_unsigned,                    \
    unsigned int: slime_cast_##name##_unsigned,                  \
    unsigned long: slime_cast_##name##_unsigned,                 \
    unsigned long long: slime_cast_##name##_unsigned,            \
    float: slime_cast_##name##_float,                            \
    double: slime_cast_##name##_float,                           \
    default: slime_cast_##name##_signed)(x)

/* Byte conversions keep checked casts separate. Bound floats before
 * truncation and reduce modulo 256 before converting to unsigned. */
static inline uint8_t slime_wrap_byte_float(double x) {
    return (uint8_t)slime_cast_i32_float(fmod(x, 256.0));
}

static inline uint8_t slime_clamp_byte_float(double x) {
    return slime_cast_u8_float(x < 0.0 ? 0.0 : x > 255.0 ? 255.0 : x);
}

static inline uint8_t slime_clamp_byte_signed(int64_t x) {
    return x < 0 ? 0 : x > 255 ? 255 : (uint8_t)x;
}

static inline uint8_t slime_clamp_byte_unsigned(slime_u128 x) {
    return x > 255 ? 255 : (uint8_t)x;
}

/* Negate before narrowing, including the one magnitude above INT64_MAX. */
static inline int64_t slime_negative_literal(uint64_t magnitude) {
    int64_t value;
    if (__builtin_sub_overflow(0, magnitude, &value)) slime_trap("negative literal overflow");
    return value;
}

/* A view is passed by value, so the owner and bounds are evaluated once.
 * Return a pointer so assignment and nested indexing share the same check. */
#define SLIME_VIEW(view, elem)                                              \
    static inline elem *view##_at(view v, size_t i) {                       \
        if (i >= v.len) slime_trap("index out of bounds");                  \
        return &v.ptr[i];                                                   \
    }                                                                       \
    static inline view view##_slice(view v, size_t lo, size_t hi, bool end) { \
        if (end) hi = v.len;                                                \
        if (lo > hi || hi > v.len) slime_trap("slice out of bounds");       \
        if (lo) v.ptr += lo;                                                \
        v.len = hi - lo;                                                    \
        return v;                                                           \
    }
SLIME_VIEW(slime_str, const uint8_t)
SLIME_VIEW(slime_bytes_slice, uint8_t)

static inline slime_str slime_str_utf8_slice(slime_str s, size_t lo, size_t hi, bool end) {
    slime_str part = slime_str_slice(s, lo, hi, end);
    if ((lo < s.len && (s.ptr[lo] & 0xc0) == 0x80) ||
        (!end && hi < s.len && (s.ptr[hi] & 0xc0) == 0x80))
        slime_trap("str slice out of bounds");
    return part;
}

/* str & String helpers */
static inline slime_str slime_str_lit(const char *s, size_t len) {
    slime_str r = { (const uint8_t *)s, len };
    return r;
}
static inline bool slime_str_eq(slime_str a, slime_str b) {
    return a.len == b.len && (a.len == 0 || memcmp(a.ptr, b.ptr, a.len) == 0);
}
static inline int slime_str_cmp(slime_str a, slime_str b) {
    size_t m = a.len < b.len ? a.len : b.len;
    int c = m ? memcmp(a.ptr, b.ptr, m) : 0;
    if (c != 0) return c;
    return (a.len < b.len) ? -1 : (a.len > b.len ? 1 : 0);
}
static inline slime_bytes_slice slime_str_as_bytes(slime_str s) {
    slime_bytes_slice r = { (uint8_t *)s.ptr, s.len };
    return r;
}
static inline bool slime_str_starts_with(slime_str s, slime_str p) {
    return s.len >= p.len && (p.len == 0 || memcmp(s.ptr, p.ptr, p.len) == 0);
}
static inline bool slime_str_ends_with(slime_str s, slime_str p) {
    return s.len >= p.len && (p.len == 0 || memcmp(s.ptr + s.len - p.len, p.ptr, p.len) == 0);
}
static inline bool slime_str_contains(slime_str s, slime_str needle) {
    if (needle.len == 0) return true;
    if (needle.len > s.len) return false;
    size_t limit = s.len - needle.len;
    for (size_t i = 0; i <= limit; i++) {
        if (memcmp(s.ptr + i, needle.ptr, needle.len) == 0) return true;
    }
    return false;
}
static inline bool slime_str_split_once(slime_str s, slime_str delim, slime_str *left, slime_str *right) {
    if (delim.len > s.len) return false;
    for (size_t i = 0; i <= s.len - delim.len; i++) {
        if (delim.len && memcmp(s.ptr + i, delim.ptr, delim.len)) continue;
        size_t cut = i + delim.len;
        *left = (slime_str){s.ptr, i};
        *right = (slime_str){cut ? s.ptr + cut : s.ptr, s.len - cut};
        return true;
    }
    return false;
}
static inline slime_string slime_string_new(void) {
    slime_string s = { NULL, 0, 0 };
    return s;
}
static inline slime_string slime_string_with_capacity(size_t cap) {
    slime_string s = { cap ? (uint8_t *)slime_xmalloc(cap) : NULL, 0, cap };
    return s;
}
static inline void slime_string_reserve(slime_string *s, size_t add) {
    size_t need = slime_add_usize(s->len, add);
    if (need <= s->cap) return;
    size_t nc = s->cap ? s->cap * 2 : 64;
    while (nc < need) nc *= 2;
    s->ptr = (uint8_t *)slime_xrealloc(s->ptr, nc);
    s->cap = nc;
}
static inline slime_string slime_string_from(slime_str src) {
    slime_string s = slime_string_with_capacity(src.len);
    if (src.len) memcpy(s.ptr, src.ptr, src.len);
    s.len = src.len;
    return s;
}
static inline slime_string slime_string_clone(const slime_string *src) {
    slime_string s = slime_string_with_capacity(src->len);
    if (src->len) memcpy(s.ptr, src->ptr, src->len);
    s.len = src->len;
    return s;
}
static inline slime_str slime_string_as_str(const slime_string *s) {
    slime_str r = { s->ptr, s->len };
    return r;
}
static inline slime_str slime_string_val_as_str(slime_string s) {
    slime_str r = { s.ptr, s.len };
    return r;
}
static inline slime_string slime_string_val_clone(slime_string src) {
    slime_string s = slime_string_with_capacity(src.len);
    if (src.len) memcpy(s.ptr, src.ptr, src.len);
    s.len = src.len;
    return s;
}
static inline void slime_string_clear(slime_string *s) {
    s->len = 0;
}
static inline void slime_string_push_str(slime_string *s, slime_str t) {
    if (t.len == 0) return;
    slime_string_reserve(s, t.len);
    memcpy(s->ptr + s->len, t.ptr, t.len);
    s->len += t.len;
}
static inline bool slime_string_push_scalar(slime_string *s, uint32_t cp) {
    if (cp > 0x10ffffu || (cp >= 0xd800u && cp <= 0xdfffu)) return false;
    uint8_t buf[4];
    size_t n = 0;
    if (cp < 0x80u) {
        buf[0] = (uint8_t)cp; n = 1;
    } else if (cp < 0x800u) {
        buf[0] = (uint8_t)(0xc0u | (cp >> 6));
        buf[1] = (uint8_t)(0x80u | (cp & 0x3fu));
        n = 2;
    } else if (cp < 0x10000u) {
        buf[0] = (uint8_t)(0xe0u | (cp >> 12));
        buf[1] = (uint8_t)(0x80u | ((cp >> 6) & 0x3fu));
        buf[2] = (uint8_t)(0x80u | (cp & 0x3fu));
        n = 3;
    } else {
        buf[0] = (uint8_t)(0xf0u | (cp >> 18));
        buf[1] = (uint8_t)(0x80u | ((cp >> 12) & 0x3fu));
        buf[2] = (uint8_t)(0x80u | ((cp >> 6) & 0x3fu));
        buf[3] = (uint8_t)(0x80u | (cp & 0x3fu));
        n = 4;
    }
    slime_string_reserve(s, n);
    memcpy(s->ptr + s->len, buf, n);
    s->len += n;
    return true;
}
static inline void slime_string_push_u64_dec(slime_string *s, uint64_t val) {
    char buf[32];
    int n = snprintf(buf, sizeof(buf), "%" PRIu64, val);
    if (n > 0) slime_string_push_str(s, slime_str_lit(buf, (size_t)n));
}
static inline void slime_string_push_i64_dec(slime_string *s, int64_t val) {
    char buf[32];
    int n = snprintf(buf, sizeof(buf), "%" PRId64, val);
    if (n > 0) slime_string_push_str(s, slime_str_lit(buf, (size_t)n));
}

static inline char *slime_to_cstr(slime_str s) {
    char *p = (char *)slime_xmalloc(s.len + 1);
    if (s.len) memcpy(p, s.ptr, s.len);
    p[s.len] = '\0';
    return p;
}

static uint64_t slime_fnv1a_bytes(const uint8_t *p, size_t n) {
    uint64_t h = 14695981039346656037ULL;
    for (size_t i = 0; i < n; i++) {
        h ^= (uint64_t)p[i];
        h *= 1099511628211ULL;
    }
    return h;
}

/* Exact binary long division avoids overflowing x/y and keeps the C
 * bootstrap self-contained on systems where libm is a separate library. */
static inline double slime_float_rem(double x, double y) {
    if (!isfinite(x) || isnan(y) || y == 0.0) return NAN;
    double r = x < 0 ? -x : x;
    double step = y < 0 ? -y : y;
    if (r < step) return x;
    while (step <= r / 2 && step <= DBL_MAX / 2) step *= 2;
    for (;;) {
        if (r >= step) r -= step;
        if (step == (y < 0 ? -y : y)) break;
        step /= 2;
    }
    return signbit(x) ? -r : r;
}

static inline bool slime_view_utf8(slime_bytes_slice bytes, slime_str *out) {
    size_t i = 0;
    while (i < bytes.len) {
        uint8_t lead = bytes.ptr[i++];
        if (lead < 0x80) continue;
        if (lead < 0xc2 || lead > 0xf4) return false;
        size_t count = lead < 0xe0 ? 1 : lead < 0xf0 ? 2 : 3;
        if (bytes.len - i < count) return false;
        uint8_t second = bytes.ptr[i];
        // Exclude overlong encodings, UTF-16 surrogates and > U+10FFFF.
        if ((lead == 0xe0 && second < 0xa0) || (lead == 0xed && second >= 0xa0) ||
            (lead == 0xf0 && second < 0x90) || (lead == 0xf4 && second >= 0x90))
            return false;
        for (size_t j = 0; j < count; ++j)
            if ((bytes.ptr[i++] & 0xc0) != 0x80) return false;
    }
    *out = (slime_str){ bytes.ptr, bytes.len };
    return true;
}

static inline bool slime_parse_bool(slime_str s, bool *out) {
    if (s.len == 4 && !memcmp(s.ptr, "true", 4)) *out = true;
    else if (s.len == 5 && !memcmp(s.ptr, "false", 5)) *out = false;
    else return false;
    return true;
}

// Accumulate signed negatives directly to admit the most negative integer.
// Checked builtins detect narrowing overflows even for promoted byte operands.
#define SLIME_PARSE_INTEGER(name, type, signed_type)                            \
    static inline bool slime_parse_##name(slime_str s, type *out) {           \
        bool neg = (signed_type) && s.len && s.ptr[0] == '-';                 \
        size_t i = neg ? 1 : 0;                                                 \
        if (i >= s.len) return false;                                           \
        type n = 0;                                                            \
        for (; i < s.len; ++i) {                                                \
            int digit = s.ptr[i] - '0';                                        \
            if (digit < 0 || digit > 9 || __builtin_mul_overflow(n, 10, &n) ||\
                __builtin_add_overflow(n, neg ? -digit : digit, &n))            \
                return false;                                                  \
        }                                                                      \
        *out = n;                                                              \
        return true;                                                           \
    }
SLIME_PARSE_INTEGER(i8, int8_t, true)
SLIME_PARSE_INTEGER(i16, int16_t, true)
SLIME_PARSE_INTEGER(i32, int32_t, true)
SLIME_PARSE_INTEGER(i64, int64_t, true)
SLIME_PARSE_INTEGER(isize, ptrdiff_t, true)
SLIME_PARSE_INTEGER(u8, uint8_t, false)
SLIME_PARSE_INTEGER(u16, uint16_t, false)
SLIME_PARSE_INTEGER(u32, uint32_t, false)
SLIME_PARSE_INTEGER(u64, uint64_t, false)
SLIME_PARSE_INTEGER(usize, size_t, false)
SLIME_PARSE_INTEGER(u128, slime_u128, false)
#undef SLIME_PARSE_INTEGER

/* Parse only finite decimal input. strtof rounds a decimal directly to f32. */
#define SLIME_PARSE_FLOAT(name, type, parse)                                     \
    typedef struct { uint8_t tag; type ok; int32_t err; } slime_res_##name;      \
    static inline slime_res_##name slime_parse_##name(slime_str s) {             \
        slime_res_##name result = { .tag = 1 };                                 \
        if (!s.len || s.len == SIZE_MAX) return result;                          \
        for (size_t i = 0; i < s.len; ++i) {                                    \
            uint8_t c = s.ptr[i];                                                \
            if (!(c >= '0' && c <= '9') && c != '+' && c != '-' && c != '.' &&  \
                c != 'e' && c != 'E') return result;                             \
        }                                                                        \
        char *text = slime_xmalloc(s.len + 1);                                     \
        memcpy(text, s.ptr, s.len);                                              \
        text[s.len] = 0;                                                         \
        char *end;                                                               \
        type number = parse(text, &end);                                         \
        if (end == text + s.len && isfinite(number)) {                           \
            result.tag = 0;                                                      \
            result.ok = number;                                                  \
        }                                                                        \
        free(text);                                                              \
        return result;                                                           \
    }
SLIME_PARSE_FLOAT(f32, float, strtof)
SLIME_PARSE_FLOAT(f64, double, strtod)

/* Find the shortest decimal precision which round-trips at the source
 * width, then expand the exponent to Slime's plain decimal spelling.
 * The longest possible rendering here is a negative f64 subnormal. */
static size_t slime_format_float(char out[384], double value, bool single) {
    if (isnan(value)) return (size_t)snprintf(out, 384, "NaN");
    if (isinf(value)) return (size_t)snprintf(out, 384, "%sInf", signbit(value) ? "-" : "");
    char digits[32];
    int limit = single ? FLT_DECIMAL_DIG : DBL_DECIMAL_DIG;
    for (int precision = 1; precision <= limit; ++precision) {
        int n = snprintf(digits, sizeof(digits), "%.*g", precision, value);
        if (n < 0 || (size_t)n >= sizeof(digits)) slime_trap("float formatting failed");
        double parsed = single ? (double)strtof(digits, NULL) : strtod(digits, NULL);
        if (parsed == value) break;
    }
    const char *exponent = strchr(digits, 'e');
    if (!exponent) {
        size_t n = strlen(digits);
        memcpy(out, digits, n);
        return n;
    }
    int point = 1 + atoi(exponent + 1);
    char *dest = out;
    const char *src = digits;
    if (*src == '-') { *dest++ = '-'; ++src; }
    if (point <= 0) {
        *dest++ = '0';
        *dest++ = '.';
        for (int i = point; i < 0; ++i) *dest++ = '0';
    }
    int pos = 0;
    for (; src < exponent; ++src) {
        if (*src == '.') continue;
        if (pos == point && point > 0) *dest++ = '.';
        *dest++ = *src;
        ++pos;
    }
    while (pos++ < point) *dest++ = '0';
    return (size_t)(dest - out);
}

static inline slime_string slime_float_string(double value, bool single) {
    char text[384];
    size_t len = slime_format_float(text, value, single);
    return slime_string_from(slime_str_lit(text, len));
}

static inline void slime_print_float(double value, bool single, bool newline) {
    char text[384];
    size_t len = slime_format_float(text, value, single);
    fwrite(text, 1, len, stdout);
    if (newline) fputc('\n', stdout);
}

/* Console & printing */
static inline void slime_println_str(slime_str s) {
    if (s.len) fwrite(s.ptr, 1, s.len, stdout);
    fputc('\n', stdout);
}
static inline void slime_print_str(slime_str s) {
    if (s.len) fwrite(s.ptr, 1, s.len, stdout);
}
static inline void slime_eprintln_str(slime_str s) {
    if (s.len) fwrite(s.ptr, 1, s.len, stderr);
    fputc('\n', stderr);
}
static inline void slime_print_i64(int64_t v, bool newline) {
    printf("%" PRId64, v);
    if (newline) putchar('\n');
}
static inline void slime_println_i64(int64_t v) { slime_print_i64(v, true); }
static inline void slime_print_u128(slime_u128 v, bool newline) {
    char digits[39];
    size_t n = 0;
    do { digits[n++] = (char)('0' + v % 10); v /= 10; } while (v);
    while (n) putchar(digits[--n]);
    if (newline) putchar('\n');
}
static inline void slime_print_u64(uint64_t v, bool newline) {
    printf("%" PRIu64, v);
    if (newline) putchar('\n');
}
static inline void slime_println_u64(uint64_t v) { slime_print_u64(v, true); }
static inline void slime_print_bool(bool v, bool newline) {
    fputs(v ? "true" : "false", stdout);
    if (newline) putchar('\n');
}
static inline void slime_println_bool(bool v) { slime_print_bool(v, true); }
static inline void slime_print_char(uint32_t cp, bool newline) {
    uint8_t buf[4];
    size_t len = 0;
    if (cp <= 0x7Fu) {
        buf[len++] = (uint8_t)cp;
    } else if (cp <= 0x7FFu) {
        buf[len++] = (uint8_t)(0xC0u | (cp >> 6));
        buf[len++] = (uint8_t)(0x80u | (cp & 0x3Fu));
    } else if (cp <= 0xFFFFu) {
        buf[len++] = (uint8_t)(0xE0u | (cp >> 12));
        buf[len++] = (uint8_t)(0x80u | ((cp >> 6) & 0x3Fu));
        buf[len++] = (uint8_t)(0x80u | (cp & 0x3Fu));
    } else if (cp <= 0x10FFFFu) {
        buf[len++] = (uint8_t)(0xF0u | (cp >> 18));
        buf[len++] = (uint8_t)(0x80u | ((cp >> 12) & 0x3Fu));
        buf[len++] = (uint8_t)(0x80u | ((cp >> 6) & 0x3Fu));
        buf[len++] = (uint8_t)(0x80u | (cp & 0x3Fu));
    } else {
        buf[0] = 0xEFu; buf[1] = 0xBFu; buf[2] = 0xBDu; len = 3;
    }
    fwrite(buf, 1, len, stdout);
    if (newline) fputc('\n', stdout);
}

/* Process capability */
static inline uint32_t slime_process_arg_count(void) {
    return g_argc > 0 ? (uint32_t)g_argc : 0u;
}
static inline slime_string slime_process_arg(uint32_t idx) {
    if ((int)idx < 0 || (int)idx >= g_argc) return slime_string_new();
    const char *a = g_argv[idx];
    return slime_string_from(slime_str_lit(a, strlen(a)));
}
static inline slime_opt_string slime_process_env(slime_str name) {
    char *cn = slime_to_cstr(name);
    const char *v = getenv(cn);
    free(cn);
    slime_opt_string r;
    if (v) {
        r.tag = 1;
        r.val = slime_string_from(slime_str_lit(v, strlen(v)));
    } else {
        r.tag = 0;
        r.val = slime_string_new();
    }
    return r;
}
static inline _Noreturn void slime_process_exit(int32_t code) { exit(code); }

typedef struct {
    int exit_code;
    slime_string out;
    slime_string err;
} slime_pipe_rec;

static slime_pipe_rec *g_pipes = NULL;
static size_t g_pipes_len = 0;
static size_t g_pipes_cap = 0;

static void slime_close_pipe(int *fd) {
    if (*fd >= 0) close(*fd);
    *fd = -1;
}

static uint64_t slime_monotonic_ms(void) {
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) != 0) slime_trap("monotonic clock failed");
    return (uint64_t)now.tv_sec * 1000 + (uint64_t)now.tv_nsec / 1000000;
}

/* Never block on one stream while the child is waiting on another. Read
 * one chunk per ready stream to keep deadlines observable even in a flood. */
static int slime_pump_pipes(pid_t pid, struct pollfd pipes[3], slime_bytes_slice input,
                            slime_pipe_rec *record, uint64_t timeout_ms, uint64_t max_bytes) {
    uint64_t start = slime_monotonic_ms();
    size_t sent = 0;
    if (!input.len) slime_close_pipe(&pipes[0].fd);
    for (int i = 0; i < 3; ++i) {
        int fd = pipes[i].fd;
        if (fd < 0) continue;
        int flags = fcntl(fd, F_GETFL);
        if (flags < 0 || fcntl(fd, F_SETFL, flags | O_NONBLOCK) < 0) return 8;
    }
    for (;;) {
        uint64_t elapsed = slime_monotonic_ms() - start;
        if (elapsed >= timeout_ms) return 11;
        int delay = (int)slime_min_int(timeout_ms - elapsed, INT_MAX);
        if (pipes[0].fd < 0 && pipes[1].fd < 0 && pipes[2].fd < 0) {
            int status;
            pid_t done = waitpid(pid, &status, WNOHANG);
            if (done == pid) {
                record->exit_code = WIFEXITED(status) ? WEXITSTATUS(status) : 128 + WTERMSIG(status);
                return 0;
            }
            if (done < 0 && errno != EINTR) return 8;
            delay = slime_min_int(delay, 2);
        }
        if (poll(pipes, 3, delay) < 0) {
            if (errno == EINTR) continue;
            return 8;
        }
        for (int i = 0; i < 3; ++i) {
            if (!pipes[i].revents) continue;
            if (i == 0) {
                ssize_t n = write(pipes[i].fd, input.ptr + sent, input.len - sent);
                if (n > 0) sent += (size_t)n;
                if (sent == input.len || (n < 0 && errno == EPIPE)) slime_close_pipe(&pipes[i].fd);
                else if (n < 0 && errno != EAGAIN && errno != EINTR) return 8;
            } else {
                uint8_t buf[16384];
                ssize_t n = read(pipes[i].fd, buf, sizeof(buf));
                if (n > 0) {
                    slime_string *dst = i == 1 ? &record->out : &record->err;
                    if ((size_t)n > max_bytes - dst->len) return 14;
                    slime_string_reserve(dst, (size_t)n);
                    memcpy(dst->ptr + dst->len, buf, (size_t)n);
                    dst->len += (size_t)n;
                } else if (n == 0) slime_close_pipe(&pipes[i].fd);
                else if (errno != EAGAIN && errno != EINTR) return 8;
            }
        }
    }
}

extern char **environ;

/* Set the child's group and streams as one spawn operation. The parent
 * never races a child-side setpgid or uses a reserved exit status for
 * setup failures. All original descriptors are above stderr. */
static int slime_spawn_piped(pid_t *pid, char **argv, int pairs[3][2]) {
    posix_spawn_file_actions_t actions;
    posix_spawnattr_t attr;
    int error = posix_spawn_file_actions_init(&actions);
    if (error) return error;
    error = posix_spawnattr_init(&attr);
    if (error) {
        posix_spawn_file_actions_destroy(&actions);
        return error;
    }
    error = posix_spawnattr_setpgroup(&attr, 0);
    if (!error) error = posix_spawnattr_setflags(&attr, POSIX_SPAWN_SETPGROUP);
    for (int i = 0; !error && i < 3; ++i) {
        error = posix_spawn_file_actions_adddup2(&actions, pairs[i][i != 0], i);
        if (!error) error = posix_spawn_file_actions_addclose(&actions, pairs[i][0]);
        if (!error) error = posix_spawn_file_actions_addclose(&actions, pairs[i][1]);
    }
    if (!error) error = posix_spawnp(pid, argv[0], &actions, &attr, argv, environ);
    posix_spawnattr_destroy(&attr);
    posix_spawn_file_actions_destroy(&actions);
    return error;
}

static int slime_run_child(char **argv, slime_bytes_slice input, slime_pipe_rec *record,
                           uint64_t timeout_ms, uint64_t max_bytes) {
    int launch_error = 8;
    int pairs[3][2] = {{-1, -1}, {-1, -1}, {-1, -1}};
    for (int i = 0; i < 3; ++i) {
        if (pipe(pairs[i]) != 0) goto fail;
        // Keep originals clear of the stdio targets even with closed parent streams.
        for (int j = 0; j < 2; ++j) {
            if (pairs[i][j] > STDERR_FILENO) continue;
            int fd = fcntl(pairs[i][j], F_DUPFD, STDERR_FILENO + 1);
            if (fd < 0) goto fail;
            close(pairs[i][j]);
            pairs[i][j] = fd;
        }
    }
    pid_t pid;
    int cause = slime_spawn_piped(&pid, argv, pairs);
    if (cause) {
        if (cause == ENOENT) launch_error = 1;
        goto fail;
    }
    struct pollfd pipes[3];
    for (int i = 0; i < 3; ++i) {
        close(pairs[i][i != 0]);
        pipes[i] = (struct pollfd){pairs[i][i == 0], i == 0 ? POLLOUT : POLLIN, 0};
    }
    // Early stdin closure is normal. Block SIGPIPE only for this pump and
    // preserve any signal already pending for the caller.
    sigset_t mask, saved, pending;
    sigemptyset(&mask);
    sigaddset(&mask, SIGPIPE);
    int error = 8;
    if (sigprocmask(SIG_BLOCK, &mask, &saved) == 0) {
        bool queued = sigpending(&pending) == 0 && sigismember(&pending, SIGPIPE);
        error = slime_pump_pipes(pid, pipes, input, record, timeout_ms, max_bytes);
        if (!queued && sigpending(&pending) == 0 && sigismember(&pending, SIGPIPE)) {
            int sig;
            (void)sigwait(&mask, &sig);
        }
        sigprocmask(SIG_SETMASK, &saved, NULL);
    }
    for (int i = 0; i < 3; ++i) slime_close_pipe(&pipes[i].fd);
    if (error) {
        if (kill(-pid, SIGKILL) < 0) (void)kill(pid, SIGKILL);
        while (waitpid(pid, NULL, 0) < 0 && errno == EINTR) {}
    }
    return error;
fail:
    for (int i = 0; i < 3; ++i) {
        slime_close_pipe(&pairs[i][0]);
        slime_close_pipe(&pairs[i][1]);
    }
    return launch_error;
}

static slime_res_u64 slime_process_child_scope_open(void) {
    slime_res_u64 r = { 0, 1ULL, 0 };
    return r;
}
static slime_res_unit slime_process_child_scope_close(uint64_t scope, uint64_t grace_ms) {
    (void)scope; (void)grace_ms;
    slime_res_unit r = { 0, 0 };
    return r;
}
static slime_res_u64 slime_process_child_run_piped(
    uint64_t scope, slime_str cmd, slime_bytes_slice args_nul,
    slime_bytes_slice stdin_data, uint64_t timeout_ms, uint64_t max_bytes
) {
    (void)scope;
    slime_res_u64 res = { 1, 0, 9 };
    if (!cmd.len || memchr(cmd.ptr, 0, cmd.len) || !max_bytes) return res;
    char *ccmd = slime_to_cstr(cmd);
    size_t argc = 1;
    for (size_t i = 0; i < args_nul.len; i++) {
        if (args_nul.ptr[i] == 0) argc++;
    }
    if (args_nul.len > 0 && args_nul.ptr[args_nul.len - 1] != 0) argc++;
    char **argv = (char **)slime_xmalloc((argc + 1) * sizeof(char *));
    argv[0] = ccmd;
    size_t ai = 1;
    size_t pos = 0;
    while (pos < args_nul.len) {
        size_t end = pos;
        while (end < args_nul.len && args_nul.ptr[end] != 0) end++;
        size_t alen = end - pos;
        char *arg = (char *)slime_xmalloc(alen + 1);
        if (alen) memcpy(arg, args_nul.ptr + pos, alen);
        arg[alen] = '\0';
        argv[ai++] = arg;
        pos = end + 1;
    }
    argv[ai] = NULL;

    slime_pipe_rec record = {0};
    res.err = slime_run_child(argv, stdin_data, &record, timeout_ms, max_bytes);
    for (size_t k = 0; k < ai; k++) free(argv[k]);
    free(argv);
    if (res.err) {
        free(record.out.ptr);
        free(record.err.ptr);
        return res;
    }

    if (g_pipes_len == g_pipes_cap) {
        size_t nc = g_pipes_cap ? g_pipes_cap * 2 : 8;
        g_pipes = (slime_pipe_rec *)slime_xrealloc(g_pipes, nc * sizeof(slime_pipe_rec));
        g_pipes_cap = nc;
    }
    size_t slot = g_pipes_len++;
    g_pipes[slot] = record;
    res.tag = 0;
    res.ok = (uint64_t)(slot + 1);
    res.err = 0;
    return res;
}
static inline int32_t slime_process_child_pipe_exit_code(uint64_t h) {
    if (h == 0 || h > g_pipes_len) return -1;
    return g_pipes[h - 1].exit_code;
}
static inline slime_string slime_process_child_pipe_stdout(uint64_t h) {
    if (h == 0 || h > g_pipes_len) return slime_string_new();
    return slime_string_clone(&g_pipes[h - 1].out);
}
static inline slime_string slime_process_child_pipe_stderr(uint64_t h) {
    if (h == 0 || h > g_pipes_len) return slime_string_new();
    return slime_string_clone(&g_pipes[h - 1].err);
}
static inline slime_res_unit slime_process_child_pipe_free(uint64_t h) {
    if (h > 0 && h <= g_pipes_len) {
        free(g_pipes[h - 1].out.ptr); g_pipes[h - 1].out.ptr = NULL; g_pipes[h - 1].out.len = 0; g_pipes[h - 1].out.cap = 0;
        free(g_pipes[h - 1].err.ptr); g_pipes[h - 1].err.ptr = NULL; g_pipes[h - 1].err.len = 0; g_pipes[h - 1].err.cap = 0;
    }
    slime_res_unit r = { 0, 0 };
    return r;
}

/* Fs capability */
static slime_res_bytes slime_fs_read_bytes(slime_str path) {
    slime_res_bytes r;
    r.tag = 1; r.ok.ptr = NULL; r.ok.len = 0; r.ok.cap = 0; r.err = 8;
    char *cp = slime_to_cstr(path);
    FILE *f = fopen(cp, "rb");
    free(cp);
    if (!f) { r.err = 1; return r; }
    size_t cap = 4096, len = 0;
    uint8_t *buf = (uint8_t *)slime_xmalloc(cap);
    for (;;) {
        if (len + 4096 > cap) {
            cap *= 2;
            buf = (uint8_t *)slime_xrealloc(buf, cap);
        }
        size_t n = fread(buf + len, 1, cap - len, f);
        len += n;
        if (n == 0) break;
    }
    int ferr = ferror(f);
    fclose(f);
    if (ferr) { free(buf); r.err = 8; return r; }
    r.tag = 0; r.ok.ptr = buf; r.ok.len = len; r.ok.cap = cap; r.err = 0;
    return r;
}
static slime_res_unit slime_fs_write_atomic(slime_str path, slime_bytes_slice data) {
    slime_res_unit r = { 1, 8 };
    char *cp = slime_to_cstr(path);
    size_t tmplen = strlen(cp) + 32;
    char *tmp = (char *)slime_xmalloc(tmplen);
    snprintf(tmp, tmplen, "%s.tmp.%ld", cp, (long)getpid());
    FILE *f = fopen(tmp, "wb");
    if (!f) { free(tmp); free(cp); return r; }
    bool ok = (data.len == 0) || (fwrite(data.ptr, 1, data.len, f) == data.len);
    if (fflush(f) != 0) ok = false;
    if (fclose(f) != 0) ok = false;
    if (!ok || rename(tmp, cp) != 0) {
        unlink(tmp);
        free(tmp);
        free(cp);
        return r;
    }
    free(tmp);
    free(cp);
    r.tag = 0; r.err = 0;
    return r;
}
static slime_res_bool slime_fs_exists(slime_str path) {
    char *cp = slime_to_cstr(path);
    struct stat st;
    bool ex = (stat(cp, &st) == 0);
    free(cp);
    slime_res_bool r = { 0, ex ? 1 : 0, 0 };
    return r;
}
static slime_res_unit slime_fs_mkdir_p(slime_str path) {
    char *cp = slime_to_cstr(path);
    for (char *p = cp + 1; *p; p++) {
        if (*p == '/') {
            *p = '\0';
            mkdir(cp, 0755);
            *p = '/';
        }
    }
    int rc = mkdir(cp, 0755);
    bool ok = (rc == 0 || errno == EEXIST);
    free(cp);
    slime_res_unit r = { ok ? 0 : 1, ok ? 0 : 8 };
    return r;
}
static slime_res_unit slime_fs_remove(slime_str path) {
    char *cp = slime_to_cstr(path);
    int rc = unlink(cp);
    free(cp);
    slime_res_unit r = { rc == 0 ? 0 : 1, rc == 0 ? 0 : 1 };
    return r;
}
/* Bucket, insertion order and inverse position share the same power-of-two
 * allocation. As in order_index.slime, aux[cap-row] holds the row's hash
 * and aux[row-1] holds its order position. At half load these never meet. */
typedef struct { uint32_t bucket, order, aux; } slime_order_slot;
/* Empty buffers are valid moved-from values. Clear preserves capacity,
 * while overwrites and scope exits release the backing after live elements. */
#define SLIME_BUFFER_OWNER(T, CHILD)                                              \
    static inline void T##_release_elements(T *buffer) {                          \
        slime_walk visit = CHILD;                                                 \
        if (visit) {                                                              \
            for (size_t i = 0; i < buffer->len; ++i)                              \
                visit(&buffer->ptr[i], SL_FREE, 0);                                \
        }                                                                         \
        buffer->len = 0;                                                          \
    }                                                                             \
    static inline void T##_drop(void **args) {                                    \
        T *owner = args[0];                                                       \
        T##_release_elements(owner);                                              \
        free(owner->ptr);                                                         \
        *owner = (T){0};                                                          \
    }                                                                             \
    static inline T T##_take(T *owner) {                                          \
        T value = *owner;                                                         \
        *owner = (T){0};                                                          \
        return value;                                                             \
    }                                                                             \
    static inline void T##_replace(T *owner, T value) {                            \
        T##_drop((void *[]){ owner });                                            \
        *owner = value;                                                           \
    }

/* A tagged value owns only its active payload. The layout visitor checks
 * the discriminant before following any nested owner. */
#define SLIME_PAYLOAD_OWNER(T, WALK)                                              \
    static inline void T##_drop(void **args) {                                    \
        T *value = args[0];                                                       \
        WALK(value, SL_FREE, 0);                                                  \
        *value = (T){0};                                                          \
    }                                                                             \
    static inline T T##_take(T *owner) {                                          \
        T value = *owner;                                                         \
        *owner = (T){0};                                                          \
        return value;                                                             \
    }                                                                             \
    static inline void T##_replace(T *owner, T value) {                            \
        T##_drop((void *[]){ owner });                                            \
        *owner = value;                                                           \
    }

SLIME_BUFFER_OWNER(slime_string, NULL)
SLIME_BUFFER_OWNER(slime_bytes_vec, NULL)

typedef bool (*slime_same)(const void *, const void *);
typedef struct {
    slime_order_slot *slots;
    uint8_t *keys, *values;
    size_t key_size, value_size;
    uint32_t len, cap;
    slime_walk key_action, value_action;
    slime_same equal;
} slime_order;

static uint32_t slime_mix(uint32_t h, uint32_t v) { return (h ^ v) * 16777619u; }
static uint32_t slime_mix64(uint32_t h, uint64_t v) {
    return slime_mix(slime_mix(h, (uint32_t)v), (uint32_t)(v >> 32));
}
static uint32_t slime_mix_text(uint32_t h, slime_str s) {
    h = slime_mix64(h, s.len);
    for (size_t i = 0; i < s.len; ++i) h = slime_mix(h, s.ptr[i]);
    return h;
}
static void *slime_order_key(slime_order *m, uint32_t row) {
    return m->keys + (row - 1u) * m->key_size;
}
static void *slime_order_value(slime_order *m, uint32_t row) {
    return m->values + (row - 1u) * m->value_size;
}
static void slime_order_clear(slime_order *m) {
    for (uint32_t row = 1; row <= m->len; ++row) {
        m->key_action(slime_order_key(m, row), SL_FREE, 0);
        if (m->value_action) m->value_action(slime_order_value(m, row), SL_FREE, 0);
    }
    if (m->cap) memset(m->slots, 0, (size_t)m->cap * sizeof(*m->slots));
    m->len = 0;
}
static void slime_order_drop(void **args) {
    slime_order *m = args[0];
    slime_order_clear(m);
    free(m->slots);
    free(m->keys);
    free(m->values);
    *m = (slime_order){0};
}
static slime_order slime_order_take(slime_order *m) {
    slime_order moved = *m;
    *m = (slime_order){0};
    return moved;
}
static void slime_order_replace(slime_order *m, slime_order other) {
    slime_order_drop((void *[]){m});
    *m = other;
}

static void slime_order_append(slime_order_slot *slots, uint32_t cap, uint32_t row, uint32_t hash) {
    uint32_t bucket = hash & (cap - 1u);
    while (slots[bucket].bucket) bucket = (bucket + 1u) & (cap - 1u);
    slots[bucket].bucket = row;
    uint32_t pos = ++slots[0].order;
    slots[pos].order = row;
    slots[row - 1u].aux = pos;
    slots[cap - row].aux = hash;
}

static void slime_order_reserve(slime_order *m, size_t extra) {
    if (extra > (1u << 30) - m->len) slime_trap("collection capacity overflow");
    size_t want = m->len + extra;
    if (want <= m->cap / 2u) return;
    uint32_t cap = m->cap ? m->cap : 8u;
    while (want > cap / 2u) cap *= 2u;
    if (SIZE_MAX / cap < sizeof(slime_order_slot) ||
        SIZE_MAX / (cap / 2u) < m->key_size || SIZE_MAX / (cap / 2u) < m->value_size)
        slime_trap("collection capacity overflow");

    slime_order_slot *slots = calloc(cap, sizeof(*slots));
    uint8_t *keys = malloc((cap / 2u) * m->key_size);
    uint8_t *values = m->value_size ? malloc((cap / 2u) * m->value_size) : NULL;
    if (!slots || !keys || (m->value_size && !values)) {
        free(slots);
        free(keys);
        free(values);
        slime_trap("out of memory");
    }
    if (m->len) {
        memcpy(keys, m->keys, m->len * m->key_size);
        if (values) memcpy(values, m->values, m->len * m->value_size);
        for (uint32_t i = 1; i <= m->slots[0].order; ++i) {
            uint32_t row = m->slots[i].order;
            if (row) slime_order_append(slots, cap, row, m->slots[m->cap - row].aux);
        }
    }
    free(m->slots);
    free(m->keys);
    free(m->values);
    m->slots = slots;
    m->keys = keys;
    m->values = values;
    m->cap = cap;
}
static slime_order slime_order_new(size_t key_size, size_t value_size, slime_walk key,
                                   slime_walk value, slime_same same, size_t capacity) {
    slime_order m = {.key_size = key_size, .value_size = value_size, .key_action = key,
                     .value_action = value, .equal = same};
    slime_order_reserve(&m, capacity);
    return m;
}

static uint32_t slime_order_find(slime_order *m, void *key, uint32_t hash) {
    uint32_t b = hash & (m->cap - 1u);
    while (m->slots[b].bucket) {
        uint32_t row = m->slots[b].bucket;
        if (m->slots[m->cap - row].aux == hash && m->equal(slime_order_key(m, row), key)) break;
        b = (b + 1u) & (m->cap - 1u);
    }
    return b;
}
static bool slime_order_put(slime_order *m, void *key, void *value) {
    uint32_t hash = m->key_action(key, SL_HASH, 2166136261u);
    uint32_t row = m->cap ? m->slots[slime_order_find(m, key, hash)].bucket : 0;
    bool inserted = !row;
    if (inserted) {
        slime_order_reserve(m, 1);
        row = ++m->len;
        slime_order_append(m->slots, m->cap, row, hash);
        memcpy(slime_order_key(m, row), key, m->key_size);
    } else {
        // Each insert consumes both arguments. An existing row keeps its
        // key and order position, replacing only its value.
        m->key_action(key, SL_FREE, 0);
        if (m->value_action) m->value_action(slime_order_value(m, row), SL_FREE, 0);
    }
    if (value) memcpy(slime_order_value(m, row), value, m->value_size);
    return inserted;
}
static slime_order slime_order_clone(slime_order *src) {
    slime_order result = slime_order_new(src->key_size, src->value_size, src->key_action,
                                         src->value_action, src->equal, src->len);
    if (!src->len) return result;
    for (uint32_t i = 1; i <= src->slots[0].order; ++i) {
        uint32_t row = src->slots[i].order;
        if (!row) continue;
        void *value = src->values ? slime_order_value(src, row) : NULL;
        uint32_t next = ++result.len;
        slime_order_append(result.slots, result.cap, next, src->slots[src->cap - row].aux);
        void *dest = slime_order_key(&result, next);
        memcpy(dest, slime_order_key(src, row), src->key_size);
        result.key_action(dest, SL_DUP, 0);
        if (value) {
            dest = slime_order_value(&result, next);
            memcpy(dest, value, src->value_size);
            if (result.value_action) result.value_action(dest, SL_DUP, 0);
        }
    }
    return result;
}

static void slime_order_erase(slime_order *m, uint32_t at, bool unordered) {
    slime_order_slot *s = m->slots;
    uint32_t mask = m->cap - 1u, row = s[at].bucket;
    uint32_t hole = at, scan = (at + 1u) & mask;
    while (s[scan].bucket) {
        uint32_t home = s[m->cap - s[scan].bucket].aux & mask;
        if (((hole - home) & mask) < ((scan - home) & mask)) {
            s[hole].bucket = s[scan].bucket;
            hole = scan;
        }
        scan = (scan + 1u) & mask;
    }
    s[hole].bucket = 0;
    uint32_t tail = s[0].order, position = s[row - 1u].aux;
    s[position].order = 0;
    if (unordered && position != tail) {
        uint32_t last = s[tail].order;
        s[position].order = last;
        s[last - 1u].aux = position;
        s[tail].order = 0;
    }
    while (tail && !s[tail].order) --tail;
    m->key_action(slime_order_key(m, row), SL_FREE, 0);
    if (row != m->len) {
        uint32_t hash = s[m->cap - m->len].aux;
        uint32_t bucket = hash & mask;
        while (s[bucket].bucket != m->len) bucket = (bucket + 1u) & mask;
        s[bucket].bucket = row;
        s[m->cap - row].aux = hash;
        uint32_t order = s[m->len - 1u].aux;
        s[order].order = row;
        s[row - 1u].aux = order;
        memcpy(slime_order_key(m, row), slime_order_key(m, m->len), m->key_size);
        if (m->values) memcpy(slime_order_value(m, row), slime_order_value(m, m->len), m->value_size);
    }
    --m->len;
    if (tail - m->len >= (tail + 3u) / 4u) {
        uint32_t kept = 0;
        for (uint32_t i = 1; i <= tail; ++i) {
            uint32_t live = s[i].order;
            if (live) {
                s[++kept].order = live;
                s[live - 1u].aux = kept;
            }
        }
        tail = kept;
    }
    s[0].order = tail;
}

typedef enum { SL_LOOKUP, SL_ERASE, SL_SWAP, SL_INDEX } slime_lookup;
static bool slime_order_get(slime_order *m, void *key, void *out, slime_lookup mode) {
    uint32_t bucket = m->len ? slime_order_find(m, key, m->key_action(key, SL_HASH, 2166136261u)) : 0;
    uint32_t row = m->len ? m->slots[bucket].bucket : 0;
    if (!row) {
        if (mode == SL_INDEX) slime_trap("map key not found");
        return false;
    }
    // Lookups borrow the value, while removal transfers it. Only an
    // explicit collection clone duplicates nested owner storage.
    if (out) memcpy(out, slime_order_value(m, row), m->value_size);
    if (mode == SL_ERASE || mode == SL_SWAP) slime_order_erase(m, bucket, mode == SL_SWAP);
    return true;
}

typedef struct { _Atomic uint64_t *cell; } slime_atomic_u64;
typedef struct { _Atomic bool *cell; } slime_atomic_bool;

static inline slime_atomic_u64 slime_atomic_u64_new(uint64_t v) {
    _Atomic uint64_t *p = (_Atomic uint64_t *)calloc(1u, sizeof(_Atomic uint64_t));
    if (!p) slime_trap("out of memory");
    atomic_init(p, v);
    return (slime_atomic_u64){ p };
}
static inline void slime_atomic_u64_drop(void **args) {
    slime_atomic_u64 *a = (slime_atomic_u64 *)args[0];
    free(a->cell);
    a->cell = NULL;
}
static inline slime_atomic_u64 slime_atomic_u64_take(slime_atomic_u64 *a) {
    slime_atomic_u64 out = *a;
    a->cell = NULL;
    return out;
}
static inline void slime_atomic_u64_replace(slime_atomic_u64 *a, slime_atomic_u64 v) {
    slime_atomic_u64_drop((void *[]){ a });
    *a = v;
}
static inline uint64_t slime_atomic_u64_load(slime_atomic_u64 a) {
    if (!a.cell) slime_trap("AtomicU64 dropped");
    return atomic_load_explicit(a.cell, memory_order_seq_cst);
}
static inline void slime_atomic_u64_store(slime_atomic_u64 a, uint64_t v) {
    if (!a.cell) slime_trap("AtomicU64 dropped");
    atomic_store_explicit(a.cell, v, memory_order_seq_cst);
}
static inline uint64_t slime_atomic_u64_fetch_add(slime_atomic_u64 a, uint64_t d) {
    if (!a.cell) slime_trap("AtomicU64 dropped");
    return atomic_fetch_add_explicit(a.cell, d, memory_order_seq_cst);
}
static inline uint64_t slime_atomic_u64_cas(slime_atomic_u64 a, uint64_t exp, uint64_t des) {
    if (!a.cell) slime_trap("AtomicU64 dropped");
    atomic_compare_exchange_strong_explicit(a.cell, &exp, des, memory_order_seq_cst, memory_order_seq_cst);
    return exp;
}

static inline slime_atomic_bool slime_atomic_bool_new(bool v) {
    _Atomic bool *p = (_Atomic bool *)calloc(1u, sizeof(_Atomic bool));
    if (!p) slime_trap("out of memory");
    atomic_init(p, v);
    return (slime_atomic_bool){ p };
}
static inline void slime_atomic_bool_drop(void **args) {
    slime_atomic_bool *a = (slime_atomic_bool *)args[0];
    free(a->cell);
    a->cell = NULL;
}
static inline slime_atomic_bool slime_atomic_bool_take(slime_atomic_bool *a) {
    slime_atomic_bool out = *a;
    a->cell = NULL;
    return out;
}
static inline void slime_atomic_bool_replace(slime_atomic_bool *a, slime_atomic_bool v) {
    slime_atomic_bool_drop((void *[]){ a });
    *a = v;
}
static inline bool slime_atomic_bool_load(slime_atomic_bool a) {
    if (!a.cell) slime_trap("AtomicBool dropped");
    return atomic_load_explicit(a.cell, memory_order_seq_cst);
}
static inline void slime_atomic_bool_store(slime_atomic_bool a, bool v) {
    if (!a.cell) slime_trap("AtomicBool dropped");
    atomic_store_explicit(a.cell, v, memory_order_seq_cst);
}
static inline bool slime_atomic_bool_swap(slime_atomic_bool a, bool v) {
    if (!a.cell) slime_trap("AtomicBool dropped");
    return atomic_exchange_explicit(a.cell, v, memory_order_seq_cst);
}

/* Deterministic programmable-history replay runtime (`Tape`, `Run`, `Branch`). */
typedef void (*slime_replay_step_fn)(void *world, const void *input, const void *params);
typedef void (*slime_replay_gen_fn)(void **env, uint32_t tick, void *out);
typedef bool (*slime_replay_pred_fn)(void **env, const void *world);
typedef void (*slime_replay_obs_fn)(void **env, const void *world, void *out);

typedef struct {
    _Atomic uint32_t rc;
    uint8_t *data;
    size_t len;
    size_t elem_size;
    slime_walk visit;
} slime_replay_tape_obj;

typedef struct { slime_replay_tape_obj *p; } slime_replay_tape;

typedef struct {
    uint32_t start_tick;
    slime_replay_step_fn step_fn;
    uint8_t *params;
} slime_replay_seg;

typedef struct {
    uint32_t tick;
    uint8_t *state;
} slime_replay_ckpt;

typedef struct {
    _Atomic uint32_t rc;
    slime_replay_tape_obj *tape;
    uint32_t ticks;
    size_t world_size;
    slime_walk world_visit;
    size_t params_size;
    slime_walk params_visit;
    slime_replay_seg *segs;
    size_t segs_len;
    slime_replay_ckpt *ckpts;
    size_t ckpts_len;
    size_t ckpts_cap;
} slime_replay_run_obj;

typedef struct { slime_replay_run_obj *p; } slime_replay_run;

typedef struct {
    slime_replay_tape_obj *tape;
    uint32_t after_tick;
    size_t world_size;
    slime_walk world_visit;
    size_t params_size;
    slime_walk params_visit;
    uint8_t *origin;
    uint8_t *state;
    slime_replay_step_fn step_fn;
    uint8_t *params;
    slime_replay_seg *prefix_segs;
    size_t prefix_segs_len;
} slime_replay_branch_obj;

typedef struct { slime_replay_branch_obj *p; } slime_replay_branch;

static inline uint8_t *slime_replay_copy_buf(const void *src, size_t size, slime_walk visit) {
    if (!src || size == 0) return NULL;
    uint8_t *dst = (uint8_t *)slime_xmalloc(size);
    memcpy(dst, src, size);
    if (visit) visit(dst, SL_DUP, 0);
    return dst;
}
static inline void slime_replay_free_buf(uint8_t *buf, slime_walk visit) {
    if (!buf) return;
    if (visit) visit(buf, SL_FREE, 0);
    free(buf);
}

static inline slime_replay_tape_obj *slime_replay_tape_retain_obj(slime_replay_tape_obj *o) {
    if (o) atomic_fetch_add_explicit(&o->rc, 1u, memory_order_relaxed);
    return o;
}
static inline void slime_replay_tape_release_obj(slime_replay_tape_obj *o) {
    if (!o) return;
    if (atomic_fetch_sub_explicit(&o->rc, 1u, memory_order_acq_rel) == 1u) {
        if (o->visit) {
            for (size_t i = 0; i < o->len; ++i) o->visit(o->data + i * o->elem_size, SL_FREE, 0);
        }
        free(o->data);
        free(o);
    }
}
static inline slime_replay_tape slime_replay_tape_clone(slime_replay_tape t) {
    return (slime_replay_tape){ slime_replay_tape_retain_obj(t.p) };
}
static inline void slime_replay_tape_drop(void **args) {
    slime_replay_tape *t = (slime_replay_tape *)args[0];
    slime_replay_tape_release_obj(t->p);
    t->p = NULL;
}
static inline slime_replay_tape slime_replay_tape_take(slime_replay_tape *t) {
    slime_replay_tape out = *t;
    t->p = NULL;
    return out;
}
static inline void slime_replay_tape_replace(slime_replay_tape *t, slime_replay_tape v) {
    slime_replay_tape_drop((void *[]){ t });
    *t = v;
}

static inline slime_replay_tape slime_replay_tape_generate(
    uint32_t len, size_t elem_size, slime_walk visit, slime_replay_gen_fn gen, void **env
) {
    if (elem_size && (size_t)len > SIZE_MAX / elem_size) slime_trap("tape allocation overflow");
    slime_replay_tape_obj *o = (slime_replay_tape_obj *)slime_xmalloc(sizeof(*o));
    atomic_init(&o->rc, 1u);
    o->len = (size_t)len;
    o->elem_size = elem_size ? elem_size : 1u;
    o->visit = visit;
    o->data = len ? (uint8_t *)slime_xmalloc((size_t)len * o->elem_size) : NULL;
    for (uint32_t t = 0; t < len; ++t) gen(env, t, o->data + (size_t)t * o->elem_size);
    return (slime_replay_tape){ o };
}
static inline size_t slime_replay_tape_len(slime_replay_tape t) {
    return t.p ? t.p->len : 0u;
}
static inline bool slime_replay_tape_get(slime_replay_tape t, uint32_t tick, void *out) {
    if (!t.p || (size_t)tick >= t.p->len) return false;
    memcpy(out, t.p->data + (size_t)tick * t.p->elem_size, t.p->elem_size);
    if (t.p->visit) t.p->visit(out, SL_DUP, 0);
    return true;
}
typedef bool (*slime_replay_shift_pred_fn)(void **env, const void *elem);
static inline bool slime_replay_tape_shift(
    slime_replay_tape src,
    int64_t delta,
    slime_replay_shift_pred_fn is_target, void **target_env,
    slime_replay_shift_pred_fn is_neutral, void **neutral_env,
    const void *neutral,
    slime_replay_tape *out
) {
    if (!src.p) return false;
    int64_t len = (int64_t)src.p->len;
    size_t es = src.p->elem_size;
    slime_walk visit = src.p->visit;
    uint8_t *buf = src.p->len ? (uint8_t *)slime_xmalloc(src.p->len * es) : NULL;
    for (size_t i = 0; i < src.p->len; ++i) {
        memcpy(buf + i * es, src.p->data + i * es, es);
        if (visit) visit(buf + i * es, SL_DUP, 0);
    }
    size_t *dsts = src.p->len ? (size_t *)slime_xmalloc(src.p->len * sizeof(size_t)) : NULL;
    uint8_t **vals = src.p->len ? (uint8_t **)slime_xmalloc(src.p->len * sizeof(uint8_t *)) : NULL;
    size_t moved = 0u;
    for (size_t i = 0; i < src.p->len; ++i) {
        const uint8_t *item = src.p->data + i * es;
        if (is_target(target_env, item)) {
            if ((delta > 0 && (int64_t)i > INT64_MAX - delta) ||
                (delta < 0 && (int64_t)i < INT64_MIN - delta)) {
                goto fail;
            }
            int64_t dst = (int64_t)i + delta;
            if (dst < 0 || dst >= len) goto fail;
            dsts[moved] = (size_t)dst;
            vals[moved] = (uint8_t *)slime_xmalloc(es);
            memcpy(vals[moved], item, es);
            if (visit) visit(vals[moved], SL_DUP, 0);
            moved++;
            if (visit) visit(buf + i * es, SL_FREE, 0);
            memcpy(buf + i * es, neutral, es);
            if (visit) visit(buf + i * es, SL_DUP, 0);
        }
    }
    for (size_t m = 0; m < moved; ++m) {
        size_t dst = dsts[m];
        if (!is_neutral(neutral_env, buf + dst * es)) goto fail;
        if (visit) visit(buf + dst * es, SL_FREE, 0);
        memcpy(buf + dst * es, vals[m], es);
        free(vals[m]);
        vals[m] = NULL;
    }
    free(dsts);
    free(vals);
    slime_replay_tape_obj *o = (slime_replay_tape_obj *)slime_xmalloc(sizeof(*o));
    atomic_init(&o->rc, 1u);
    o->len = src.p->len;
    o->elem_size = es;
    o->visit = visit;
    o->data = buf;
    *out = (slime_replay_tape){ o };
    return true;
fail:
    for (size_t m = 0; m < moved; ++m) {
        if (vals[m]) {
            if (visit) visit(vals[m], SL_FREE, 0);
            free(vals[m]);
        }
    }
    free(dsts);
    free(vals);
    if (buf) {
        for (size_t i = 0; i < src.p->len; ++i) {
            if (visit) visit(buf + i * es, SL_FREE, 0);
        }
        free(buf);
    }
    return false;
}

static inline void slime_replay_run_push_ckpt(slime_replay_run_obj *r, uint32_t tick, const void *state) {
    if (r->ckpts_len == r->ckpts_cap) {
        size_t nc = r->ckpts_cap ? r->ckpts_cap * 2u : 8u;
        r->ckpts = (slime_replay_ckpt *)slime_xrealloc(r->ckpts, nc * sizeof(*r->ckpts));
        r->ckpts_cap = nc;
    }
    r->ckpts[r->ckpts_len++] = (slime_replay_ckpt){ tick, slime_replay_copy_buf(state, r->world_size, r->world_visit) };
}
static inline slime_replay_seg slime_replay_run_seg_for(const slime_replay_run_obj *r, uint32_t tick) {
    slime_replay_seg cur = r->segs[0];
    for (size_t i = 1; i < r->segs_len; ++i) {
        if (r->segs[i].start_tick <= tick) cur = r->segs[i];
        else break;
    }
    return cur;
}
static inline slime_replay_run_obj *slime_replay_run_retain_obj(slime_replay_run_obj *o) {
    if (o) atomic_fetch_add_explicit(&o->rc, 1u, memory_order_relaxed);
    return o;
}
static inline void slime_replay_run_release_obj(slime_replay_run_obj *o) {
    if (!o) return;
    if (atomic_fetch_sub_explicit(&o->rc, 1u, memory_order_acq_rel) == 1u) {
        slime_replay_tape_release_obj(o->tape);
        for (size_t i = 0; i < o->segs_len; ++i) slime_replay_free_buf(o->segs[i].params, o->params_visit);
        free(o->segs);
        for (size_t i = 0; i < o->ckpts_len; ++i) slime_replay_free_buf(o->ckpts[i].state, o->world_visit);
        free(o->ckpts);
        free(o);
    }
}
static inline slime_replay_run slime_replay_run_clone(slime_replay_run r) {
    return (slime_replay_run){ slime_replay_run_retain_obj(r.p) };
}
static inline void slime_replay_run_drop(void **args) {
    slime_replay_run *r = (slime_replay_run *)args[0];
    slime_replay_run_release_obj(r->p);
    r->p = NULL;
}
static inline slime_replay_run slime_replay_run_take(slime_replay_run *r) {
    slime_replay_run out = *r;
    r->p = NULL;
    return out;
}
static inline void slime_replay_run_replace(slime_replay_run *r, slime_replay_run v) {
    slime_replay_run_drop((void *[]){ r });
    *r = v;
}

static inline void slime_replay_branch_drop(void **args) {
    slime_replay_branch *b = (slime_replay_branch *)args[0];
    slime_replay_branch_obj *o = b->p;
    if (o) {
        slime_replay_tape_release_obj(o->tape);
        slime_replay_free_buf(o->origin, o->world_visit);
        slime_replay_free_buf(o->state, o->world_visit);
        slime_replay_free_buf(o->params, o->params_visit);
        for (size_t i = 0; i < o->prefix_segs_len; ++i) slime_replay_free_buf(o->prefix_segs[i].params, o->params_visit);
        free(o->prefix_segs);
        free(o);
        b->p = NULL;
    }
}
static inline slime_replay_branch slime_replay_branch_take(slime_replay_branch *b) {
    slime_replay_branch out = *b;
    b->p = NULL;
    return out;
}
static inline void slime_replay_branch_replace(slime_replay_branch *b, slime_replay_branch v) {
    slime_replay_branch_drop((void *[]){ b });
    *b = v;
}

static inline slime_replay_run slime_replay_simulate(
    const void *init, slime_replay_tape tape, uint32_t ticks,
    const void *params, size_t world_size, slime_walk world_visit,
    size_t params_size, slime_walk params_visit, slime_replay_step_fn step_fn
) {
    if (!tape.p || (size_t)ticks > tape.p->len) slime_trap("simulate tick count exceeds tape length");
    if (!step_fn) slime_trap("missing @step function for simulate");
    slime_replay_run_obj *r = (slime_replay_run_obj *)slime_xmalloc(sizeof(*r));
    atomic_init(&r->rc, 1u);
    r->tape = slime_replay_tape_retain_obj(tape.p);
    r->ticks = ticks;
    r->world_size = world_size;
    r->world_visit = world_visit;
    r->params_size = params_size;
    r->params_visit = params_visit;
    r->segs_len = 1u;
    r->segs = (slime_replay_seg *)slime_xmalloc(sizeof(slime_replay_seg));
    r->segs[0] = (slime_replay_seg){ 0u, step_fn, slime_replay_copy_buf(params, params_size, params_visit) };
    r->ckpts = NULL; r->ckpts_len = 0u; r->ckpts_cap = 0u;
    uint8_t *cur = slime_replay_copy_buf(init, world_size, world_visit);
    slime_replay_run_push_ckpt(r, 0u, cur);
    for (uint32_t t = 0; t < ticks; ++t) {
        step_fn(cur, tape.p->data + (size_t)t * tape.p->elem_size, r->segs[0].params);
        uint32_t nt = t + 1u;
        if (nt % 8u == 0u || nt == ticks) slime_replay_run_push_ckpt(r, nt, cur);
    }
    slime_replay_free_buf(cur, world_visit);
    return (slime_replay_run){ r };
}

static inline bool slime_replay_run_at(slime_replay_run run, uint32_t tick, void *out) {
    slime_replay_run_obj *r = run.p;
    if (!r || tick > r->ticks || r->ckpts_len == 0u) return false;
    size_t best = 0u;
    for (size_t i = 0; i < r->ckpts_len; ++i) {
        if (r->ckpts[i].tick == tick) {
            memcpy(out, r->ckpts[i].state, r->world_size);
            if (r->world_visit) r->world_visit(out, SL_DUP, 0);
            return true;
        }
        if (r->ckpts[i].tick < tick && r->ckpts[i].tick >= r->ckpts[best].tick) best = i;
    }
    uint8_t *cur = slime_replay_copy_buf(r->ckpts[best].state, r->world_size, r->world_visit);
    for (uint32_t t = r->ckpts[best].tick; t < tick; ++t) {
        slime_replay_seg seg = slime_replay_run_seg_for(r, t);
        seg.step_fn(cur, r->tape->data + (size_t)t * r->tape->elem_size, seg.params);
    }
    memcpy(out, cur, r->world_size);
    free(cur);
    return true;
}

static inline void slime_replay_run_final(slime_replay_run run, void *out) {
    if (!slime_replay_run_at(run, run.p ? run.p->ticks : 0u, out)) slime_trap("missing final state");
}

static inline bool slime_replay_run_first(
    slime_replay_run run, slime_replay_pred_fn pred, void **env, uint32_t *tick_out, void *world_out
) {
    slime_replay_run_obj *r = run.p;
    if (!r || r->ckpts_len == 0u) return false;
    uint8_t *cur = slime_replay_copy_buf(r->ckpts[0].state, r->world_size, r->world_visit);
    if (pred(env, cur)) {
        *tick_out = 0u;
        memcpy(world_out, cur, r->world_size);
        free(cur);
        return true;
    }
    for (uint32_t t = 0; t < r->ticks; ++t) {
        slime_replay_seg seg = slime_replay_run_seg_for(r, t);
        seg.step_fn(cur, r->tape->data + (size_t)t * r->tape->elem_size, seg.params);
        if (pred(env, cur)) {
            *tick_out = t + 1u;
            memcpy(world_out, cur, r->world_size);
            free(cur);
            return true;
        }
    }
    slime_replay_free_buf(cur, r->world_visit);
    return false;
}

static inline bool slime_replay_run_branch(slime_replay_run run, uint32_t after, slime_replay_branch *out) {
    slime_replay_run_obj *r = run.p;
    if (!r || after > r->ticks) return false;
    uint8_t *st = (uint8_t *)slime_xmalloc(r->world_size ? r->world_size : 1u);
    if (!slime_replay_run_at(run, after, st)) { free(st); return false; }
    slime_replay_branch_obj *b = (slime_replay_branch_obj *)slime_xmalloc(sizeof(*b));
    b->tape = slime_replay_tape_retain_obj(r->tape);
    b->after_tick = after;
    b->world_size = r->world_size;
    b->world_visit = r->world_visit;
    b->params_size = r->params_size;
    b->params_visit = r->params_visit;
    b->origin = slime_replay_copy_buf(r->ckpts[0].state, r->world_size, r->world_visit);
    b->state = st;
    slime_replay_seg active = slime_replay_run_seg_for(r, after);
    b->step_fn = active.step_fn;
    b->params = slime_replay_copy_buf(active.params, r->params_size, r->params_visit);
    size_t keep = 0u;
    for (size_t i = 0; i < r->segs_len; ++i) {
        if (r->segs[i].start_tick < after || r->segs[i].start_tick == 0u) ++keep;
    }
    if (keep == 0u) keep = 1u;
    b->prefix_segs = (slime_replay_seg *)slime_xmalloc(keep * sizeof(slime_replay_seg));
    b->prefix_segs_len = 0u;
    for (size_t i = 0; i < r->segs_len; ++i) {
        if (r->segs[i].start_tick < after || r->segs[i].start_tick == 0u) {
            b->prefix_segs[b->prefix_segs_len++] = (slime_replay_seg){
                r->segs[i].start_tick, r->segs[i].step_fn,
                slime_replay_copy_buf(r->segs[i].params, r->params_size, r->params_visit)
            };
        }
    }
    if (b->prefix_segs_len == 0u) {
        b->prefix_segs[b->prefix_segs_len++] = (slime_replay_seg){
            active.start_tick, active.step_fn,
            slime_replay_copy_buf(active.params, r->params_size, r->params_visit)
        };
    }
    out->p = b;
    return true;
}

static inline bool slime_replay_branch_set_params(slime_replay_branch *br, const void *params) {
    if (!br || !br->p) return false;
    slime_replay_branch_obj *b = br->p;
    slime_replay_free_buf(b->params, b->params_visit);
    b->params = slime_replay_copy_buf(params, b->params_size, b->params_visit);
    return true;
}

static inline bool slime_replay_branch_run(slime_replay_branch *br, uint32_t add_ticks, slime_replay_run *out) {
    if (!br || !br->p) return false;
    slime_replay_branch_obj *b = br->p;
    if (add_ticks > UINT32_MAX - b->after_tick) return false;
    uint32_t end_tick = b->after_tick + add_ticks;
    if ((size_t)end_tick > b->tape->len) return false;
    slime_replay_run_obj *r = (slime_replay_run_obj *)slime_xmalloc(sizeof(*r));
    atomic_init(&r->rc, 1u);
    r->tape = slime_replay_tape_retain_obj(b->tape);
    r->ticks = end_tick;
    r->world_size = b->world_size;
    r->world_visit = b->world_visit;
    r->params_size = b->params_size;
    r->params_visit = b->params_visit;
    r->segs_len = b->prefix_segs_len + 1u;
    r->segs = (slime_replay_seg *)slime_xmalloc(r->segs_len * sizeof(slime_replay_seg));
    for (size_t i = 0; i < b->prefix_segs_len; ++i) {
        r->segs[i] = (slime_replay_seg){
            b->prefix_segs[i].start_tick, b->prefix_segs[i].step_fn,
            slime_replay_copy_buf(b->prefix_segs[i].params, b->params_size, b->params_visit)
        };
    }
    r->segs[b->prefix_segs_len] = (slime_replay_seg){
        b->after_tick, b->step_fn,
        slime_replay_copy_buf(b->params, b->params_size, b->params_visit)
    };
    r->ckpts = NULL; r->ckpts_len = 0u; r->ckpts_cap = 0u;
    slime_replay_run_push_ckpt(r, 0u, b->origin);
    if (b->after_tick > 0u) slime_replay_run_push_ckpt(r, b->after_tick, b->state);
    uint8_t *cur = slime_replay_copy_buf(b->state, b->world_size, b->world_visit);
    for (uint32_t t = b->after_tick; t < end_tick; ++t) {
        b->step_fn(cur, b->tape->data + (size_t)t * b->tape->elem_size, b->params);
        uint32_t nt = t + 1u;
        if (nt % 8u == 0u || nt == end_tick) slime_replay_run_push_ckpt(r, nt, cur);
    }
    slime_replay_free_buf(cur, b->world_visit);
    out->p = r;
    return true;
}

static inline bool slime_replay_run_replay(slime_replay_run run, const void *params, slime_replay_run *out) {
    slime_replay_run_obj *r = run.p;
    if (!r || r->ckpts_len == 0u || r->segs_len == 0u) return false;
    slime_replay_tape t = { r->tape };
    *out = slime_replay_simulate(r->ckpts[0].state, t, r->ticks, params ? params : r->segs[0].params,
                                 r->world_size, r->world_visit, r->params_size, r->params_visit, r->segs[0].step_fn);
    return true;
}

static inline bool slime_replay_run_diff(
    slime_replay_run ra, slime_replay_run rb, slime_replay_obs_fn obs, void **env,
    size_t obs_size, slime_walk obs_visit, slime_same obs_eq,
    bool *found_out, uint32_t *tick_out, void *left_out, void *right_out
) {
    slime_replay_run_obj *a = ra.p;
    slime_replay_run_obj *b = rb.p;
    if (!a || !b || a->ckpts_len == 0u || b->ckpts_len == 0u) return false;
    uint32_t common = a->ticks < b->ticks ? a->ticks : b->ticks;
    uint8_t *ca = slime_replay_copy_buf(a->ckpts[0].state, a->world_size, a->world_visit);
    uint8_t *cb = slime_replay_copy_buf(b->ckpts[0].state, b->world_size, b->world_visit);
    uint8_t *oa = (uint8_t *)slime_xmalloc(obs_size ? obs_size : 1u);
    uint8_t *ob = (uint8_t *)slime_xmalloc(obs_size ? obs_size : 1u);
    *found_out = false;
    obs(env, ca, oa); obs(env, cb, ob);
    bool same = obs_eq ? obs_eq(oa, ob) : (memcmp(oa, ob, obs_size) == 0);
    if (!same) {
        *found_out = true; *tick_out = 0u;
        memcpy(left_out, oa, obs_size); memcpy(right_out, ob, obs_size);
        free(oa); free(ob);
        slime_replay_free_buf(ca, a->world_visit); slime_replay_free_buf(cb, b->world_visit);
        return true;
    }
    slime_replay_free_buf(oa, obs_visit); slime_replay_free_buf(ob, obs_visit);
    oa = (uint8_t *)slime_xmalloc(obs_size ? obs_size : 1u);
    ob = (uint8_t *)slime_xmalloc(obs_size ? obs_size : 1u);
    for (uint32_t t = 0; t < common; ++t) {
        slime_replay_seg sa = slime_replay_run_seg_for(a, t);
        slime_replay_seg sb = slime_replay_run_seg_for(b, t);
        sa.step_fn(ca, a->tape->data + (size_t)t * a->tape->elem_size, sa.params);
        sb.step_fn(cb, b->tape->data + (size_t)t * b->tape->elem_size, sb.params);
        obs(env, ca, oa); obs(env, cb, ob);
        same = obs_eq ? obs_eq(oa, ob) : (memcmp(oa, ob, obs_size) == 0);
        if (!same) {
            *found_out = true; *tick_out = t + 1u;
            memcpy(left_out, oa, obs_size); memcpy(right_out, ob, obs_size);
            free(oa); free(ob);
            slime_replay_free_buf(ca, a->world_visit); slime_replay_free_buf(cb, b->world_visit);
            return true;
        }
        slime_replay_free_buf(oa, obs_visit); slime_replay_free_buf(ob, obs_visit);
        oa = (uint8_t *)slime_xmalloc(obs_size ? obs_size : 1u);
        ob = (uint8_t *)slime_xmalloc(obs_size ? obs_size : 1u);
    }
    free(oa); free(ob);
    slime_replay_free_buf(ca, a->world_visit); slime_replay_free_buf(cb, b->world_visit);
    return true;
}

// Z03-IDE Stdio seam (mirrors runtime/slime-rt-io/slime_cap_process.c)
static slime_res_bytes slime_stdio_read_bytes(size_t limit) {
    slime_res_bytes r;
    r.tag = 1; r.ok.ptr = NULL; r.ok.len = 0; r.ok.cap = 0; r.err = 8;
    if (limit > 1048576u) { r.err = 14; return r; }
    if (limit == 0u) { r.tag = 0; r.err = 0; return r; }
    uint8_t *buf = (uint8_t *)malloc(limit);
    if (!buf) { r.err = 14; return r; }
    ssize_t n;
    do {
        n = read(STDIN_FILENO, buf, limit);
    } while (n < 0 && errno == EINTR);
    if (n <= 0) {
        free(buf);
        if (n == 0) { r.tag = 0; r.err = 0; }
        return r;
    }
    r.tag = 0; r.ok.ptr = buf; r.ok.len = (size_t)n; r.ok.cap = limit; r.err = 0;
    return r;
}
static slime_res_unit slime_stdio_write_bytes(slime_bytes_slice data) {
    slime_res_unit r = { 0, 0 };
    if (data.len == 0u) return r;
    if (fwrite(data.ptr, 1u, data.len, stdout) != data.len) {
        r.tag = 1; r.err = 8;
    }
    return r;
}
static slime_res_unit slime_stdio_flush(void) {
    slime_res_unit r = { 0, 0 };
    if (fflush(stdout) != 0) { r.tag = 1; r.err = 8; }
    return r;
}

/* Lazy thread-safe @once const helpers (exit code 5 = SLIME_TRAP_PANIC on cycle). */
#if defined(_WIN32)
#include <windows.h>
static inline void slime_once_yield(void) { Sleep(0); }
#else
#include <sched.h>
static inline void slime_once_yield(void) { sched_yield(); }
#endif
static inline uint64_t slime_once_self_tid(void) {
    static _Atomic uint64_t next_tid = 1u;
    static _Thread_local uint64_t my_tid = 0u;
    if (my_tid == 0u) my_tid = atomic_fetch_add_explicit(&next_tid, 1u, memory_order_relaxed);
    return my_tid;
}
static inline bool slime_once_begin(_Atomic uint8_t *state, _Atomic uint64_t *owner_tid) {
    uint64_t me = slime_once_self_tid();
    for (;;) {
        uint8_t s = atomic_load_explicit(state, memory_order_acquire);
        if (s == 2u) return false;
        uint8_t expected = 0u;
        if (s == 0u && atomic_compare_exchange_strong_explicit(
                state, &expected, 1u, memory_order_acq_rel, memory_order_acquire)) {
            atomic_store_explicit(owner_tid, me, memory_order_release);
            return true;
        }
        if (s == 1u && atomic_load_explicit(owner_tid, memory_order_acquire) == me) {
            fprintf(stderr, "slime trap: cyclic @once const initialization\n");
            exit(5);
        }
        slime_once_yield();
    }
}
static inline void slime_once_commit(_Atomic uint8_t *state, _Atomic uint64_t *owner_tid) {
    atomic_store_explicit(owner_tid, 0u, memory_order_release);
    atomic_store_explicit(state, 2u, memory_order_release);
}
static inline void slime_once_abort(_Atomic uint8_t *state, _Atomic uint64_t *owner_tid) {
    atomic_store_explicit(owner_tid, 0u, memory_order_release);
    atomic_store_explicit(state, 0u, memory_order_release);
}
