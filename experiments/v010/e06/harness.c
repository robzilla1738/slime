/*
 * E06 native in-place function replacement experiment.
 *
 * One function f(a, b) -> uint64_t is encoded directly as machine code for
 * x86-64 (SysV and Win64) or AArch64.  The live program patches that function
 * in place and compares every result with (1) an independent interpreter of
 * the edit and (2) a freshly compiled native shared library for the edit.
 *
 * Modes:
 *   harness probe-text              try to patch a compiled .text function
 *   harness probe-jit               try direct machine code in owned code page
 *   harness run EDITS MANIFEST CSV  run 1,000 edits in one live process
 */

#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#if defined(_WIN32)
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#define strtok_r strtok_s
#else
#include <dlfcn.h>
#include <sys/mman.h>
#include <unistd.h>
#if defined(__APPLE__)
#include <libkern/OSCacheControl.h>
#include <mach/mach_time.h>
#include <pthread.h>
#endif
#endif

#if defined(_MSC_VER)
#define E06_NOINLINE __declspec(noinline)
#define E06_ALIGN(n)
#else
#define E06_NOINLINE __attribute__((noinline))
#define E06_ALIGN(n) __attribute__((aligned(n)))
#endif

#if defined(__clang__)
#define E06_NOOPT __attribute__((optnone))
#elif defined(__GNUC__)
#define E06_NOOPT __attribute__((optimize("O0")))
#else
#define E06_NOOPT
#endif

#define MAX_OPS 6
#define TEST_INPUTS 8
#define SLOT_SIZE 512
#define MAX_EDITS 1000

typedef uint64_t (*fn_t)(uint64_t, uint64_t);

typedef struct {
    uint8_t nops;
    uint8_t op[MAX_OPS];
    uint64_t imm[MAX_OPS];
} Edit;

static const uint64_t test_a[TEST_INPUTS] = {
    0ULL, 1ULL, 0xffffffffffffffffULL, 0x8000000000000000ULL,
    0x0123456789abcdefULL, 123456789ULL, 0xdeadbeefcafebabeULL,
    0x5555555555555555ULL,
};
static const uint64_t test_b[TEST_INPUTS] = {
    0ULL, 2ULL, 1ULL, 0x7fffffffffffffffULL,
    0xfedcba9876543210ULL, 987654321ULL, 0x1122334455667788ULL,
    0xaaaaaaaaaaaaaaaaULL,
};

/* ---------------------------------------------------------------- timing */

static uint64_t now_ns(void) {
#if defined(_WIN32)
    static LARGE_INTEGER freq;
    static int init = 0;
    LARGE_INTEGER c;
    if (!init) {
        QueryPerformanceFrequency(&freq);
        init = 1;
    }
    QueryPerformanceCounter(&c);
    {
        uint64_t ticks = (uint64_t)c.QuadPart;
        uint64_t hz = (uint64_t)freq.QuadPart;
        return (ticks / hz) * 1000000000ULL + ((ticks % hz) * 1000000000ULL) / hz;
    }
#elif defined(__APPLE__)
    static mach_timebase_info_data_t tb;
    static int init = 0;
    if (!init) {
        mach_timebase_info(&tb);
        init = 1;
    }
    return mach_absolute_time() * (uint64_t)tb.numer / (uint64_t)tb.denom;
#else
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
#endif
}

/* ------------------------------------------------------- edit interpreter */

static uint64_t eval_edit(const Edit *e, uint64_t a, uint64_t b) {
    uint64_t x = a;
    for (uint8_t i = 0; i < e->nops; i++) {
        unsigned sh = (unsigned)(e->imm[i] & 63u);
        switch (e->op[i]) {
        case 0: x = x + e->imm[i]; break;
        case 1: x = x - e->imm[i]; break;
        case 2: x = x ^ e->imm[i]; break;
        case 3: x = x * e->imm[i]; break;
        case 4: x = x + b; break;
        case 5: x = x - b; break;
        case 6: x = x ^ b; break;
        case 7: x = x * b; break;
        case 8: x = x << sh; break;
        case 9: x = x >> sh; break;
        case 10: x = x < b ? x : b; break;
        case 11: x = x > b ? x : b; break;
        case 12: x = 0 - x; break;
        default: break;
        }
    }
    return x;
}

static int parse_edit(char *line, Edit *e) {
    char *save = NULL;
    char *tok = strtok_r(line, " \t\r\n", &save);
    if (!tok) return 0;
    long n = strtol(tok, NULL, 0);
    if (n < 1 || n > MAX_OPS) return 0;
    e->nops = (uint8_t)n;
    for (long i = 0; i < n; i++) {
        tok = strtok_r(NULL, " \t\r\n", &save);
        if (!tok) return 0;
        long op = strtol(tok, NULL, 0);
        if (op < 0 || op > 12) return 0;
        e->op[i] = (uint8_t)op;
        tok = strtok_r(NULL, " \t\r\n", &save);
        if (!tok) return 0;
        e->imm[i] = strtoull(tok, NULL, 0);
    }
    return 1;
}

/* --------------------------------------------------- machine code writers */

static size_t emit_code(const Edit *e, uint8_t *out) {
    size_t n = 0;
#if defined(__aarch64__) || defined(_M_ARM64)
    #define PUT32(v) do { \
        uint32_t _v = (uint32_t)(v); \
        memcpy(out + n, &_v, 4); \
        n += 4; \
    } while (0)
    #define MOV_IMM(rd, imm) do { \
        uint64_t _imm = (imm); \
        PUT32(0xD2800000u | ((uint32_t)(_imm & 0xffffu) << 5) | (uint32_t)(rd)); \
        PUT32(0xF2800000u | (1u << 21) | ((uint32_t)((_imm >> 16) & 0xffffu) << 5) | (uint32_t)(rd)); \
        PUT32(0xF2800000u | (2u << 21) | ((uint32_t)((_imm >> 32) & 0xffffu) << 5) | (uint32_t)(rd)); \
        PUT32(0xF2800000u | (3u << 21) | ((uint32_t)((_imm >> 48) & 0xffffu) << 5) | (uint32_t)(rd)); \
    } while (0)
    for (uint8_t i = 0; i < e->nops; i++) {
        unsigned sh = (unsigned)(e->imm[i] & 63u);
        switch (e->op[i]) {
        case 0: /* add x0, x0, imm */
            MOV_IMM(2, e->imm[i]);
            PUT32(0x8B020000u); /* add x0, x0, x2 */
            break;
        case 1: /* sub x0, x0, imm */
            MOV_IMM(2, e->imm[i]);
            PUT32(0xCB020000u); /* sub x0, x0, x2 */
            break;
        case 2: /* eor x0, x0, imm */
            MOV_IMM(2, e->imm[i]);
            PUT32(0xCA020000u); /* eor x0, x0, x2 */
            break;
        case 3: /* mul x0, x0, imm */
            MOV_IMM(2, e->imm[i]);
            PUT32(0x9B027C00u); /* mul x0, x0, x2 */
            break;
        case 4: PUT32(0x8B010000u); break; /* add x0, x0, x1 */
        case 5: PUT32(0xCB010000u); break; /* sub x0, x0, x1 */
        case 6: PUT32(0xCA010000u); break; /* eor x0, x0, x1 */
        case 7: PUT32(0x9B017C00u); break; /* mul x0, x0, x1 */
        case 8:
            if (sh != 0) {
                uint32_t immr = (64u - sh) & 63u;
                uint32_t imms = 63u - sh;
                PUT32(0xD3400000u | (immr << 16) | (imms << 10));
            }
            break;
        case 9:
            if (sh != 0) {
                PUT32(0xD3400000u | (sh << 16) | (63u << 10));
            }
            break;
        case 10:
            PUT32(0xEB01001Fu); /* cmp x0, x1 */
            PUT32(0x9A813000u); /* csel x0, x0, x1, lo */
            break;
        case 11:
            PUT32(0xEB01001Fu); /* cmp x0, x1 */
            PUT32(0x9A818000u); /* csel x0, x0, x1, hi */
            break;
        case 12: PUT32(0xCB0003E0u); break; /* neg x0, x0 */
        default: break;
        }
    }
    PUT32(0xD65F03C0u); /* ret */
    #undef PUT32
    #undef MOV_IMM
#elif defined(__x86_64__) || defined(_M_X64)
    #define PUT8(v) do { out[n++] = (uint8_t)(v); } while (0)
    #define PUT64(v) do { \
        uint64_t _v = (v); \
        for (int _k = 0; _k < 8; _k++) out[n++] = (uint8_t)(_v >> (8 * _k)); \
    } while (0)
    #if defined(_WIN32)
    /* mov rax, rcx; mov r8, rdx */
    PUT8(0x48); PUT8(0x89); PUT8(0xC8);
    PUT8(0x49); PUT8(0x89); PUT8(0xD0);
    #else
    /* mov rax, rdi; mov r8, rsi */
    PUT8(0x48); PUT8(0x89); PUT8(0xF8);
    PUT8(0x49); PUT8(0x89); PUT8(0xF0);
    #endif
    for (uint8_t i = 0; i < e->nops; i++) {
        unsigned sh = (unsigned)(e->imm[i] & 63u);
        switch (e->op[i]) {
        case 0: /* mov rcx, imm; add rax, rcx */
            PUT8(0x48); PUT8(0xB9); PUT64(e->imm[i]);
            PUT8(0x48); PUT8(0x01); PUT8(0xC8);
            break;
        case 1:
            PUT8(0x48); PUT8(0xB9); PUT64(e->imm[i]);
            PUT8(0x48); PUT8(0x29); PUT8(0xC8);
            break;
        case 2:
            PUT8(0x48); PUT8(0xB9); PUT64(e->imm[i]);
            PUT8(0x48); PUT8(0x31); PUT8(0xC8);
            break;
        case 3:
            PUT8(0x48); PUT8(0xB9); PUT64(e->imm[i]);
            PUT8(0x48); PUT8(0x0F); PUT8(0xAF); PUT8(0xC1);
            break;
        case 4: PUT8(0x4C); PUT8(0x01); PUT8(0xC0); break; /* add rax, r8 */
        case 5: PUT8(0x4C); PUT8(0x29); PUT8(0xC0); break; /* sub rax, r8 */
        case 6: PUT8(0x4C); PUT8(0x31); PUT8(0xC0); break; /* xor rax, r8 */
        case 7: /* imul rax, r8 */
            PUT8(0x49); PUT8(0x0F); PUT8(0xAF); PUT8(0xC0);
            break;
        case 8:
            PUT8(0x48); PUT8(0xC1); PUT8(0xE0); PUT8(sh);
            break;
        case 9:
            PUT8(0x48); PUT8(0xC1); PUT8(0xE8); PUT8(sh);
            break;
        case 10: /* cmp rax, r8; cmovae rax, r8  (min: move b if x >= b) */
            PUT8(0x4C); PUT8(0x39); PUT8(0xC0);
            PUT8(0x49); PUT8(0x0F); PUT8(0x43); PUT8(0xC0);
            break;
        case 11: /* cmp rax, r8; cmovbe rax, r8  (max: move b if x <= b) */
            PUT8(0x4C); PUT8(0x39); PUT8(0xC0);
            PUT8(0x49); PUT8(0x0F); PUT8(0x46); PUT8(0xC0);
            break;
        case 12: PUT8(0x48); PUT8(0xF7); PUT8(0xD8); break; /* neg rax */
        default: break;
        }
    }
    PUT8(0xC3); /* ret */
    #undef PUT8
    #undef PUT64
#else
#error "E06 harness supports x86-64 and AArch64 only"
#endif
    return n;
}

/* --------------------------------------------------- executable code page */

typedef struct {
    uint8_t *base;
    size_t page_size;
    size_t map_len;
    int allocated;
} CodePage;

#if defined(_WIN32)
static int code_page_alloc(CodePage *cp, size_t size) {
    SYSTEM_INFO si;
    GetSystemInfo(&si);
    cp->page_size = (size_t)si.dwPageSize;
    cp->map_len = (size + cp->page_size - 1) & ~(cp->page_size - 1);
    cp->base = (uint8_t *)VirtualAlloc(NULL, cp->map_len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    cp->allocated = cp->base != NULL;
    return cp->allocated;
}
static void code_page_free(CodePage *cp) {
    if (cp->allocated) VirtualFree(cp->base, 0, MEM_RELEASE);
    cp->allocated = 0;
}
static int code_page_patch(CodePage *cp, uint8_t *slot, const uint8_t *code, size_t len,
                           int *err_out) {
    DWORD old = 0;
    *err_out = 0;
    if (!VirtualProtect(cp->base, cp->map_len, PAGE_READWRITE, &old)) {
        *err_out = (int)GetLastError();
        return 0;
    }
    memcpy(slot, code, len);
    if (!VirtualProtect(cp->base, cp->map_len, PAGE_EXECUTE_READ, &old)) {
        *err_out = (int)GetLastError();
        return 0;
    }
    FlushInstructionCache(GetCurrentProcess(), slot, len);
    return 1;
}
static const char *code_page_method(void) { return "VirtualAlloc RW/WX toggle + FlushInstructionCache"; }
#elif defined(__APPLE__)
static int mac_map_jit(CodePage *cp, size_t size) {
    cp->page_size = (size_t)sysconf(_SC_PAGESIZE);
    cp->map_len = (size + cp->page_size - 1) & ~(cp->page_size - 1);
    cp->base = (uint8_t *)mmap(NULL, cp->map_len, PROT_READ | PROT_WRITE | PROT_EXEC,
                               MAP_PRIVATE | MAP_ANON | MAP_JIT, -1, 0);
    cp->allocated = cp->base != MAP_FAILED;
    if (!cp->allocated) cp->base = NULL;
    return cp->allocated;
}
static int code_page_alloc(CodePage *cp, size_t size) {
    return mac_map_jit(cp, size);
}
static void code_page_free(CodePage *cp) {
    if (cp->allocated) munmap(cp->base, cp->map_len);
    cp->allocated = 0;
}
static int code_page_patch(CodePage *cp, uint8_t *slot, const uint8_t *code, size_t len,
                           int *err_out) {
    (void)cp;
    *err_out = 0;
    pthread_jit_write_protect_np(0);
    memcpy(slot, code, len);
    sys_icache_invalidate(slot, len);
    pthread_jit_write_protect_np(1);
    return 1;
}
static const char *code_page_method(void) {
    return "mmap MAP_JIT + pthread_jit_write_protect_np + sys_icache_invalidate";
}
#else
static int code_page_alloc(CodePage *cp, size_t size) {
    cp->page_size = (size_t)sysconf(_SC_PAGESIZE);
    cp->map_len = (size + cp->page_size - 1) & ~(cp->page_size - 1);
    /* Start non-executable; each patch toggles RW -> RX. */
    cp->base = (uint8_t *)mmap(NULL, cp->map_len, PROT_READ | PROT_WRITE,
                               MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    cp->allocated = cp->base != MAP_FAILED;
    if (!cp->allocated) cp->base = NULL;
    return cp->allocated;
}
static void code_page_free(CodePage *cp) {
    if (cp->allocated) munmap(cp->base, cp->map_len);
    cp->allocated = 0;
}
static int code_page_patch(CodePage *cp, uint8_t *slot, const uint8_t *code, size_t len,
                           int *err_out) {
    *err_out = 0;
    if (mprotect(cp->base, cp->map_len, PROT_READ | PROT_WRITE) != 0) {
        *err_out = errno;
        return 0;
    }
    memcpy(slot, code, len);
    __builtin___clear_cache((char *)slot, (char *)slot + len);
    if (mprotect(cp->base, cp->map_len, PROT_READ | PROT_EXEC) != 0) {
        *err_out = errno;
        return 0;
    }
    return 1;
}
static const char *code_page_method(void) {
    return "mmap RW -> mprotect RX toggle + __builtin___clear_cache";
}
#endif

/* ------------------------------------------------ probe: compiled .text */

volatile uint64_t e06_text_sink = 0;

E06_NOINLINE E06_ALIGN(64) E06_NOOPT
uint64_t e06_text_target(uint64_t a, uint64_t b) {
    uint64_t x = a + b + e06_text_sink;
    for (int i = 0; i < 32; i++) {
        e06_text_sink = x;
        x = x * 3u + e06_text_sink + (uint64_t)i;
        x ^= x >> 7;
    }
    return x;
}

static void probe_text(void) {
    fn_t volatile fp = &e06_text_target;
    uint64_t before = fp(3, 4);
    uint64_t expected = 3 + 42;
    uint64_t after = before;
    int patch_ok = 0;
    int prot_ok = 0;
    int err = 0;
    const char *api = "mprotect";

    uint8_t patch_code[8];
    size_t patch_len = 0;
#if defined(__aarch64__) || defined(_M_ARM64)
    {
        uint32_t insns[2] = {0x9100A800u, 0xD65F03C0u}; /* add x0,x0,#42; ret */
        memcpy(patch_code, insns, sizeof insns);
        patch_len = sizeof insns;
    }
#elif defined(__x86_64__) || defined(_M_X64)
    #if defined(_WIN32)
    {
        uint8_t insns[] = {0x48, 0x8D, 0x41, 0x2A, 0xC3}; /* lea 42(%rcx),%rax; ret */
        memcpy(patch_code, insns, sizeof insns);
        patch_len = sizeof insns;
    }
    #else
    {
        uint8_t insns[] = {0x48, 0x8D, 0x47, 0x2A, 0xC3}; /* lea 42(%rdi),%rax; ret */
        memcpy(patch_code, insns, sizeof insns);
        patch_len = sizeof insns;
    }
    #endif
#endif

#if defined(_WIN32)
    {
        DWORD old = 0;
        api = "VirtualProtect(PAGE_EXECUTE_READWRITE)";
        if (VirtualProtect((void *)fp, patch_len, PAGE_EXECUTE_READWRITE, &old)) {
            prot_ok = 1;
            memcpy((void *)fp, patch_code, patch_len);
            FlushInstructionCache(GetCurrentProcess(), (void *)fp, patch_len);
            VirtualProtect((void *)fp, patch_len, PAGE_EXECUTE_READ, &old);
        } else {
            err = (int)GetLastError();
        }
    }
#else
    {
        long ps = sysconf(_SC_PAGESIZE);
        if (ps <= 0) ps = 4096;
        size_t len = (size_t)ps;
        uintptr_t page = ((uintptr_t)fp) & ~(uintptr_t)(len - 1);
        api = "mprotect(RWX)";
        errno = 0;
        if (mprotect((void *)page, len, PROT_READ | PROT_WRITE | PROT_EXEC) == 0) {
            prot_ok = 1;
            memcpy((void *)fp, patch_code, patch_len);
#if defined(__APPLE__)
            sys_icache_invalidate((void *)fp, patch_len);
#else
            __builtin___clear_cache((char *)fp, (char *)fp + patch_len);
#endif
            mprotect((void *)page, len, PROT_READ | PROT_EXEC);
        } else {
            err = errno;
        }
    }
#endif
    if (prot_ok) {
        after = fp(3, 4);
        patch_ok = after == expected;
    }
    printf("{\"probe\":\"text\",\"api\":\"%s\",\"prot_ok\":%s,\"patch_ok\":%s,"
           "\"err\":%d,\"before\":%llu,\"after\":%llu,\"expected\":%llu}\n",
           api, prot_ok ? "true" : "false", patch_ok ? "true" : "false", err,
           (unsigned long long)before, (unsigned long long)after,
           (unsigned long long)expected);
}

/* -------------------------------------------------- probe: owned JIT page */

static void probe_jit(void) {
    size_t page = 4096;
#if !defined(_WIN32)
    {
        long ps = sysconf(_SC_PAGESIZE);
        if (ps > 0) page = (size_t)ps;
    }
#endif
    int plain_rwx_ok = 0;
    int plain_err = 0;
#if defined(_WIN32)
    void *raw = VirtualAlloc(NULL, page, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
    if (raw) {
        plain_rwx_ok = 1;
        VirtualFree(raw, 0, MEM_RELEASE);
    } else {
        plain_err = (int)GetLastError();
    }
#elif defined(__APPLE__)
    errno = 0;
    void *raw = mmap(NULL, page, PROT_READ | PROT_WRITE | PROT_EXEC,
                     MAP_PRIVATE | MAP_ANON, -1, 0);
    if (raw != MAP_FAILED) {
        plain_rwx_ok = 1;
        munmap(raw, page);
    } else {
        plain_err = errno;
    }
#else
    errno = 0;
    void *raw = mmap(NULL, page, PROT_READ | PROT_WRITE | PROT_EXEC,
                     MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (raw != MAP_FAILED) {
        plain_rwx_ok = 1;
        munmap(raw, page);
    } else {
        plain_err = errno;
    }
#endif

    CodePage cp;
    memset(&cp, 0, sizeof cp);
    int alloc_err = 0;
    int alloc_ok = code_page_alloc(&cp, SLOT_SIZE);
    if (!alloc_ok) {
#if defined(_WIN32)
        alloc_err = (int)GetLastError();
#else
        alloc_err = errno;
#endif
    }
    int initial_ok = 0, patched_ok = 0, patch_err = 0;
    uint64_t initial_val = 0, patched_val = 0;
    if (alloc_ok) {
        uint8_t code[64];
        size_t len = 0;
        (void)code;
        (void)len;
#if defined(__aarch64__) || defined(_M_ARM64)
        uint32_t add[] = {0x8B010000u, 0xD65F03C0u}; /* add x0,x0,x1; ret */
        uint32_t add42[] = {0x9100A800u, 0xD65F03C0u}; /* add x0,x0,#42; ret */
        if (!code_page_patch(&cp, cp.base, (const uint8_t *)add, sizeof add, &patch_err))
            alloc_ok = 0;
        if (alloc_ok) {
            fn_t f = (fn_t)(void *)cp.base;
            initial_val = f(3, 4);
            initial_ok = initial_val == 7;
            if (!code_page_patch(&cp, cp.base, (const uint8_t *)add42, sizeof add42, &patch_err))
                alloc_ok = 0;
            if (alloc_ok) {
                patched_val = f(3, 4);
                patched_ok = patched_val == 45;
            }
        }
#elif defined(__x86_64__) || defined(_M_X64)
        #if defined(_WIN32)
        uint8_t add[] = {0x48, 0x89, 0xC8, 0x48, 0x01, 0xD0, 0xC3};
        uint8_t add42[] = {0x48, 0x8D, 0x41, 0x2A, 0xC3};
        #else
        uint8_t add[] = {0x48, 0x89, 0xF8, 0x48, 0x01, 0xF0, 0xC3};
        uint8_t add42[] = {0x48, 0x8D, 0x47, 0x2A, 0xC3};
        #endif
        (void)code; (void)len;
        if (!code_page_patch(&cp, cp.base, add, sizeof add, &patch_err)) alloc_ok = 0;
        if (alloc_ok) {
            fn_t f = (fn_t)(void *)cp.base;
            initial_val = f(3, 4);
            initial_ok = initial_val == 7;
            if (!code_page_patch(&cp, cp.base, add42, sizeof add42, &patch_err)) alloc_ok = 0;
            if (alloc_ok) {
                patched_val = f(3, 4);
                patched_ok = patched_val == 45;
            }
        }
#endif
    }
    printf("{\"probe\":\"jit\",\"method\":\"%s\",\"plain_rwx_ok\":%s,\"plain_err\":%d,"
           "\"alloc_ok\":%s,\"alloc_err\":%d,\"patch_err\":%d,"
           "\"initial_ok\":%s,\"initial_val\":%llu,\"patched_ok\":%s,\"patched_val\":%llu}\n",
           code_page_method(), plain_rwx_ok ? "true" : "false", plain_err,
           alloc_ok ? "true" : "false", alloc_err, patch_err,
           initial_ok ? "true" : "false", (unsigned long long)initial_val,
           patched_ok ? "true" : "false", (unsigned long long)patched_val);
    code_page_free(&cp);
}

/* -------------------------------------------------------------- run mode */

static void *load_library(const char *path) {
#if defined(_WIN32)
    return (void *)LoadLibraryA(path);
#else
    return dlopen(path, RTLD_NOW | RTLD_LOCAL);
#endif
}
static fn_t library_symbol(void *lib, const char *name) {
#if defined(_WIN32)
    return (fn_t)(void *)GetProcAddress((HMODULE)lib, name);
#else
    return (fn_t)(void *)dlsym(lib, name);
#endif
}
static void unload_library(void *lib) {
#if defined(_WIN32)
    if (lib) FreeLibrary((HMODULE)lib);
#else
    if (lib) dlclose(lib);
#endif
}

static int run_mode(const char *edits_path, const char *manifest_path, const char *csv_path) {
    static Edit edits[MAX_EDITS];
    static char libs[MAX_EDITS][2048];
    memset(edits, 0, sizeof edits);
    int nedits = 0;
    FILE *f = fopen(edits_path, "r");
    if (!f) {
        fprintf(stderr, "cannot open edits %s\n", edits_path);
        return 2;
    }
    char line[4096];
    while (fgets(line, sizeof line, f)) {
        if (strspn(line, " \t\r\n") == strlen(line)) continue;
        if (nedits >= MAX_EDITS) {
            fprintf(stderr, "too many edits\n");
            fclose(f);
            return 2;
        }
        if (!parse_edit(line, &edits[nedits])) {
            fprintf(stderr, "bad edit line %d\n", nedits);
            fclose(f);
            return 2;
        }
        nedits++;
    }
    fclose(f);

    char libs[MAX_EDITS][2048];
    memset(libs, 0, sizeof libs);
    int nlibs = 0;
    f = fopen(manifest_path, "r");
    if (!f) {
        fprintf(stderr, "cannot open manifest %s\n", manifest_path);
        return 2;
    }
    while (fgets(line, sizeof line, f)) {
        size_t len = strlen(line);
        while (len && (line[len - 1] == '\n' || line[len - 1] == '\r')) line[--len] = 0;
        if (len == 0) continue;
        if (nlibs >= MAX_EDITS || len >= sizeof libs[0]) {
            fprintf(stderr, "bad manifest\n");
            fclose(f);
            return 2;
        }
        memcpy(libs[nlibs++], line, len + 1);
    }
    fclose(f);
    if (nedits == 0 || nlibs != nedits) {
        fprintf(stderr, "edits=%d libs=%d mismatch\n", nedits, nlibs);
        return 2;
    }

    CodePage cp;
    memset(&cp, 0, sizeof cp);
    int patch_err = 0;
    if (!code_page_alloc(&cp, SLOT_SIZE)) {
        fprintf(stderr, "code page allocation failed\n");
        return 3;
    }
    /* Sentinel function returning zero: stale control for edit 0. */
#if defined(__aarch64__) || defined(_M_ARM64)
    {
        uint32_t sentinel[] = {0xD2800000u, 0xD65F03C0u}; /* movz x0,#0; ret */
        if (!code_page_patch(&cp, cp.base, (const uint8_t *)sentinel, sizeof sentinel, &patch_err))
            return 3;
    }
#else
    {
        uint8_t sentinel[] = {0x48, 0x31, 0xC0, 0xC3}; /* xor rax,rax; ret */
        if (!code_page_patch(&cp, cp.base, sentinel, sizeof sentinel, &patch_err)) return 3;
    }
#endif
    size_t slot_bytes = SLOT_SIZE;
    if (cp.map_len >= slot_bytes) slot_bytes = SLOT_SIZE;

    FILE *csv = fopen(csv_path, "w");
    if (!csv) {
        fprintf(stderr, "cannot write %s\n", csv_path);
        return 4;
    }
    fprintf(csv, "edit,code_len,codegen_ns,patch_ns,call_ns,live_ns,fresh_load_ns,"
                 "fresh_call_ns,stale_mismatches,patched_mismatches,fresh_oracle_mismatches\n");

    int patch_failures = 0, patched_mismatch_inputs = 0, fresh_oracle_mismatch_inputs = 0;
    int stale_detected_edits = 0, stale_mismatch_inputs_total = 0;
    int lib_failures = 0, edits_with_mismatch = 0;

    for (int i = 0; i < nedits; i++) {
        /* 1. Fresh native build of this edit, loaded fresh. */
        uint64_t t0 = now_ns();
        void *lib = load_library(libs[i]);
        uint64_t t_load = now_ns();
        fn_t fresh = lib ? library_symbol(lib, "edited_fn") : NULL;
        if (!lib || !fresh) {
            lib_failures++;
            fprintf(stderr, "fresh lib load failed for edit %d: %s\n", i, libs[i]);
            if (csv) fclose(csv);
            return 5;
        }
        uint64_t fresh_out[TEST_INPUTS], oracle_out[TEST_INPUTS];
        uint64_t t_call0 = now_ns();
        for (int k = 0; k < TEST_INPUTS; k++) fresh_out[k] = fresh(test_a[k], test_b[k]);
        uint64_t t_call1 = now_ns();
        for (int k = 0; k < TEST_INPUTS; k++) oracle_out[k] = eval_edit(&edits[i], test_a[k], test_b[k]);

        int fresh_oracle_bad = 0;
        for (int k = 0; k < TEST_INPUTS; k++) {
            if (fresh_out[k] != oracle_out[k]) fresh_oracle_bad++;
        }
        fresh_oracle_mismatch_inputs += fresh_oracle_bad;

        /* 2. Failing control: call the live slot before patching. */
        fn_t cur = (fn_t)(void *)cp.base;
        int stale_bad = 0;
        for (int k = 0; k < TEST_INPUTS; k++) {
            uint64_t got = cur(test_a[k], test_b[k]);
            if (got != fresh_out[k]) stale_bad++;
        }
        if (stale_bad > 0) stale_detected_edits++;
        stale_mismatch_inputs_total += stale_bad;

        /* 3. Generate new machine code and patch the function in place. */
        uint8_t code[SLOT_SIZE];
        memset(code, 0x90, sizeof code);
        uint64_t g0 = now_ns();
        size_t code_len = emit_code(&edits[i], code);
        uint64_t g1 = now_ns();
        if (code_len > SLOT_SIZE) {
            fprintf(stderr, "code too large: %zu\n", code_len);
            return 6;
        }
        uint64_t p0 = now_ns();
        int perr = 0;
        int ok = code_page_patch(&cp, cp.base, code, code_len, &perr);
        uint64_t p1 = now_ns();
        if (!ok) patch_failures++;

        /* 4. Call the patched live function immediately. */
        uint64_t patched_out[TEST_INPUTS];
        uint64_t c0 = now_ns();
        if (ok) {
            for (int k = 0; k < TEST_INPUTS; k++) patched_out[k] = cur(test_a[k], test_b[k]);
        } else {
            for (int k = 0; k < TEST_INPUTS; k++) patched_out[k] = 0;
        }
        uint64_t c1 = now_ns();

        int patched_bad = 0;
        if (!ok) patched_bad = TEST_INPUTS;
        for (int k = 0; k < TEST_INPUTS; k++) {
            if (patched_out[k] != fresh_out[k] || patched_out[k] != oracle_out[k]) patched_bad++;
        }
        if (patched_bad > 0) {
            edits_with_mismatch++;
            patched_mismatch_inputs += patched_bad;
        }

        uint64_t codegen_ns = g1 - g0;
        uint64_t patch_ns = p1 - p0;
        uint64_t call_ns = c1 - c0;
        uint64_t live_ns = codegen_ns + patch_ns + call_ns;
        uint64_t fresh_load_ns = t_load - t0;
        uint64_t fresh_call_ns = t_call1 - t_call0;

        fprintf(csv, "%d,%zu,%llu,%llu,%llu,%llu,%llu,%llu,%d,%d,%d\n",
                i, code_len,
                (unsigned long long)codegen_ns, (unsigned long long)patch_ns,
                (unsigned long long)call_ns, (unsigned long long)live_ns,
                (unsigned long long)fresh_load_ns, (unsigned long long)fresh_call_ns,
                stale_bad, patched_bad, fresh_oracle_bad);
        unload_library(lib);
    }
    fclose(csv);
    code_page_free(&cp);

    int failed = patch_failures || lib_failures || patched_mismatch_inputs ||
                 fresh_oracle_mismatch_inputs || edits_with_mismatch;
    printf("{\"mode\":\"run\",\"edits\":%d,\"patch_failures\":%d,\"lib_failures\":%d,"
           "\"edits_with_mismatch\":%d,\"patched_mismatch_inputs\":%d,"
           "\"fresh_oracle_mismatch_inputs\":%d,\"stale_detected_edits\":%d,"
           "\"stale_mismatch_inputs_total\":%d,\"slot_bytes\":%zu,\"ok\":%s}\n",
           nedits, patch_failures, lib_failures, edits_with_mismatch,
           patched_mismatch_inputs, fresh_oracle_mismatch_inputs,
           stale_detected_edits, stale_mismatch_inputs_total, slot_bytes,
           failed ? "false" : "true");
    return failed ? 1 : 0;
}

int main(int argc, char **argv) {
    setvbuf(stdout, NULL, _IONBF, 0);
    if (argc == 2 && strcmp(argv[1], "probe-text") == 0) {
        probe_text();
        return 0;
    }
    if (argc == 2 && strcmp(argv[1], "probe-jit") == 0) {
        probe_jit();
        return 0;
    }
    if (argc == 5 && strcmp(argv[1], "run") == 0) {
        return run_mode(argv[2], argv[3], argv[4]);
    }
    fprintf(stderr, "usage: %s probe-text | probe-jit | run EDITS MANIFEST CSV\n", argv[0]);
    return 64;
}
