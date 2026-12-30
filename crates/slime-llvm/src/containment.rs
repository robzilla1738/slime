//! Native C task-trap containment shim and Wasm32/LLVM containment helpers.
//!
//! Emitted only for hosted native targets (never under `SLIME_FREESTANDING`,
//! leaving bare-metal hardware traps and halt loops untouched).
//!
//! - When `main` traps (no active landing frame):
//!   - `TrapMode::TrapCode`: calls `_Exit(100 + code)` (with stderr message if emitted).
//!   - `TrapMode::TrapSite`: delegates to `slime_trap_site`, printing the full
//!     source-line diagnostic and call stack before exiting with `code`.
//! - When a task running under `__slime_task_run_isolated` traps:
//!   - Captures `code`, `site_id`, `val0`, `val1`, exact `file`/`line`/`col`/`detail`,
//!     and `longjmp`s back to the task's landing frame without ending the process.
//!   - Unwinds registered cleanup callbacks in LIFO order, each inside a nested
//!     landing frame so a trap during cleanup is recorded without skipping the
//!     remaining destructors.
//!   - Releases every held lock in LIFO order, marking its poison header
//!     (`poison_code` at offset 16, `poison_meta` at offset 24) before invoking
//!     the lock's release callback so waiting tasks observe a typed poison error
//!     without deadlocking.

/// Generate the hosted C containment shim linked into native executables.
///
/// When `include_task_runtime` is false, emits only the minimal `main` trap
/// trampoline so non-task binaries (`hello`, `order_service`, etc.) pay zero
/// code-size growth. When `uses_trap_site` is true, integrates with `slime_rt.h`.
pub fn native_containment_shim_c(uses_trap_site: bool, include_task_runtime: bool) -> String {
    if !include_task_runtime {
        return if uses_trap_site {
            "#include <stdint.h>\n\
             #include \"slime_rt.h\"\n\
             void __slime_trap_site(int32_t code, uint32_t site_id, uint64_t v0, uint64_t v1) { slime_trap_site(code, site_id, v0, v1); }\n\
             void __slime_trap(int32_t code) { slime_trap_site(code, 0xffffffffu, 0, 0); }\n\
             void __slime_set_trap_site_id(uint32_t site_id) { slime_set_trap_site_id(site_id); }\n\
             uint32_t __slime_frame_push(uint32_t func_id) { return slime_frame_push(func_id); }\n\
             void __slime_frame_set_site(uint32_t depth, uint32_t site_id) { slime_frame_set_site(depth, site_id); }\n\
             void __slime_frame_restore(uint32_t depth) { slime_frame_restore(depth); }\n"
                .to_owned()
        } else {
            "#include <stdlib.h>\n\
             #include <stdint.h>\n\
             void __slime_trap(int32_t code) { _Exit(100 + code); }\n"
                .to_owned()
        };
    }
    let mut out = String::new();
    out.push_str(
        r#"#include <stdint.h>
#include <stddef.h>
#if !defined(SLIME_FREESTANDING)
#include <stdlib.h>
#include <string.h>
#include <setjmp.h>
#include <stdio.h>
"#,
    );
    if uses_trap_site {
        out.push_str("#include \"slime_rt.h\"\n");
    }
    out.push_str(
        r#"
#if defined(_MSC_VER)
#define SLIME_SHIM_TLS __declspec(thread)
#else
#define SLIME_SHIM_TLS _Thread_local
#endif

typedef void (*slime_cleanup_fn)(void *ctx);
typedef void (*slime_lock_release_fn)(void *lock_blk, uint64_t tid);
typedef void (*slime_task_entry_fn)(void *ctx);
typedef void (*slime_limit_restore_fn)(uint32_t saved_depth, uint64_t saved_stack);
typedef void (*slime_limit_save_fn)(uint32_t *out_depth, uint64_t *out_stack);

typedef struct SlimeCleanupNode {
    slime_cleanup_fn fn;
    void *ctx;
} SlimeCleanupNode;

typedef struct SlimeLockNode {
    void *lock_blk;
    uint64_t tid;
    slime_lock_release_fn release_fn;
} SlimeLockNode;

typedef struct SlimeTaskError {
    uint64_t task_id;
    int32_t trap_code;
    uint32_t site_id;
    uint64_t val0;
    uint64_t val1;
    uint32_t line;
    uint32_t col;
    uint32_t cleanup_ran;
    int32_t cleanup_trap_code;
    uint32_t cleanup_trap_line;
    uint32_t cleanup_remaining_ran;
    uint32_t poisoned_locks;
    char file[256];
    char detail[256];
} SlimeTaskError;

typedef struct SlimeTaskLanding {
    jmp_buf env;
    struct SlimeTaskLanding *prev;
    uint64_t task_id;
    volatile int in_cleanup;
    volatile int trapped;
    int32_t code;
    uint32_t site_id;
    uint64_t val0;
    uint64_t val1;
    uint32_t line;
    uint32_t col;
    char file[256];
    char detail[256];
    SlimeCleanupNode *cleanups;
    size_t cleanups_len;
    size_t cleanups_cap;
    SlimeLockNode *locks;
    size_t locks_len;
    size_t locks_cap;
    uint32_t saved_depth;
    uint64_t saved_stack;
    slime_limit_save_fn limit_save;
    slime_limit_restore_fn limit_restore;
} SlimeTaskLanding;

static SLIME_SHIM_TLS SlimeTaskLanding *g_slime_landing = NULL;

static void slime_copy_cstr(char *dst, size_t cap, const char *src) {
    if (!cap) return;
    if (!src) { dst[0] = '\0'; return; }
    size_t n = strlen(src);
    if (n >= cap) n = cap - 1;
    memcpy(dst, src, n);
    dst[n] = '\0';
}

/* Minimal JSON lookup used only inside contained trap paths to extract
 * file/line/col/detail from the active .traps.json text without mutating
 * slime_rt.c. */
static int slime_json_find_site_fields(
    const char *json,
    uint32_t target_id,
    char *out_file,
    size_t file_cap,
    uint32_t *out_line,
    uint32_t *out_col,
    char *out_detail,
    size_t detail_cap
) {
    if (!json) return 0;
    char needle[32];
    (void)snprintf(needle, sizeof(needle), "\"id\":%u,", (unsigned)target_id);
    const char *p = strstr(json, "\"sites\":[");
    if (!p) return 0;
    p = strstr(p, needle);
    if (!p) return 0;
    const char *end = strchr(p, '}');
    if (!end) return 0;
    const char *fp = strstr(p, "\"file\":\"");
    if (fp && fp < end) {
        fp += 8;
        size_t i = 0;
        while (fp < end && *fp != '"' && i + 1 < file_cap) out_file[i++] = *fp++;
        out_file[i] = '\0';
    }
    const char *lp = strstr(p, "\"line\":");
    if (lp && lp < end) *out_line = (uint32_t)strtoul(lp + 7, NULL, 10);
    const char *cp = strstr(p, "\"col\":");
    if (cp && cp < end) *out_col = (uint32_t)strtoul(cp + 6, NULL, 10);
    const char *dp = strstr(p, "\"detail\":\"");
    if (dp && dp < end) {
        dp += 10;
        size_t i = 0;
        while (dp < end && *dp != '"' && i + 1 < detail_cap) out_detail[i++] = *dp++;
        out_detail[i] = '\0';
    }
    return 1;
}

static SLIME_SHIM_TLS const char *g_slime_task_traps_json = NULL;

void __slime_task_set_traps_json(const char *json) {
    g_slime_task_traps_json = json;
}

void __slime_task_push_cleanup(slime_cleanup_fn fn, void *ctx) {
    SlimeTaskLanding *l = g_slime_landing;
    if (!l || !fn) return;
    if (l->cleanups_len == l->cleanups_cap) {
        size_t nc = l->cleanups_cap ? l->cleanups_cap * 2 : 8;
        SlimeCleanupNode *grown = (SlimeCleanupNode *)realloc(l->cleanups, nc * sizeof(*grown));
        if (!grown) return;
        l->cleanups = grown;
        l->cleanups_cap = nc;
    }
    l->cleanups[l->cleanups_len].fn = fn;
    l->cleanups[l->cleanups_len].ctx = ctx;
    l->cleanups_len++;
}

void __slime_task_pop_cleanup(void) {
    SlimeTaskLanding *l = g_slime_landing;
    if (!l || l->cleanups_len == 0) return;
    l->cleanups_len--;
}

void __slime_task_push_lock(void *lock_blk, uint64_t tid, slime_lock_release_fn release_fn) {
    SlimeTaskLanding *l = g_slime_landing;
    if (!l || !lock_blk) return;
    if (l->locks_len == l->locks_cap) {
        size_t nc = l->locks_cap ? l->locks_cap * 2 : 4;
        SlimeLockNode *grown = (SlimeLockNode *)realloc(l->locks, nc * sizeof(*grown));
        if (!grown) return;
        l->locks = grown;
        l->locks_cap = nc;
    }
    l->locks[l->locks_len].lock_blk = lock_blk;
    l->locks[l->locks_len].tid = tid;
    l->locks[l->locks_len].release_fn = release_fn;
    l->locks_len++;
}

void __slime_task_pop_lock(void *lock_blk) {
    SlimeTaskLanding *l = g_slime_landing;
    if (!l) return;
    for (size_t i = l->locks_len; i > 0; i--) {
        if (l->locks[i - 1].lock_blk == lock_blk) {
            for (size_t j = i - 1; j + 1 < l->locks_len; j++) {
                l->locks[j] = l->locks[j + 1];
            }
            l->locks_len--;
            return;
        }
    }
}

void __slime_task_set_limit_hooks(slime_limit_save_fn save_fn, slime_limit_restore_fn restore_fn) {
    SlimeTaskLanding *l = g_slime_landing;
    if (!l) return;
    l->limit_save = save_fn;
    l->limit_restore = restore_fn;
    if (save_fn) save_fn(&l->saved_depth, &l->saved_stack);
}

static void slime_landing_capture_and_jump(
    int32_t code,
    uint32_t site_id,
    uint64_t v0,
    uint64_t v1
) {
    SlimeTaskLanding *l = g_slime_landing;
    l->trapped = 1;
    l->code = code;
    l->site_id = site_id;
    l->val0 = v0;
    l->val1 = v1;
    l->line = 0;
    l->col = 0;
    l->file[0] = '\0';
    l->detail[0] = '\0';
    if (site_id != 0xffffffffu && g_slime_task_traps_json) {
        (void)slime_json_find_site_fields(
            g_slime_task_traps_json,
            site_id,
            l->file,
            sizeof(l->file),
            &l->line,
            &l->col,
            l->detail,
            sizeof(l->detail)
        );
    }
    longjmp(l->env, 1);
}

int __slime_task_run_isolated(
    uint64_t task_id,
    slime_task_entry_fn entry,
    void *ctx,
    slime_limit_save_fn save_fn,
    slime_limit_restore_fn restore_fn,
    SlimeTaskError *out_err
) {
    if (out_err) memset(out_err, 0, sizeof(*out_err));
    SlimeTaskLanding *l = (SlimeTaskLanding *)calloc(1, sizeof(SlimeTaskLanding));
    if (!l) {
        if (out_err) {
            out_err->task_id = task_id;
            out_err->trap_code = 7;
            slime_copy_cstr(out_err->detail, sizeof(out_err->detail), "out of memory");
        }
        return 1;
    }
    l->task_id = task_id;
    l->site_id = 0xffffffffu;
    l->prev = g_slime_landing;
    l->limit_save = save_fn;
    l->limit_restore = restore_fn;
    if (save_fn) save_fn(&l->saved_depth, &l->saved_stack);
    g_slime_landing = l;
"#,
    );
    if uses_trap_site {
        out.push_str(
            r#"
    uint32_t saved_rt_depth = slime_frame_push(0);
    slime_frame_restore(saved_rt_depth);
    if (setjmp(l->env) == 0) {
        entry(ctx);
    }
    slime_frame_restore(saved_rt_depth);
"#,
        );
    } else {
        out.push_str(
            r#"
    if (setjmp(l->env) == 0) {
        entry(ctx);
    }
"#,
        );
    }
    out.push_str(
        r#"
    if (l->limit_restore) {
        l->limit_restore(l->saved_depth, l->saved_stack);
    }

    int primary_trapped = l->trapped;
    int32_t primary_code = l->code;
    uint32_t primary_site = l->site_id;
    uint64_t primary_v0 = l->val0;
    uint64_t primary_v1 = l->val1;
    uint32_t primary_line = l->line;
    uint32_t primary_col = l->col;
    char primary_file[256];
    char primary_detail[256];
    slime_copy_cstr(primary_file, sizeof(primary_file), l->file);
    slime_copy_cstr(primary_detail, sizeof(primary_detail), l->detail);

    uint32_t cleanup_ran = 0;
    int32_t cleanup_trap_code = 0;
    uint32_t cleanup_trap_line = 0;
    uint32_t cleanup_remaining_ran = 0;

    SlimeCleanupNode *cleanups = l->cleanups;
    size_t cleanups_len = l->cleanups_len;
    l->cleanups = NULL;
    l->cleanups_len = 0;
    l->cleanups_cap = 0;

    for (size_t i = cleanups_len; i > 0; i--) {
        cleanup_ran++;
        SlimeTaskLanding *cl = (SlimeTaskLanding *)calloc(1, sizeof(SlimeTaskLanding));
        if (!cl) break;
        cl->task_id = task_id;
        cl->in_cleanup = 1;
        cl->site_id = 0xffffffffu;
        cl->prev = l;
        cl->limit_save = save_fn;
        cl->limit_restore = restore_fn;
        if (save_fn) save_fn(&cl->saved_depth, &cl->saved_stack);
        g_slime_landing = cl;
        if (setjmp(cl->env) == 0) {
            cleanups[i - 1].fn(cleanups[i - 1].ctx);
        }
"#,
    );
    if uses_trap_site {
        out.push_str("        slime_frame_restore(saved_rt_depth);\n");
    }
    out.push_str(
        r#"
        if (cl->limit_restore) {
            cl->limit_restore(cl->saved_depth, cl->saved_stack);
        }
        if (cl->trapped && cleanup_trap_code == 0) {
            cleanup_trap_code = cl->code;
            cleanup_trap_line = cl->line;
            cleanup_remaining_ran = (uint32_t)(i - 1);
            if (!primary_trapped) {
                primary_trapped = 1;
                primary_code = cl->code;
                primary_site = cl->site_id;
                primary_v0 = cl->val0;
                primary_v1 = cl->val1;
                primary_line = cl->line;
                primary_col = cl->col;
                slime_copy_cstr(primary_file, sizeof(primary_file), cl->file);
                slime_copy_cstr(primary_detail, sizeof(primary_detail), cl->detail);
            }
        }
        g_slime_landing = l;
        free(cl);
    }
    free(cleanups);

    uint32_t poisoned = 0;
    for (size_t i = l->locks_len; i > 0; i--) {
        SlimeLockNode node = l->locks[i - 1];
        if (primary_trapped) {
            uint64_t *hdr = (uint64_t *)node.lock_blk;
            hdr[2] = (uint64_t)(uint32_t)(primary_code > 0 ? primary_code : 5);
            hdr[3] = (task_id << 32) | (uint64_t)primary_line;
            poisoned++;
        }
        if (node.release_fn) {
            node.release_fn(node.lock_blk, node.tid);
        }
    }
    free(l->locks);
    g_slime_landing = l->prev;
    free(l);

    if (primary_trapped && out_err) {
        out_err->task_id = task_id;
        out_err->trap_code = primary_code;
        out_err->site_id = primary_site;
        out_err->val0 = primary_v0;
        out_err->val1 = primary_v1;
        out_err->line = primary_line;
        out_err->col = primary_col;
        out_err->cleanup_ran = cleanup_ran;
        out_err->cleanup_trap_code = cleanup_trap_code;
        out_err->cleanup_trap_line = cleanup_trap_line;
        out_err->cleanup_remaining_ran = cleanup_remaining_ran;
        out_err->poisoned_locks = poisoned;
        slime_copy_cstr(out_err->file, sizeof(out_err->file), primary_file);
        slime_copy_cstr(out_err->detail, sizeof(out_err->detail), primary_detail);
    }
    return primary_trapped ? 1 : 0;
}
"#,
    );
    if uses_trap_site {
        out.push_str(
            r#"
void __slime_trap_site(int32_t code, uint32_t site_id, uint64_t v0, uint64_t v1) {
    if (g_slime_landing) {
        slime_landing_capture_and_jump(code, site_id, v0, v1);
    }
    slime_trap_site(code, site_id, v0, v1);
}
void __slime_trap(int32_t code) {
    if (g_slime_landing) {
        slime_landing_capture_and_jump(code, 0xffffffffu, 0, 0);
    }
    slime_trap_site(code, 0xffffffffu, 0, 0);
}
void __slime_set_trap_site_id(uint32_t site_id) { slime_set_trap_site_id(site_id); }
uint32_t __slime_frame_push(uint32_t func_id) { return slime_frame_push(func_id); }
void __slime_frame_set_site(uint32_t depth, uint32_t site_id) { slime_frame_set_site(depth, site_id); }
void __slime_frame_restore(uint32_t depth) { slime_frame_restore(depth); }
"#,
        );
    } else {
        out.push_str(
            r#"
void __slime_trap(int32_t code) {
    if (g_slime_landing) {
        slime_landing_capture_and_jump(code, 0xffffffffu, 0, 0);
    }
    _Exit(100 + code);
}
"#,
        );
    }
    out.push_str(
        r#"#else
/* Bare-metal / freestanding: preserve target's chosen trap behavior. */
void __slime_trap(int32_t code) {
    (void)code;
#if defined(__GNUC__) || defined(__clang__)
    __builtin_trap();
#else
    for (;;) {}
#endif
}
#endif
"#,
    );
    out
}

#[cfg(test)]
mod tests {
    use super::native_containment_shim_c;

    #[test]
    fn shim_preserves_main_exit_and_freestanding_trap() {
        let code_shim = native_containment_shim_c(false, true);
        assert!(code_shim.contains("_Exit(100 + code);"));
        assert!(code_shim.contains("SLIME_FREESTANDING"));
        assert!(code_shim.contains("__builtin_trap();"));
        assert!(code_shim.contains("__slime_task_run_isolated"));

        let site_shim = native_containment_shim_c(true, true);
        assert!(site_shim.contains("slime_trap_site(code, site_id, v0, v1);"));
        assert!(site_shim.contains("slime_landing_capture_and_jump"));

        let slim = native_containment_shim_c(false, false);
        assert!(!slim.contains("__slime_task_run_isolated"));
        assert!(slim.contains("_Exit(100 + code);"));
    }
}
