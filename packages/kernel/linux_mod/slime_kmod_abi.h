/* Shared C <-> Slime ABI contract for the K03 Linux kernel module (/dev/slime_k03).
 *
 * Enforces exact layout, width, alignment, and ownership duties across the C/Slime edge.
 * Compiles cleanly under `-std=c11 -Wall -Wextra -Werror -pedantic` and Linux kbuild.
 */
#ifndef SLIME_KMOD_ABI_H
#define SLIME_KMOD_ABI_H

#ifdef __KERNEL__
#include <linux/types.h>
#include <linux/build_bug.h>
#define SK_STATIC_ASSERT(expr, msg) static_assert(expr, msg)
#else
#include <stdint.h>
#include <stddef.h>
#define SK_STATIC_ASSERT(expr, msg) _Static_assert(expr, msg)
#endif

/* Exact error codes matching packages/kernel/core/src/lib.slime. */
enum sk_err_code {
    SK_ERR_OK            = 0,
    SK_ERR_INVALID_ARG   = 1,
    SK_ERR_WX_VIOLATION  = 2,
    SK_ERR_UNALIGNED     = 3,
    SK_ERR_OOB           = 4,
    SK_ERR_DMA_BUSY      = 5,
    SK_ERR_DMA_STALE_SEQ = 6,
    SK_ERR_DMA_STATE     = 7,
    SK_ERR_PRIV_DENIED   = 8,
    SK_ERR_BAD_CHECKSUM  = 9,
    SK_ERR_FULL          = 10,
    SK_ERR_EMPTY         = 11
};

/* Exact DMA descriptor states matching packages/kernel/core/src/lib.slime. */
enum sk_dma_state {
    SK_DMA_CPU_OWNED = 0,
    SK_DMA_SUBMITTED = 1,
    SK_DMA_COMPLETE  = 2,
    SK_DMA_CANCELLED = 3
};

#define SLIME_KMOD_RING_CAP    64U
#define SLIME_KMOD_MAX_PAYLOAD 256U

/* ioctl command numbers for /dev/slime_k03. */
#define SLIME_KMOD_IOCTL_RESET        0x534B0001U
#define SLIME_KMOD_IOCTL_STATS        0x534B0002U
#define SLIME_KMOD_IOCTL_DMA_SUBMIT   0x534B0003U
#define SLIME_KMOD_IOCTL_DMA_COMPLETE 0x534B0004U
#define SLIME_KMOD_IOCTL_DMA_RECLAIM  0x534B0005U

/* Lifetime-checked user<->kernel stats record (exact 32-byte layout). */
struct slime_kmod_stats {
    uint32_t ring_count;
    uint32_t ring_drops;
    uint32_t pushed_total;
    uint32_t popped_total;
    uint32_t dma_epoch;
    uint32_t dma_state;
    uint32_t dma_recoveries;
    uint32_t last_fnv32;
};

SK_STATIC_ASSERT(sizeof(struct slime_kmod_stats) == 32U, "slime_kmod_stats must be 32 bytes");
SK_STATIC_ASSERT(offsetof(struct slime_kmod_stats, dma_epoch) == 16U, "dma_epoch offset");
SK_STATIC_ASSERT(offsetof(struct slime_kmod_stats, last_fnv32) == 28U, "last_fnv32 offset");
SK_STATIC_ASSERT(sizeof(uint32_t) == 4U && sizeof(int32_t) == 4U, "fixed 32-bit ABI widths");

/* Fixed-size ring slot (no heap allocation per message). */
struct slime_kmod_msg {
    uint32_t seq;
    uint32_t len;
    uint32_t fnv32;
    uint32_t reserved;
    uint8_t  data[SLIME_KMOD_MAX_PAYLOAD];
};

SK_STATIC_ASSERT(sizeof(struct slime_kmod_msg) == 272U, "slime_kmod_msg must be 272 bytes");
SK_STATIC_ASSERT(offsetof(struct slime_kmod_msg, data) == 16U, "msg payload offset");

/* @slime-exported pure @no_alloc functions from packages/kernel/core/src/lib.slime. */
int32_t  sk_dma_validate_range(uint32_t addr, uint32_t len, uint32_t max_len, uint32_t align);
int32_t  sk_dma_can_submit(uint32_t state, uint32_t addr, uint32_t len, uint32_t max_len, uint32_t align);
int32_t  sk_dma_can_complete(uint32_t state, uint32_t expected_seq, uint32_t got_seq);
int32_t  sk_dma_can_reclaim(uint32_t state, uint32_t expected_seq, uint32_t got_seq);
uint32_t sk_dma_next_epoch(uint32_t epoch);
int32_t  sk_kmod_ring_can_push(uint32_t count, uint32_t cap, uint32_t payload_len, uint32_t max_payload);
int32_t  sk_kmod_ring_can_pop(uint32_t count, uint32_t cap);
uint32_t sk_fnv1a32_init(void);
uint32_t sk_fnv1a32_step(uint32_t hash, uint8_t byte);

#endif /* SLIME_KMOD_ABI_H */
