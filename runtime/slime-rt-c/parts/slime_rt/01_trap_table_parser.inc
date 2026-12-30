#if defined(_WIN32) && !defined(_CRT_SECURE_NO_WARNINGS)
#define _CRT_SECURE_NO_WARNINGS 1
#endif
/*
 * Minimal freestanding C / native runtime implementation for Slime.
 * Compiles cleanly with `-Wall -Wextra -Werror -pedantic -std=c11` in both
 * hosted mode and `-DSLIME_FREESTANDING -ffreestanding` mode.
 */

#include "slime_rt.h"

#ifndef SLIME_FREESTANDING
#include <float.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#endif

static SlimeTrapFn g_trap_handler = 0;
static uint64_t g_alloc_count = 0;
static uint64_t g_live_bytes = 0;

#define SLIME_MAX_FRAMES 512u
#define SLIME_TRAP_SITE_NONE 0xffffffffu

#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L && !defined(SLIME_FREESTANDING)
#define SLIME_TLS _Thread_local
#else
#define SLIME_TLS
#endif
static SLIME_TLS uint32_t g_frame_depth = 0;
static SLIME_TLS uint32_t g_frame_funcs[SLIME_MAX_FRAMES];
static SLIME_TLS uint32_t g_frame_sites[SLIME_MAX_FRAMES];
static SLIME_TLS uint32_t g_last_site_id = SLIME_TRAP_SITE_NONE;

#ifndef SLIME_FREESTANDING
typedef struct SlimeFrameSave {
    uint32_t depth;
    uint32_t last_site_id;
    uint32_t funcs[SLIME_MAX_FRAMES];
    uint32_t sites[SLIME_MAX_FRAMES];
} SlimeFrameSave;

void slime_rt_swap_frame_tls(void **save_to, void **load_from) {
    if (!save_to && load_from && *load_from) { free(*load_from); *load_from = 0; return; }
    if (save_to) {
        if (g_frame_depth == 0 && g_last_site_id == SLIME_TRAP_SITE_NONE) {
            if (*save_to) { free(*save_to); *save_to = 0; }
        } else {
            SlimeFrameSave *s = (SlimeFrameSave *)*save_to;
            if (!s) s = (SlimeFrameSave *)malloc(sizeof(*s));
            if (s) {
                uint32_t n = g_frame_depth < SLIME_MAX_FRAMES ? g_frame_depth : SLIME_MAX_FRAMES;
                s->depth = g_frame_depth; s->last_site_id = g_last_site_id;
                if (n > 0) { memcpy(s->funcs, g_frame_funcs, n * sizeof(uint32_t)); memcpy(s->sites, g_frame_sites, n * sizeof(uint32_t)); }
                *save_to = s;
            }
        }
    }
    if (load_from && *load_from) {
        SlimeFrameSave *s = (SlimeFrameSave *)*load_from;
        uint32_t n = s->depth < SLIME_MAX_FRAMES ? s->depth : SLIME_MAX_FRAMES;
        g_frame_depth = s->depth; g_last_site_id = s->last_site_id;
        if (n > 0) { memcpy(g_frame_funcs, s->funcs, n * sizeof(uint32_t)); memcpy(g_frame_sites, s->sites, n * sizeof(uint32_t)); }
    } else {
        g_frame_depth = 0; g_last_site_id = SLIME_TRAP_SITE_NONE;
    }
}
#endif

#ifndef SLIME_FREESTANDING
static char *g_trap_json = 0;
static int   g_trap_json_owned = 0;

typedef struct SlimeFuncInfo {
    uint32_t id;
    char name[128];
    char file[256];
    uint32_t line;
    uint32_t col;
} SlimeFuncInfo;

typedef struct SlimeSiteInfo {
    uint32_t id;
    char file[256];
    uint32_t line;
    uint32_t col;
    char function[128];
    int32_t code;
    char expr[160];
    char operand_kind[32];
    char detail[256];
} SlimeSiteInfo;

static void json_skip_ws(const char **p) {
    while (**p == ' ' || **p == '\n' || **p == '\r' || **p == '\t') {
        (*p)++;
    }
}

static int json_parse_string(const char **p, char *out, size_t cap) {
    json_skip_ws(p);
    if (**p != '"') return 0;
    (*p)++;
    size_t len = 0;
    while (**p && **p != '"') {
        char ch = **p;
        (*p)++;
        if (ch == '\\') {
            char esc = **p;
            if (!esc) return 0;
            (*p)++;
            if (esc == 'n') ch = '\n';
            else if (esc == 'r') ch = '\r';
            else if (esc == 't') ch = '\t';
            else if (esc == 'b') ch = '\b';
            else if (esc == 'f') ch = '\f';
            else if (esc == 'u') {
                unsigned code = 0;
                for (int i = 0; i < 4; i++) {
                    char h = **p;
                    if (!h) return 0;
                    (*p)++;
                    code <<= 4;
                    if (h >= '0' && h <= '9') code |= (unsigned)(h - '0');
                    else if (h >= 'a' && h <= 'f') code |= (unsigned)(h - 'a' + 10);
                    else if (h >= 'A' && h <= 'F') code |= (unsigned)(h - 'A' + 10);
                    else return 0;
                }
                ch = (code < 0x80) ? (char)code : '?';
            } else {
                ch = esc;
            }
        }
        if (out && cap > 0 && len + 1 < cap) {
            out[len++] = ch;
        }
    }
    if (**p != '"') return 0;
    (*p)++;
    if (out && cap > 0) out[len] = '\0';
    return 1;
}

static int json_parse_u64(const char **p, uint64_t *out) {
    json_skip_ws(p);
    if (**p < '0' || **p > '9') return 0;
    uint64_t val = 0;
    while (**p >= '0' && **p <= '9') {
        val = val * 10 + (uint64_t)(**p - '0');
        (*p)++;
    }
    if (out) *out = val;
    return 1;
}

static int json_skip_value(const char **p) {
    json_skip_ws(p);
    if (**p == '"') return json_parse_string(p, 0, 0);
    if (**p == '{' || **p == '[') {
        char close = (**p == '{') ? '}' : ']';
        (*p)++;
        json_skip_ws(p);
        if (**p == close) { (*p)++; return 1; }
        for (;;) {
            if (close == '}') {
                if (!json_parse_string(p, 0, 0)) return 0;
                json_skip_ws(p);
                if (**p != ':') return 0;
                (*p)++;
            }
            if (!json_skip_value(p)) return 0;
            json_skip_ws(p);
            if (**p == ',') { (*p)++; continue; }
            if (**p == close) { (*p)++; return 1; }
            return 0;
        }
    }
    while (**p && **p != ',' && **p != '}' && **p != ']' && **p != ' ' && **p != '\n' && **p != '\r' && **p != '\t') {
        (*p)++;
    }
    return 1;
}

static int json_find_func(const char *json, uint32_t target_id, SlimeFuncInfo *out) {
    if (!json) return 0;
    const char *p = json;
    json_skip_ws(&p);
    if (*p != '{') return 0;
    p++;
    for (;;) {
        json_skip_ws(&p);
        if (*p == '}' || !*p) break;
        char key[32];
        if (!json_parse_string(&p, key, sizeof(key))) return 0;
        json_skip_ws(&p);
        if (*p != ':') return 0;
        p++;
        if (strcmp(key, "funcs") == 0) {
            json_skip_ws(&p);
            if (*p != '[') return 0;
            p++;
            for (;;) {
                json_skip_ws(&p);
                if (*p == ']' || !*p) break;
                if (*p != '{') return 0;
                p++;
                SlimeFuncInfo info;
                memset(&info, 0, sizeof(info));
                for (;;) {
                    json_skip_ws(&p);
                    if (*p == '}' || !*p) break;
                    char fkey[32];
                    if (!json_parse_string(&p, fkey, sizeof(fkey))) return 0;
                    json_skip_ws(&p);
                    if (*p != ':') return 0;
                    p++;
                    uint64_t num = 0;
                    if (strcmp(fkey, "id") == 0 && json_parse_u64(&p, &num)) info.id = (uint32_t)num;
                    else if (strcmp(fkey, "line") == 0 && json_parse_u64(&p, &num)) info.line = (uint32_t)num;
                    else if (strcmp(fkey, "col") == 0 && json_parse_u64(&p, &num)) info.col = (uint32_t)num;
                    else if (strcmp(fkey, "name") == 0) { if (!json_parse_string(&p, info.name, sizeof(info.name))) return 0; }
                    else if (strcmp(fkey, "file") == 0) { if (!json_parse_string(&p, info.file, sizeof(info.file))) return 0; }
                    else if (!json_skip_value(&p)) return 0;
                    json_skip_ws(&p);
                    if (*p == ',') { p++; continue; }
                }
                if (*p == '}') p++;
                if (info.id == target_id) { *out = info; return 1; }
                json_skip_ws(&p);
                if (*p == ',') { p++; continue; }
            }
            if (*p == ']') p++;
        } else if (!json_skip_value(&p)) {
            return 0;
        }
        json_skip_ws(&p);
        if (*p == ',') { p++; continue; }
    }
    return 0;
}

static int json_find_site(const char *json, uint32_t target_id, SlimeSiteInfo *out) {
    if (!json || target_id == SLIME_TRAP_SITE_NONE) return 0;
    const char *p = json;
    json_skip_ws(&p);
    if (*p != '{') return 0;
    p++;
    for (;;) {
        json_skip_ws(&p);
        if (*p == '}' || !*p) break;
        char key[32];
        if (!json_parse_string(&p, key, sizeof(key))) return 0;
        json_skip_ws(&p);
        if (*p != ':') return 0;
        p++;
        if (strcmp(key, "sites") == 0) {
            json_skip_ws(&p);
            if (*p != '[') return 0;
            p++;
            for (;;) {
                json_skip_ws(&p);
                if (*p == ']' || !*p) break;
                if (*p != '{') return 0;
                p++;
                SlimeSiteInfo info;
                memset(&info, 0, sizeof(info));
                for (;;) {
                    json_skip_ws(&p);
                    if (*p == '}' || !*p) break;
                    char skey[32];
                    if (!json_parse_string(&p, skey, sizeof(skey))) return 0;
                    json_skip_ws(&p);
                    if (*p != ':') return 0;
                    p++;
                    uint64_t num = 0;
                    if (strcmp(skey, "id") == 0 && json_parse_u64(&p, &num)) info.id = (uint32_t)num;
                    else if (strcmp(skey, "line") == 0 && json_parse_u64(&p, &num)) info.line = (uint32_t)num;
                    else if (strcmp(skey, "col") == 0 && json_parse_u64(&p, &num)) info.col = (uint32_t)num;
                    else if (strcmp(skey, "code") == 0 && json_parse_u64(&p, &num)) info.code = (int32_t)num;
                    else if (strcmp(skey, "file") == 0) { if (!json_parse_string(&p, info.file, sizeof(info.file))) return 0; }
                    else if (strcmp(skey, "function") == 0) { if (!json_parse_string(&p, info.function, sizeof(info.function))) return 0; }
                    else if (strcmp(skey, "expr") == 0) { if (!json_parse_string(&p, info.expr, sizeof(info.expr))) return 0; }
                    else if (strcmp(skey, "operand_kind") == 0) { if (!json_parse_string(&p, info.operand_kind, sizeof(info.operand_kind))) return 0; }
                    else if (strcmp(skey, "detail") == 0) { if (!json_parse_string(&p, info.detail, sizeof(info.detail))) return 0; }
                    else if (!json_skip_value(&p)) return 0;
                    json_skip_ws(&p);
                    if (*p == ',') { p++; continue; }
                }
                if (*p == '}') p++;
                if (info.id == target_id) { *out = info; return 1; }
                json_skip_ws(&p);
                if (*p == ',') { p++; continue; }
            }
            if (*p == ']') p++;
        } else if (!json_skip_value(&p)) {
            return 0;
        }
        json_skip_ws(&p);
        if (*p == ',') { p++; continue; }
    }
    return 0;
}

static const char *default_trap_message(int32_t code) {
    switch (code) {
        case SLIME_TRAP_OVERFLOW: return "integer overflow";
        case SLIME_TRAP_DIV_ZERO: return "division by zero";
        case SLIME_TRAP_BOUNDS: return "index out of bounds";
        case SLIME_TRAP_GENERATION: return "stale generational handle";
        case SLIME_TRAP_PANIC: return "panic";
        case SLIME_TRAP_ASSERT: return "assertion failed";
        case SLIME_TRAP_OOM: return "out of memory";
        case SLIME_TRAP_UNREACHABLE: return "entered unreachable code";
        case SLIME_TRAP_EXCLUSIVITY: return "aliased mutable pair access";
        case SLIME_TRAP_ALIGNMENT: return "unaligned memory access";
        case SLIME_TRAP_WRONG_TABLE: return "handle belongs to a different table";
        case SLIME_TRAP_GENERATION_EXHAUSTED: return "table slot generation exhausted";
        case SLIME_TRAP_INVALID_ENUM_TAG: return "invalid enum discriminant";
        case SLIME_TRAP_MISSING_CAPABILITY: return "missing capability handler";
        case SLIME_TRAP_INVALID_REFINEMENT: return "refinement predicate failed";
        case SLIME_TRAP_ALLOCATION_IN_NO_ALLOC: return "allocation in @no_alloc function";
        case SLIME_TRAP_WORLD_CONSTRAINT: return "world constraint violated";
        default: return "unknown trap";
    }
}

static const char *default_operand_kind(int32_t code) {
    switch (code) {
        case SLIME_TRAP_BOUNDS: return "bounds";
        case SLIME_TRAP_GENERATION: return "generation";
        case SLIME_TRAP_WRONG_TABLE: return "wrong_table";
        case SLIME_TRAP_GENERATION_EXHAUSTED: return "gen_exhausted";
        case SLIME_TRAP_EXCLUSIVITY: return "aliased_pair";
        case SLIME_TRAP_INVALID_ENUM_TAG: return "enum_tag";
        case SLIME_TRAP_ALIGNMENT: return "alignment";
        case SLIME_TRAP_OOM: return "oom";
        case SLIME_TRAP_DIV_ZERO: return "div0_i64";
        default: return "none";
    }
}

/* Sign, DBL_MAX_10_EXP + 1 integer digits, decimal point, six digits, NUL. */
#define SLIME_FLOAT_TEXT_CAP (DBL_MAX_10_EXP + 10)

static void format_float_operand(double v, char *buf, size_t cap) {
    if (v != v) { snprintf(buf, cap, "NaN"); return; }
    if (v > 1e308 && v == v * 2.0) { snprintf(buf, cap, "inf"); return; }
    if (v < -1e308 && v == v * 2.0) { snprintf(buf, cap, "-inf"); return; }
    if (v == 0.0) { snprintf(buf, cap, "0"); return; }
    double av = v < 0.0 ? -v : v;
    if (av < 1e15 && (double)(int64_t)v == v) { snprintf(buf, cap, "%lld", (long long)(int64_t)v); return; }
    snprintf(buf, cap, "%.6f", v);
    size_t n = strlen(buf);
    while (n > 0 && buf[n - 1] == '0') buf[--n] = '\0';
    if (n > 0 && buf[n - 1] == '.') buf[--n] = '\0';
}

static void format_trap_detail_c(
    const char *kind, uint64_t v0, uint64_t v1, int32_t code,
    const char *site_detail, char *out, size_t cap
) {
    if (!kind || strcmp(kind, "none") == 0) {
        snprintf(out, cap, "%s", (site_detail && site_detail[0]) ? site_detail : default_trap_message(code));
        return;
    }
    int32_t s32a = (int32_t)(uint32_t)v0, s32b = (int32_t)(uint32_t)v1;
    int64_t s64a = (int64_t)v0, s64b = (int64_t)v1;
    uint32_t u32a = (uint32_t)v0, u32b = (uint32_t)v1;
    unsigned long long u64a = (unsigned long long)v0, u64b = (unsigned long long)v1;
#define SLIME_FMT_IF(k, fmt, ...) if (strcmp(kind, (k)) == 0) { snprintf(out, cap, fmt, __VA_ARGS__); return; }
    SLIME_FMT_IF("bounds", "index %llu >= len %llu", u64a, u64b)
    SLIME_FMT_IF("slice_range", "range start %llu > end %llu", u64a, u64b)
    SLIME_FMT_IF("add_i32", "%d + %d overflowed i32", s32a, s32b)
    SLIME_FMT_IF("add_i64", "%lld + %lld overflowed i64", (long long)s64a, (long long)s64b)
    SLIME_FMT_IF("add_u32", "%u + %u overflowed u32", u32a, u32b)
    SLIME_FMT_IF("add_u64", "%llu + %llu overflowed u64", u64a, u64b)
    SLIME_FMT_IF("sub_i32", "%d - %d overflowed i32", s32a, s32b)
    SLIME_FMT_IF("sub_i64", "%lld - %lld overflowed i64", (long long)s64a, (long long)s64b)
    SLIME_FMT_IF("sub_u32", "%u - %u overflowed u32", u32a, u32b)
    SLIME_FMT_IF("sub_u64", "%llu - %llu overflowed u64", u64a, u64b)
    SLIME_FMT_IF("mul_i32", "%d * %d overflowed i32", s32a, s32b)
    SLIME_FMT_IF("mul_i64", "%lld * %lld overflowed i64", (long long)s64a, (long long)s64b)
    SLIME_FMT_IF("mul_u32", "%u * %u overflowed u32", u32a, u32b)
    SLIME_FMT_IF("mul_u64", "%llu * %llu overflowed u64", u64a, u64b)
    SLIME_FMT_IF("div0_i32", "%d / 0", s32a)
    SLIME_FMT_IF("div0_i64", "%lld / 0", (long long)s64a)
    SLIME_FMT_IF("div0_u32", "%u / 0", u32a)
    SLIME_FMT_IF("div0_u64", "%llu / 0", u64a)
    SLIME_FMT_IF("div_ovf_i32", "%d / %d overflowed i32", s32a, s32b)
    SLIME_FMT_IF("div_ovf_i64", "%lld / %lld overflowed i64", (long long)s64a, (long long)s64b)
    SLIME_FMT_IF("rem0_i32", "%d %% 0", s32a)
    SLIME_FMT_IF("rem0_i64", "%lld %% 0", (long long)s64a)
    SLIME_FMT_IF("rem0_u32", "%u %% 0", u32a)
    SLIME_FMT_IF("rem0_u64", "%llu %% 0", u64a)
    SLIME_FMT_IF("rem_ovf_i32", "%d %% %d overflowed i32", s32a, s32b)
    SLIME_FMT_IF("rem_ovf_i64", "%lld %% %lld overflowed i64", (long long)s64a, (long long)s64b)
    SLIME_FMT_IF("shl_ovf", "shift left amount %llu >= bit width %llu", u64a, u64b)
    SLIME_FMT_IF("shr_ovf", "shift right amount %llu >= bit width %llu", u64a, u64b)
    SLIME_FMT_IF("neg_ovf_i32", "-(%d) overflowed i32", s32a)
    SLIME_FMT_IF("neg_ovf_i64", "-(%lld) overflowed i64", (long long)s64a)
    SLIME_FMT_IF("cast_i64", "cast operand %lld out of range", (long long)s64a)
    SLIME_FMT_IF("cast_u64", "cast operand %llu out of range", u64a)
    SLIME_FMT_IF("wrong_table", "handle belongs to table %llu, expected table %llu", u64b, u64a)
    SLIME_FMT_IF("aliased_pair", "aliased mutable pair (table %llu, slot %llu)", u64a, u64b)
    SLIME_FMT_IF("enum_tag", "invalid enum tag %llu (expected %llu)", u64a, u64b)
    SLIME_FMT_IF("enum_tag_lt", "invalid enum tag %llu (expected < %llu)", u64a, u64b)
    SLIME_FMT_IF("alignment", "address 0x%llx is not %llu-byte aligned", u64a, u64b)
    SLIME_FMT_IF("refine_i64", "refinement failed for value %lld", (long long)s64a)
    SLIME_FMT_IF("refine_u64", "refinement failed for value %llu", u64a)
    SLIME_FMT_IF("oom", "out of memory requesting %llu bytes", u64a)
    SLIME_FMT_IF("call_depth", "call depth %llu exceeded limit %llu", u64a, u64b)
#undef SLIME_FMT_IF
    if (strcmp(kind, "cast_f32") == 0 || strcmp(kind, "refine_f32") == 0) {
        uint32_t bits = u32a;
        float fv = 0.0f;
        memcpy(&fv, &bits, sizeof(fv));
        char fb[SLIME_FLOAT_TEXT_CAP];
        format_float_operand((double)fv, fb, sizeof(fb));
        snprintf(out, cap, kind[0] == 'c' ? "cast operand %s out of range" : "refinement failed for value %s", fb);
    } else if (strcmp(kind, "cast_f64") == 0 || strcmp(kind, "refine_f64") == 0) {
        double dv = 0.0;
        memcpy(&dv, &v0, sizeof(dv));
        char fb[SLIME_FLOAT_TEXT_CAP];
        format_float_operand(dv, fb, sizeof(fb));
        snprintf(out, cap, kind[0] == 'c' ? "cast operand %s out of range" : "refinement failed for value %s", fb);
    } else if (strcmp(kind, "generation") == 0) {
        snprintf(out, cap, "stale handle (table %u, slot %u, got gen %u, expected gen %u)",
                 (uint32_t)(v0 >> 32), (uint32_t)v0, (uint32_t)v1, (uint32_t)(v1 >> 32));
    } else if (strcmp(kind, "gen_exhausted") == 0) {
        snprintf(out, cap, "generation exhausted (table %u, slot %u, gen %llu)",
                 (uint32_t)(v0 >> 32), (uint32_t)v0, u64b);
    } else if (strcmp(kind, "task_failure") == 0) {
        static const char *const names[] = {
            NULL, "IntegerOverflow", "DivideByZero", "OutOfBounds",
            "StaleHandle", "Panic", "AssertFailed", "OutOfMemory", "Unreachable",
            "AliasedPairMut", "Alignment", "WrongTable", "GenerationExhausted",
            "InvalidEnumTag", "MissingCapability", "InvalidRefinement",
            "AllocationInNoAlloc", "WorldConstraint"
        };
        if (v0 > 0 && v0 < sizeof names / sizeof names[0]) {
            snprintf(out, cap, "panic after child task trapped with %s (%llu)", names[v0], u64a);
        } else {
            snprintf(out, cap, "panic after child task returned status %llu", u64a);
        }
    } else {
        snprintf(out, cap, "%s", default_trap_message(code));
    }
}
#endif
