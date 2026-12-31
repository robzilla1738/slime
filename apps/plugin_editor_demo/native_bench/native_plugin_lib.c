#include <stdint.h>

/* Compiled into a separate shared library so the host cannot inline across it. */
int64_t x10_native_policy_score(int64_t x) {
    return x * 3 + 7;
}
