/* Single minimal freestanding C11 volatile MMIO shim backing packages/hal/mmio. */
#ifndef SLIME_HAL_MMIO_H
#define SLIME_HAL_MMIO_H

#include <stdint.h>

#if defined(__GNUC__) || defined(__clang__)
#define SLIME_MMIO_INLINE static inline __attribute__((unused))
#else
#define SLIME_MMIO_INLINE static inline
#endif

SLIME_MMIO_INLINE uint32_t slime_hal_mmio_read_u32(uint32_t addr) {
    return *(const volatile uint32_t *)(uintptr_t)addr;
}

SLIME_MMIO_INLINE void slime_hal_mmio_write_u32(uint32_t addr, uint32_t value) {
    *(volatile uint32_t *)(uintptr_t)addr = value;
}

#endif /* SLIME_HAL_MMIO_H */
