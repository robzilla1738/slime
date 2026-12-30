
static size_t slime_align_up(size_t value, size_t align) {
    if (align <= 1) {
        return value;
    }
    size_t mask = align - 1;
    if (value > (size_t)-1 - mask) {
        return 0; /* Signal overflow cleanly to caller. */
    }
    return (value + mask) & ~mask;
}

static int slime_is_pow2(size_t x) {
    return x != 0 && (x & (x - 1)) == 0;
}

const char *slime_trap_name(int32_t code) {
    switch (code) {
        case SLIME_TRAP_OK:          return "OK";
        case SLIME_TRAP_OVERFLOW:    return "OVERFLOW";
        case SLIME_TRAP_DIV_ZERO:    return "DIV_ZERO";
        case SLIME_TRAP_BOUNDS:      return "BOUNDS";
        case SLIME_TRAP_GENERATION:  return "GENERATION";
        case SLIME_TRAP_PANIC:       return "PANIC";
        case SLIME_TRAP_ASSERT:      return "ASSERT";
        case SLIME_TRAP_OOM:         return "OOM";
        case SLIME_TRAP_UNREACHABLE: return "UNREACHABLE";
        case SLIME_TRAP_EXCLUSIVITY: return "EXCLUSIVITY";
        case SLIME_TRAP_ALIGNMENT:   return "ALIGNMENT";
        case SLIME_TRAP_WRONG_TABLE: return "WRONG_TABLE";
        case SLIME_TRAP_GENERATION_EXHAUSTED: return "GENERATION_EXHAUSTED";
        case SLIME_TRAP_INVALID_ENUM_TAG: return "INVALID_ENUM_TAG";
        case SLIME_TRAP_MISSING_CAPABILITY: return "MISSING_CAPABILITY";
        case SLIME_TRAP_INVALID_REFINEMENT: return "INVALID_REFINEMENT";
        case SLIME_TRAP_ALLOCATION_IN_NO_ALLOC: return "ALLOCATION_IN_NO_ALLOC";
        case SLIME_TRAP_WORLD_CONSTRAINT: return "WORLD_CONSTRAINT";
        default:                     return "UNKNOWN";
    }
}

void slime_set_trap_handler(SlimeTrapFn fn) {
    g_trap_handler = fn;
}

SLIME_NORETURN void slime_panic(int32_t code, const char *msg, const char *file, uint32_t line) {
    int32_t exit_code = (code > 0 && code < 126) ? code : SLIME_TRAP_PANIC;
    if (g_trap_handler) {
        g_trap_handler(exit_code, msg, file, line);
    }
#ifndef SLIME_FREESTANDING
    fprintf(stderr, "slime trap [%d] %s", (int)exit_code, slime_trap_name(exit_code));
    if (msg && msg[0] != '\0') {
        fprintf(stderr, ": %s", msg);
    }
    if (file && file[0] != '\0') {
        fprintf(stderr, " (%s:%u)", file, (unsigned)line);
    }
    fputc('\n', stderr);
    fflush(stderr);
    exit((int)exit_code);
#else
    (void)exit_code;
#if defined(__GNUC__) || defined(__clang__)
    __builtin_trap();
#else
    for (;;) {}
#endif
#endif
}

SLIME_NORETURN void slime_trap(int32_t code) {
    slime_panic(code, 0, 0, 0);
}

void slime_assert(int32_t cond, const char *msg, const char *file, uint32_t line) {
    if (!cond) {
        slime_panic(SLIME_TRAP_ASSERT, msg ? msg : "assertion failed", file, line);
    }
}
