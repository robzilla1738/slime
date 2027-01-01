/* Single minimal freestanding C11 volatile MMIO shim backing packages/hal/mmio. */
#ifndef SLIME_HAL_MMIO_H
#define SLIME_HAL_MMIO_H

#include <stdint.h>

#if defined(__GNUC__) || defined(__clang__)
#define SLIME_MMIO_INLINE static inline __attribute__((unused))
#else
#define SLIME_MMIO_INLINE static inline
#endif

/* @slime-obligation(id="hal_mmio.c_volatile_read_u32", kind="volatile", expr="addr != 0 and (addr % 4) == 0 within mapped 32-bit MMIO region", witness="slime_hal_mmio_read_u32") */
SLIME_MMIO_INLINE uint32_t slime_hal_mmio_read_u32(uint32_t addr) {
    return *(const volatile uint32_t *)(uintptr_t)addr;
}

/* @slime-obligation(id="hal_mmio.c_volatile_write_u32", kind="volatile", expr="addr != 0 and (addr % 4) == 0 within mapped writable 32-bit MMIO region", witness="slime_hal_mmio_write_u32") */
SLIME_MMIO_INLINE void slime_hal_mmio_write_u32(uint32_t addr, uint32_t value) {
    *(volatile uint32_t *)(uintptr_t)addr = value;
}

#endif /* SLIME_HAL_MMIO_H */
