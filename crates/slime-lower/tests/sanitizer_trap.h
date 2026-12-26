/* Standalone native sanitizer harnesses link the LLVM module directly. */
#include <stdint.h>
#include <stdlib.h>

void __slime_trap(int32_t code) { exit(100 + code); }
