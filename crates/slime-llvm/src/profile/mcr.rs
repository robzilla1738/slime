//! Native link-time wiring between `slime-rt-tasks` (`slime_task_pool_set_mcr`)
//! and `slime-rt-record` (`slime_mcr_{init,record,encode_raw,destroy}`).
//!
//! Only activated when `record_enabled && uses_tasks` at native link time;
//! ordinary and default `--release` builds emit zero extra IR, C code, or symbols.

use std::borrow::Cow;

use super::CodegenError;

const DEFAULT_POOL_FN: &str = "define internal ptr @__slime_default_pool() nounwind #0 {";
const DESTROY_POOL_FN: &str = "define internal void @__slime_destroy_default_pool() nounwind #0 {";
const CREATE_CALL: &str = "%np = call ptr @slime_task_pool_create_default()";
const DISCARD_CALL: &str = "call void @slime_task_pool_destroy(ptr %np)";
const DESTROY_CALL: &str = "call void @slime_task_pool_destroy(ptr %pool)";
const MCR_DECLS: &str = "\
declare ptr @__slime_mcr_pool_create()\n\
declare void @__slime_mcr_pool_discard(ptr)\n\
declare void @__slime_mcr_pool_destroy(ptr)\n\n";

fn replace_in_fn_body(
    ir: &str,
    header: &str,
    old: &str,
    new: &str,
) -> Result<String, CodegenError> {
    let start = ir
        .find(header)
        .ok_or_else(|| CodegenError::new("cannot instrument an unrecognized native Slime default task pool"))?;
    let rest = &ir[start..];
    let rel_end = rest
        .find("\n}\n")
        .ok_or_else(|| CodegenError::new("cannot instrument an unrecognized native Slime default task pool"))?;
    let body_end = start + rel_end + 3;
    let body = &ir[start..body_end];
    if body.matches(old).count() != 1 {
        return Err(CodegenError::new(
            "cannot instrument an unrecognized native Slime default task pool",
        ));
    }
    let replaced = body.replacen(old, new, 1);
    let mut out = String::with_capacity(ir.len() + new.len());
    out.push_str(&ir[..start]);
    out.push_str(&replaced);
    out.push_str(&ir[body_end..]);
    Ok(out)
}

/// Rewrites `conc.rs`'s emitted default task pool lifecycle to attach and flush
/// the C11 per-core `SLMMCRR1` recorder when `SLIME_MCR_OUT` is configured.
///
/// Hand-written IR without `@__slime_default_pool` / `@__slime_destroy_default_pool`
/// is returned untouched with `false`. Partially matching or unrecognized pool
/// definitions fail closed.
pub(crate) fn instrument_default_pool(ir: &str) -> Result<(Cow<'_, str>, bool), CodegenError> {
    let has_create = ir.contains(DEFAULT_POOL_FN);
    let has_destroy = ir.contains(DESTROY_POOL_FN);
    if !has_create && !has_destroy {
        return Ok((Cow::Borrowed(ir), false));
    }
    if !has_create || !has_destroy {
        return Err(CodegenError::new(
            "cannot instrument an unrecognized native Slime default task pool",
        ));
    }
    let step1 = replace_in_fn_body(
        ir,
        DESTROY_POOL_FN,
        DESTROY_CALL,
        "call void @__slime_mcr_pool_destroy(ptr %pool)",
    )?;
    let step2 = replace_in_fn_body(
        &step1,
        DEFAULT_POOL_FN,
        CREATE_CALL,
        "%np = call ptr @__slime_mcr_pool_create()",
    )?;
    let step3 = replace_in_fn_body(
        &step2,
        DEFAULT_POOL_FN,
        DISCARD_CALL,
        "call void @__slime_mcr_pool_discard(ptr %np)",
    )?;
    let decl_pos = step3
        .find(DESTROY_POOL_FN)
        .ok_or_else(|| CodegenError::new("cannot instrument an unrecognized native Slime default task pool"))?;
    let mut out = String::with_capacity(step3.len() + MCR_DECLS.len());
    out.push_str(&step3[..decl_pos]);
    out.push_str(MCR_DECLS);
    out.push_str(&step3[decl_pos..]);
    Ok((Cow::Owned(out), true))
}

/// Standalone ISO C11 unit wrapping `slime_record.h` so `SLIME_EV_*` enum names
/// never collide with `slime_tasks.h` in the same translation unit.
pub(crate) fn mcr_record_shim_c() -> &'static str {
    r#"#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#include "slime_record.h"

size_t __slime_mcr_max_cores(void) {
    return (size_t)SLIME_MCR_MAX_CORES;
}

size_t __slime_mcr_max_cap(void) {
    size_t limit = (size_t)UINT32_MAX;
    size_t mem_limit = SIZE_MAX / sizeof(slime_mcr_record_t);
    return mem_limit < limit ? mem_limit : limit;
}

void *__slime_mcr_new(uint32_t core_count, size_t cap_per_core) {
    slime_mcr_t *m = (slime_mcr_t *)calloc(1u, sizeof(slime_mcr_t));
    if (!m || slime_mcr_init(m, core_count, cap_per_core) != 1) {
        free(m);
        return NULL;
    }
    return m;
}

void __slime_mcr_record_fields(
    void *m, uint32_t core_id, uint64_t resource_seq, uint32_t task_id,
    uint32_t resource_id, uint8_t kind, uint8_t outcome_tag, uint64_t outcome_data,
    uint64_t msg_id, uint64_t value, int has_dep, uint32_t dep_core, uint64_t dep_seq,
    uint32_t trusted_sym_id, uint64_t *out_core_seq) {
    slime_mcr_record(
        (slime_mcr_t *)m, core_id, resource_seq, task_id, resource_id, kind,
        outcome_tag, outcome_data, msg_id, value, has_dep, dep_core, dep_seq,
        trusted_sym_id & 0xffffu, out_core_seq);
}

int __slime_mcr_encode(const void *m, uint8_t **out_buf, size_t *out_len) {
    return slime_mcr_encode_raw((const slime_mcr_t *)m, out_buf, out_len);
}

void __slime_mcr_free(void *m) {
    if (!m) return;
    slime_mcr_destroy((slime_mcr_t *)m);
    free(m);
}
"#
}

/// Standalone ISO C11 unit wiring `slime_tasks.h` default pools to `mcr_record_shim_c()`.
pub(crate) fn mcr_bridge_c() -> &'static str {
    r#"#ifndef _WIN32
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#endif
#ifndef _POSIX_C_SOURCE
#define _POSIX_C_SOURCE 200809L
#endif
#include <pthread.h>
#include <unistd.h>
#ifdef __linux__
#include <sched.h>
#endif
#else
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#endif

#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "slime_tasks.h"

extern size_t __slime_mcr_max_cores(void);
extern size_t __slime_mcr_max_cap(void);
extern void *__slime_mcr_new(uint32_t core_count, size_t cap_per_core);
extern void __slime_mcr_record_fields(
    void *m, uint32_t core_id, uint64_t resource_seq, uint32_t task_id,
    uint32_t resource_id, uint8_t kind, uint8_t outcome_tag, uint64_t outcome_data,
    uint64_t msg_id, uint64_t value, int has_dep, uint32_t dep_core, uint64_t dep_seq,
    uint32_t trusted_sym_id, uint64_t *out_core_seq);
extern int __slime_mcr_encode(const void *m, uint8_t **out_buf, size_t *out_len);
extern void __slime_mcr_free(void *m);

#define SLIME_MCR_DEFAULT_CAP 65536u
#define SLIME_MCR_MAX_TRUSTED_SYMS 65535u

typedef struct slime_mcr_node_t {
    slime_task_pool_t *pool;
    void *mcr;
    char *out_path;
    struct slime_mcr_node_t *next;
} slime_mcr_node_t;

static slime_mcr_node_t *s_mcr_nodes = NULL;
static char **s_mcr_syms = NULL;
static size_t s_mcr_sym_count = 0u;
static size_t s_mcr_sym_cap = 0u;
static _Atomic uint64_t s_mcr_trusted_rseq = 1u;
static _Atomic uint64_t s_mcr_tmp_seq = 0u;
static _Atomic int s_mcr_trap_flushed = 0;

#ifdef _WIN32
static INIT_ONCE s_mcr_once = INIT_ONCE_STATIC_INIT;
static CRITICAL_SECTION s_mcr_mu;
static BOOL CALLBACK slime_mcr_mu_init(PINIT_ONCE once, PVOID param, PVOID *ctx) {
    (void)once; (void)param; (void)ctx;
    InitializeCriticalSection(&s_mcr_mu);
    return TRUE;
}
static void slime_mcr_lock(void) {
    InitOnceExecuteOnce(&s_mcr_once, slime_mcr_mu_init, NULL, NULL);
    EnterCriticalSection(&s_mcr_mu);
}
static void slime_mcr_unlock(void) { LeaveCriticalSection(&s_mcr_mu); }
#else
static pthread_mutex_t s_mcr_mu = PTHREAD_MUTEX_INITIALIZER;
static void slime_mcr_lock(void) { pthread_mutex_lock(&s_mcr_mu); }
static void slime_mcr_unlock(void) { pthread_mutex_unlock(&s_mcr_mu); }
#endif

static size_t slime_mcr_hw_threads(void) {
#ifdef _WIN32
    SYSTEM_INFO si;
    GetSystemInfo(&si);
    return si.dwNumberOfProcessors > 0 ? (size_t)si.dwNumberOfProcessors : 1u;
#else
    long count = 0;
#ifdef __linux__
    cpu_set_t set;
    CPU_ZERO(&set);
    if (sched_getaffinity(0, sizeof(set), &set) == 0) count = CPU_COUNT(&set);
#endif
    if (count <= 0) count = sysconf(_SC_NPROCESSORS_ONLN);
    return count > 0 ? (size_t)count : 1u;
#endif
}

static size_t slime_mcr_worker_count(void) {
    size_t detected = slime_mcr_hw_threads();
    const char *raw = getenv("SLIME_TASK_WORKERS");
    size_t workers = detected;
    if (raw && raw[0]) {
        size_t value = 0u;
        int ok = 1;
        for (const char *p = raw; *p; p++) {
            if (*p < '0' || *p > '9') { ok = 0; break; }
            value = value * 10u + (size_t)(*p - '0');
            if (value > 4096u) { ok = 0; break; }
        }
        if (ok && value > 0u) workers = value;
    }
    size_t max_cores = __slime_mcr_max_cores();
    if (workers == 0u) workers = 1u;
    if (max_cores > 1u && workers >= max_cores) workers = max_cores - 1u;
    return workers;
}

static int slime_mcr_parse_cap(size_t *out_cap) {
    const char *raw = getenv("SLIME_MCR_CAP");
    if (!raw) {
        *out_cap = (size_t)SLIME_MCR_DEFAULT_CAP;
        return 1;
    }
    if (!raw[0]) return 0;
    size_t limit = __slime_mcr_max_cap();
    size_t value = 0u;
    for (const char *p = raw; *p; p++) {
        if (*p < '0' || *p > '9') return 0;
        size_t d = (size_t)(*p - '0');
        if (value > (limit - d) / 10u) return 0;
        value = value * 10u + d;
    }
    if (value == 0u) return 0;
    *out_cap = value;
    return 1;
}

static void slime_mcr_write_file(const char *path, const uint8_t *buf, size_t len);

static void slime_mcr_sink(const slime_mcr_event_t *ev, uint64_t *out_core_seq, void *ctx) {
    /* Runtime primitives from `slime_tasks.h` use trusted_sym_id = 0; external/trusted
     * call sites pass 1..=65535 through `__slime_mcr_record_trusted`. */
    __slime_mcr_record_fields(
        ctx, ev->core_id, ev->resource_seq, ev->task_id, ev->resource_id,
        ev->kind, ev->outcome_tag, ev->outcome_data, ev->msg_id, ev->value,
        ev->has_dep, ev->dep_core, ev->dep_seq, 0u, out_core_seq);
}

static void slime_mcr_write_syms_if_any(const char *base_path) {
    if (!base_path || !base_path[0]) return;
    slime_mcr_lock();
    size_t count = s_mcr_sym_count;
    if (count == 0u) {
        slime_mcr_unlock();
        return;
    }
    size_t total = 0u;
    for (size_t i = 0u; i < count; i++) {
        total += strlen(s_mcr_syms[i]) + 1u;
    }
    char *buf = (char *)malloc(total);
    if (!buf) {
        slime_mcr_unlock();
        fprintf(stderr, "slime: mcr out of memory writing %s.syms\n", base_path);
        return;
    }
    size_t pos = 0u;
    for (size_t i = 0u; i < count; i++) {
        size_t slen = strlen(s_mcr_syms[i]);
        memcpy(buf + pos, s_mcr_syms[i], slen);
        pos += slen;
        buf[pos++] = '\n';
    }
    slime_mcr_unlock();
    size_t path_cap = strlen(base_path) + 6u;
    char *sym_path = (char *)malloc(path_cap);
    if (!sym_path) {
        free(buf);
        return;
    }
    snprintf(sym_path, path_cap, "%s.syms", base_path);
    slime_mcr_write_file(sym_path, (const uint8_t *)buf, pos);
    free(sym_path);
    free(buf);
}

uint32_t __slime_mcr_register_trusted_sym(const char *sym) {
    if (!sym || !sym[0]) return 0u;
    for (const char *p = sym; *p; p++) {
        if (*p == '\n' || *p == '\r') return 0u;
    }
    slime_mcr_lock();
    for (size_t i = 0u; i < s_mcr_sym_count; i++) {
        if (strcmp(s_mcr_syms[i], sym) == 0) {
            slime_mcr_unlock();
            return (uint32_t)(i + 1u);
        }
    }
    if (s_mcr_sym_count >= SLIME_MCR_MAX_TRUSTED_SYMS) {
        slime_mcr_unlock();
        return 0u;
    }
    if (s_mcr_sym_count == s_mcr_sym_cap) {
        size_t ncap = s_mcr_sym_cap == 0u ? 16u : s_mcr_sym_cap * 2u;
        if (ncap > SLIME_MCR_MAX_TRUSTED_SYMS) ncap = SLIME_MCR_MAX_TRUSTED_SYMS;
        char **grown = (char **)realloc(s_mcr_syms, ncap * sizeof(char *));
        if (!grown) {
            slime_mcr_unlock();
            return 0u;
        }
        s_mcr_syms = grown;
        s_mcr_sym_cap = ncap;
    }
    size_t slen = strlen(sym);
    char *copy = (char *)malloc(slen + 1u);
    if (!copy) {
        slime_mcr_unlock();
        return 0u;
    }
    memcpy(copy, sym, slen + 1u);
    s_mcr_syms[s_mcr_sym_count++] = copy;
    uint32_t id = (uint32_t)s_mcr_sym_count;
    slime_mcr_unlock();
    return id;
}

void __slime_mcr_record_trusted(
    uint32_t task_id, uint32_t resource_id, uint8_t kind, uint8_t outcome_tag,
    uint64_t outcome_data, uint64_t msg_id, uint64_t value, uint32_t trusted_sym_id) {
    if (trusted_sym_id == 0u || trusted_sym_id > SLIME_MCR_MAX_TRUSTED_SYMS) return;
    uint64_t rseq = atomic_fetch_add_explicit(&s_mcr_trusted_rseq, 1u, memory_order_relaxed);
    uint64_t core_seq = 0u;
    slime_mcr_lock();
    if (s_mcr_nodes && s_mcr_nodes->mcr) {
        __slime_mcr_record_fields(
            s_mcr_nodes->mcr, 0u, rseq, task_id, resource_id, kind, outcome_tag, outcome_data,
            msg_id, value, 0, 0u, 0u, trusted_sym_id, &core_seq);
    }
    slime_mcr_unlock();
}

static slime_mcr_node_t *slime_mcr_pop_node(slime_task_pool_t *pool) {
    slime_mcr_lock();
    slime_mcr_node_t **pp = &s_mcr_nodes;
    while (*pp) {
        if ((*pp)->pool == pool) {
            slime_mcr_node_t *found = *pp;
            *pp = found->next;
            found->next = NULL;
            slime_mcr_unlock();
            return found;
        }
        pp = &(*pp)->next;
    }
    slime_mcr_unlock();
    return NULL;
}

static void slime_mcr_free_node(slime_mcr_node_t *node) {
    if (!node) return;
    __slime_mcr_free(node->mcr);
    free(node->out_path);
    free(node);
}

static void slime_mcr_write_file(const char *path, const uint8_t *buf, size_t len) {
#ifdef _WIN32
    uint64_t seq = atomic_fetch_add_explicit(&s_mcr_tmp_seq, 1u, memory_order_relaxed);
    size_t tmp_cap = strlen(path) + 64u;
    char *tmp = (char *)malloc(tmp_cap);
    if (!tmp) {
        fprintf(stderr, "slime: mcr out of memory writing %s\n", path);
        return;
    }
    int n = snprintf(tmp, tmp_cap, "%s.tmp.%lu.%llu",
                     path, (unsigned long)GetCurrentProcessId(), (unsigned long long)seq);
    if (n < 0 || (size_t)n >= tmp_cap) {
        free(tmp);
        fprintf(stderr, "slime: mcr temp path overflow for %s\n", path);
        return;
    }
    FILE *fp = fopen(tmp, "wbx");
    if (!fp) {
        free(tmp);
        fprintf(stderr, "slime: mcr open failed for %s\n", path);
        return;
    }
    int ok = (fwrite(buf, 1u, len, fp) == len) && (fflush(fp) == 0) && !ferror(fp);
    if (fclose(fp) != 0) ok = 0;
    if (!ok || !MoveFileExA(tmp, path, MOVEFILE_REPLACE_EXISTING)) {
        remove(tmp);
        fprintf(stderr, "slime: mcr write failed for %s\n", path);
    }
    free(tmp);
#else
    uint64_t seq = atomic_fetch_add_explicit(&s_mcr_tmp_seq, 1u, memory_order_relaxed);
    size_t tmp_cap = strlen(path) + 64u;
    char *tmp = (char *)malloc(tmp_cap);
    if (!tmp) {
        fprintf(stderr, "slime: mcr out of memory writing %s\n", path);
        return;
    }
    int n = snprintf(tmp, tmp_cap, "%s.tmp.%ld.%llu",
                     path, (long)getpid(), (unsigned long long)seq);
    if (n < 0 || (size_t)n >= tmp_cap) {
        free(tmp);
        fprintf(stderr, "slime: mcr temp path overflow for %s\n", path);
        return;
    }
    FILE *fp = fopen(tmp, "wbx");
    if (!fp) {
        free(tmp);
        fprintf(stderr, "slime: mcr open failed for %s\n", path);
        return;
    }
    int ok = (fwrite(buf, 1u, len, fp) == len) && (fflush(fp) == 0) && !ferror(fp);
    if (fclose(fp) != 0) ok = 0;
    if (!ok || rename(tmp, path) != 0) {
        remove(tmp);
        fprintf(stderr, "slime: mcr write failed for %s\n", path);
    }
    free(tmp);
#endif
}

slime_task_pool_t *__slime_mcr_pool_create(void) {
    const char *out = getenv("SLIME_MCR_OUT");
    if (!out || !out[0]) return slime_task_pool_create_default();

    size_t cap = 0u;
    if (!slime_mcr_parse_cap(&cap)) {
        fputs("slime: mcr disabled, invalid SLIME_MCR_CAP\n", stderr);
        return slime_task_pool_create_default();
    }
    size_t out_len = strlen(out);
    char *out_copy = (char *)malloc(out_len + 1u);
    slime_mcr_node_t *node = (slime_mcr_node_t *)calloc(1u, sizeof(slime_mcr_node_t));
    if (!out_copy || !node) {
        free(out_copy);
        free(node);
        fputs("slime: mcr disabled, out of memory\n", stderr);
        return slime_task_pool_create_default();
    }
    memcpy(out_copy, out, out_len + 1u);
    node->out_path = out_copy;

    size_t workers = slime_mcr_worker_count();
    node->mcr = __slime_mcr_new((uint32_t)(workers + 1u), cap);
    if (!node->mcr) {
        slime_mcr_free_node(node);
        fputs("slime: mcr disabled, slime_mcr_init failed\n", stderr);
        return slime_task_pool_create_default();
    }
    slime_task_pool_t *pool = slime_task_pool_create(workers, NULL, NULL);
    if (!pool) {
        slime_mcr_free_node(node);
        return NULL;
    }
    if (!slime_task_pool_set_mcr(pool, slime_mcr_sink, node->mcr)) {
        slime_mcr_free_node(node);
        fputs("slime: mcr disabled, slime_task_pool_set_mcr failed\n", stderr);
        return pool;
    }
    node->pool = pool;
    slime_mcr_lock();
    node->next = s_mcr_nodes;
    s_mcr_nodes = node;
    slime_mcr_unlock();
    return pool;
}

void __slime_mcr_pool_discard(slime_task_pool_t *pool) {
    slime_mcr_node_t *node = slime_mcr_pop_node(pool);
    slime_task_pool_destroy(pool);
    slime_mcr_free_node(node);
}

void __slime_mcr_pool_destroy(slime_task_pool_t *pool) {
    slime_mcr_node_t *node = slime_mcr_pop_node(pool);
    slime_task_pool_destroy(pool);
    if (!node) return;
    uint8_t *raw = NULL;
    size_t raw_len = 0u;
    if (__slime_mcr_encode(node->mcr, &raw, &raw_len) == 1) {
        slime_mcr_write_file(node->out_path, raw, raw_len);
        free(raw);
        slime_mcr_write_syms_if_any(node->out_path);
    } else {
        fprintf(stderr, "slime: mcr encode failed for %s\n", node->out_path);
    }
    slime_mcr_free_node(node);
}

void __slime_mcr_flush_all(void) {
    if (atomic_exchange_explicit(&s_mcr_trap_flushed, 1, memory_order_acq_rel) != 0) return;
    slime_mcr_lock();
    slime_mcr_node_t *head = s_mcr_nodes;
    s_mcr_nodes = NULL;
    slime_mcr_unlock();
    while (head) {
        slime_mcr_node_t *next = head->next;
        slime_task_pool_destroy(head->pool);
        uint8_t *raw = NULL;
        size_t raw_len = 0u;
        if (__slime_mcr_encode(head->mcr, &raw, &raw_len) == 1) {
            slime_mcr_write_file(head->out_path, raw, raw_len);
            free(raw);
            slime_mcr_write_syms_if_any(head->out_path);
        } else {
            fprintf(stderr, "slime: mcr encode failed for %s\n", head->out_path);
        }
        /* Intentionally retain node storage during fatal trap exit in case
         * a worker thread is still winding down before _Exit terminates us. */
        head = next;
    }
}
"#
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::conc::emit_task_decls;
    use crate::emit::{CodegenOptions, Target};
    use slime_mir::{Function, MirIntrinsic, Module};

    fn task_module() -> Module {
        let mut m = Module::new("mcr_unit");
        let mut f = Function::new("lock_new", slime_mir::Type::U64, slime_mir::Span::synthetic());
        f.intrinsic = Some(MirIntrinsic::LockNew {
            elem_ty: slime_mir::Type::I64,
        });
        m.functions.push(f);
        m
    }

    #[test]
    fn preserves_ir_without_default_pool() {
        let ir = "declare ptr @slime_task_pool_create_default()\n";
        let (out, changed) = instrument_default_pool(ir).expect("leave untouched");
        assert!(!changed);
        assert_eq!(out, ir);
    }

    #[test]
    fn rewrites_emitted_default_pool_for_posix_and_msvc() {
        let m = task_module();
        for triple in ["arm64-apple-darwin", "x86_64-pc-windows-msvc"] {
            let mut ir = String::new();
            let opts = CodegenOptions {
                target: Target::Native,
                native_triple: triple.to_owned(),
                ..CodegenOptions::default()
            };
            emit_task_decls(&mut ir, &m, &opts);
            let (out, changed) = instrument_default_pool(&ir).expect("instrument");
            assert!(changed, "{triple}");
            assert!(out.contains("declare ptr @__slime_mcr_pool_create()"));
            assert!(out.contains("declare void @__slime_mcr_pool_discard(ptr)"));
            assert!(out.contains("declare void @__slime_mcr_pool_destroy(ptr)"));
            assert!(out.contains("%np = call ptr @__slime_mcr_pool_create()"));
            assert!(out.contains("call void @__slime_mcr_pool_discard(ptr %np)"));
            assert!(out.contains("call void @__slime_mcr_pool_destroy(ptr %pool)"));
            assert!(!out.contains("call ptr @slime_task_pool_create_default()"));
            assert!(!out.contains("call void @slime_task_pool_destroy("));
        }
    }

    #[test]
    fn rejects_partial_or_unrecognized_default_pool() {
        assert!(instrument_default_pool(DEFAULT_POOL_FN).is_err());
        let bad = format!("{DESTROY_POOL_FN}\n  ret void\n}}\n{DEFAULT_POOL_FN}\n  ret ptr null\n}}\n");
        assert!(instrument_default_pool(&bad).is_err());
    }
}
