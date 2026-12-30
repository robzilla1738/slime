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

static uint32_t g_frame_depth = 0;
static uint32_t g_frame_funcs[SLIME_MAX_FRAMES];
static uint32_t g_frame_sites[SLIME_MAX_FRAMES];
static uint32_t g_last_site_id = SLIME_TRAP_SITE_NONE;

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
    if (v != v) {
        snprintf(buf, cap, "NaN");
        return;
    }
    if (v > 1e308 && v == v * 2.0) {
        snprintf(buf, cap, "inf");
        return;
    }
    if (v < -1e308 && v == v * 2.0) {
        snprintf(buf, cap, "-inf");
        return;
    }
    if (v == 0.0) {
        snprintf(buf, cap, "0");
        return;
    }
    double av = v < 0.0 ? -v : v;
    if (av < 1e15 && (double)(int64_t)v == v) {
        snprintf(buf, cap, "%lld", (long long)(int64_t)v);
        return;
    }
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
    } else if (strcmp(kind, "bounds") == 0) {
        snprintf(out, cap, "index %llu >= len %llu", (unsigned long long)v0, (unsigned long long)v1);
    } else if (strcmp(kind, "slice_range") == 0) {
        snprintf(out, cap, "range start %llu > end %llu", (unsigned long long)v0, (unsigned long long)v1);
    } else if (strcmp(kind, "add_i32") == 0) {
        snprintf(out, cap, "%d + %d overflowed i32", (int32_t)(uint32_t)v0, (int32_t)(uint32_t)v1);
    } else if (strcmp(kind, "add_i64") == 0) {
        snprintf(out, cap, "%lld + %lld overflowed i64", (long long)(int64_t)v0, (long long)(int64_t)v1);
    } else if (strcmp(kind, "add_u32") == 0) {
        snprintf(out, cap, "%u + %u overflowed u32", (uint32_t)v0, (uint32_t)v1);
    } else if (strcmp(kind, "add_u64") == 0) {
        snprintf(out, cap, "%llu + %llu overflowed u64", (unsigned long long)v0, (unsigned long long)v1);
    } else if (strcmp(kind, "sub_i32") == 0) {
        snprintf(out, cap, "%d - %d overflowed i32", (int32_t)(uint32_t)v0, (int32_t)(uint32_t)v1);
    } else if (strcmp(kind, "sub_i64") == 0) {
        snprintf(out, cap, "%lld - %lld overflowed i64", (long long)(int64_t)v0, (long long)(int64_t)v1);
    } else if (strcmp(kind, "sub_u32") == 0) {
        snprintf(out, cap, "%u - %u overflowed u32", (uint32_t)v0, (uint32_t)v1);
    } else if (strcmp(kind, "sub_u64") == 0) {
        snprintf(out, cap, "%llu - %llu overflowed u64", (unsigned long long)v0, (unsigned long long)v1);
    } else if (strcmp(kind, "mul_i32") == 0) {
        snprintf(out, cap, "%d * %d overflowed i32", (int32_t)(uint32_t)v0, (int32_t)(uint32_t)v1);
    } else if (strcmp(kind, "mul_i64") == 0) {
        snprintf(out, cap, "%lld * %lld overflowed i64", (long long)(int64_t)v0, (long long)(int64_t)v1);
    } else if (strcmp(kind, "mul_u32") == 0) {
        snprintf(out, cap, "%u * %u overflowed u32", (uint32_t)v0, (uint32_t)v1);
    } else if (strcmp(kind, "mul_u64") == 0) {
        snprintf(out, cap, "%llu * %llu overflowed u64", (unsigned long long)v0, (unsigned long long)v1);
    } else if (strcmp(kind, "div0_i32") == 0) {
        snprintf(out, cap, "%d / 0", (int32_t)(uint32_t)v0);
    } else if (strcmp(kind, "div0_i64") == 0) {
        snprintf(out, cap, "%lld / 0", (long long)(int64_t)v0);
    } else if (strcmp(kind, "div0_u32") == 0) {
        snprintf(out, cap, "%u / 0", (uint32_t)v0);
    } else if (strcmp(kind, "div0_u64") == 0) {
        snprintf(out, cap, "%llu / 0", (unsigned long long)v0);
    } else if (strcmp(kind, "div_ovf_i32") == 0) {
        snprintf(out, cap, "%d / %d overflowed i32", (int32_t)(uint32_t)v0, (int32_t)(uint32_t)v1);
    } else if (strcmp(kind, "div_ovf_i64") == 0) {
        snprintf(out, cap, "%lld / %lld overflowed i64", (long long)(int64_t)v0, (long long)(int64_t)v1);
    } else if (strcmp(kind, "rem0_i32") == 0) {
        snprintf(out, cap, "%d %% 0", (int32_t)(uint32_t)v0);
    } else if (strcmp(kind, "rem0_i64") == 0) {
        snprintf(out, cap, "%lld %% 0", (long long)(int64_t)v0);
    } else if (strcmp(kind, "rem0_u32") == 0) {
        snprintf(out, cap, "%u %% 0", (uint32_t)v0);
    } else if (strcmp(kind, "rem0_u64") == 0) {
        snprintf(out, cap, "%llu %% 0", (unsigned long long)v0);
    } else if (strcmp(kind, "rem_ovf_i32") == 0) {
        snprintf(out, cap, "%d %% %d overflowed i32", (int32_t)(uint32_t)v0, (int32_t)(uint32_t)v1);
    } else if (strcmp(kind, "rem_ovf_i64") == 0) {
        snprintf(out, cap, "%lld %% %lld overflowed i64", (long long)(int64_t)v0, (long long)(int64_t)v1);
    } else if (strcmp(kind, "shl_ovf") == 0) {
        snprintf(out, cap, "shift left amount %llu >= bit width %llu", (unsigned long long)v0, (unsigned long long)v1);
    } else if (strcmp(kind, "shr_ovf") == 0) {
        snprintf(out, cap, "shift right amount %llu >= bit width %llu", (unsigned long long)v0, (unsigned long long)v1);
    } else if (strcmp(kind, "neg_ovf_i32") == 0) {
        snprintf(out, cap, "-(%d) overflowed i32", (int32_t)(uint32_t)v0);
    } else if (strcmp(kind, "neg_ovf_i64") == 0) {
        snprintf(out, cap, "-(%lld) overflowed i64", (long long)(int64_t)v0);
    } else if (strcmp(kind, "cast_i64") == 0) {
        snprintf(out, cap, "cast operand %lld out of range", (long long)(int64_t)v0);
    } else if (strcmp(kind, "cast_u64") == 0) {
        snprintf(out, cap, "cast operand %llu out of range", (unsigned long long)v0);
    } else if (strcmp(kind, "cast_f32") == 0 || strcmp(kind, "refine_f32") == 0) {
        uint32_t bits = (uint32_t)v0;
        float fv = 0.0f;
        memcpy(&fv, &bits, sizeof(fv));
        char fb[SLIME_FLOAT_TEXT_CAP];
        format_float_operand((double)fv, fb, sizeof(fb));
        if (kind[0] == 'c') snprintf(out, cap, "cast operand %s out of range", fb);
        else snprintf(out, cap, "refinement failed for value %s", fb);
    } else if (strcmp(kind, "cast_f64") == 0 || strcmp(kind, "refine_f64") == 0) {
        double dv = 0.0;
        memcpy(&dv, &v0, sizeof(dv));
        char fb[SLIME_FLOAT_TEXT_CAP];
        format_float_operand(dv, fb, sizeof(fb));
        if (kind[0] == 'c') snprintf(out, cap, "cast operand %s out of range", fb);
        else snprintf(out, cap, "refinement failed for value %s", fb);
    } else if (strcmp(kind, "generation") == 0) {
        uint32_t tid = (uint32_t)(v0 >> 32), slot = (uint32_t)v0;
        uint32_t exp = (uint32_t)(v1 >> 32), got = (uint32_t)v1;
        snprintf(out, cap, "stale handle (table %u, slot %u, got gen %u, expected gen %u)", tid, slot, got, exp);
    } else if (strcmp(kind, "wrong_table") == 0) {
        snprintf(out, cap, "handle belongs to table %llu, expected table %llu", (unsigned long long)v1, (unsigned long long)v0);
    } else if (strcmp(kind, "gen_exhausted") == 0) {
        uint32_t tid = (uint32_t)(v0 >> 32), slot = (uint32_t)v0;
        snprintf(out, cap, "generation exhausted (table %u, slot %u, gen %llu)", tid, slot, (unsigned long long)v1);
    } else if (strcmp(kind, "aliased_pair") == 0) {
        snprintf(out, cap, "aliased mutable pair (table %llu, slot %llu)", (unsigned long long)v0, (unsigned long long)v1);
    } else if (strcmp(kind, "enum_tag") == 0) {
        snprintf(out, cap, "invalid enum tag %llu (expected %llu)", (unsigned long long)v0, (unsigned long long)v1);
    } else if (strcmp(kind, "enum_tag_lt") == 0) {
        snprintf(out, cap, "invalid enum tag %llu (expected < %llu)", (unsigned long long)v0, (unsigned long long)v1);
    } else if (strcmp(kind, "alignment") == 0) {
        snprintf(out, cap, "address 0x%llx is not %llu-byte aligned", (unsigned long long)v0, (unsigned long long)v1);
    } else if (strcmp(kind, "refine_i64") == 0) {
        snprintf(out, cap, "refinement failed for value %lld", (long long)(int64_t)v0);
    } else if (strcmp(kind, "refine_u64") == 0) {
        snprintf(out, cap, "refinement failed for value %llu", (unsigned long long)v0);
    } else if (strcmp(kind, "oom") == 0) {
        snprintf(out, cap, "out of memory requesting %llu bytes", (unsigned long long)v0);
    } else if (strcmp(kind, "task_failure") == 0) {
        /* Long names follow TrapCode::as_str in slime-mir. */
        static const char *const names[] = {
            NULL, "IntegerOverflow", "DivideByZero", "OutOfBounds",
            "StaleHandle", "Panic", "AssertFailed", "OutOfMemory", "Unreachable",
            "AliasedPairMut", "Alignment", "WrongTable", "GenerationExhausted",
            "InvalidEnumTag", "MissingCapability", "InvalidRefinement",
            "AllocationInNoAlloc", "WorldConstraint"
        };
        if (v0 > 0 && v0 < sizeof names / sizeof names[0]) {
            snprintf(out, cap, "panic after child task trapped with %s (%llu)",
                     names[v0], (unsigned long long)v0);
        } else {
            snprintf(out, cap, "panic after child task returned status %llu", (unsigned long long)v0);
        }
    } else if (strcmp(kind, "call_depth") == 0) {
        snprintf(out, cap, "call depth %llu exceeded limit %llu", (unsigned long long)v0, (unsigned long long)v1);
    } else {
        snprintf(out, cap, "%s", default_trap_message(code));
    }
}
#endif

