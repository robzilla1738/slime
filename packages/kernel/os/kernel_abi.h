/* Shared C <-> Slime ABI and VirtIO/Sv32 layout contract for packages/kernel/os. */
#ifndef SLIME_KERNEL_ABI_H
#define SLIME_KERNEL_ABI_H

#include <stddef.h>
#include <stdint.h>

#define KERR_OK            0
#define KERR_INVALID_ARG   1
#define KERR_WX_VIOLATION  2
#define KERR_UNALIGNED     3
#define KERR_OOB           4
#define KERR_DMA_BUSY      5
#define KERR_DMA_STALE_SEQ 6
#define KERR_DMA_STATE     7
#define KERR_PRIV_DENIED   8

#define PTE_V 1U
#define PTE_R 2U
#define PTE_W 4U
#define PTE_X 8U
#define PTE_U 16U
#define PTE_G 32U
#define PTE_A 64U
#define PTE_D 128U

#define DMA_CPU_OWNED 0U
#define DMA_SUBMITTED 1U
#define DMA_COMPLETE  2U
#define DMA_CANCELLED 3U

/* VirtIO split virtqueue hardware ABI (exact spec layout). */
struct virtq_desc {
    uint64_t addr;
    uint32_t len;
    uint16_t flags;
    uint16_t next;
} __attribute__((packed));

struct virtq_used_elem {
    uint32_t id;
    uint32_t len;
} __attribute__((packed));

struct virtio_blk_req_hdr {
    uint32_t type;
    uint32_t reserved;
    uint64_t sector;
} __attribute__((packed));

struct virtio_net_hdr_v1 {
    uint8_t  flags;
    uint8_t  gso_type;
    uint16_t hdr_len;
    uint16_t gso_size;
    uint16_t csum_start;
    uint16_t csum_offset;
    uint16_t num_buffers;
} __attribute__((packed));

_Static_assert(sizeof(struct virtq_desc) == 16U, "virtq_desc must be 16 bytes");
_Static_assert(sizeof(struct virtq_used_elem) == 8U, "virtq_used_elem must be 8 bytes");
_Static_assert(sizeof(struct virtio_blk_req_hdr) == 16U, "virtio_blk_req_hdr must be 16 bytes");
_Static_assert(sizeof(struct virtio_net_hdr_v1) == 12U, "virtio_net_hdr_v1 must be 12 bytes");
_Static_assert(offsetof(struct virtq_desc, len) == 8U, "virtq_desc.len offset");
_Static_assert(offsetof(struct virtio_blk_req_hdr, sector) == 8U, "blk sector offset");

/* @slime-exported pure @no_alloc functions from packages/kernel/core/src/lib.slime. */
uint32_t sk_sv32_pte_make(uint32_t pa, uint32_t flags);
int32_t  sk_sv32_validate_leaf(uint32_t va, uint32_t pa, uint32_t flags);
uint32_t sk_sv32_vpn1(uint32_t va);
uint32_t sk_sv32_vpn0(uint32_t va);
uint32_t sk_sv32_satp(uint32_t root_table_pa);

int32_t  sk_dma_validate_range(uint32_t addr, uint32_t len, uint32_t max_len, uint32_t align);
int32_t  sk_dma_can_submit(uint32_t state, uint32_t addr, uint32_t len, uint32_t max_len, uint32_t align);
int32_t  sk_dma_can_complete(uint32_t state, uint32_t expected_seq, uint32_t got_seq);
int32_t  sk_dma_can_reclaim(uint32_t state, uint32_t expected_seq, uint32_t got_seq);
uint32_t sk_dma_next_epoch(uint32_t epoch);

uint32_t sk_sched_next(uint32_t current, uint32_t ready_mask);
int32_t  sk_syscall_validate(uint32_t num, uint32_t from_user);

uint32_t sk_inet_checksum_step(uint32_t sum_in, uint8_t hi, uint8_t lo);
uint32_t sk_inet_checksum_finish(uint32_t sum_in);
uint32_t sk_eth_classify(uint32_t frame_len, uint8_t etype_hi, uint8_t etype_lo);
int32_t  sk_ipv4_header_valid(uint8_t ver_ihl, uint32_t total_len, uint32_t avail_len);
uint32_t sk_tcp_next_state(uint32_t cur, uint32_t flags, uint32_t payload_len);
uint32_t sk_http_route_bytes(uint8_t b0, uint8_t b1, uint8_t b2, uint8_t b3, uint8_t b4, uint8_t b5);
uint32_t sk_http_route_target(
    uint8_t b0, uint8_t b1, uint8_t b2, uint8_t b3, uint8_t b4, uint8_t b5,
    uint8_t b6, uint8_t b7, uint8_t b8, uint8_t b9, uint8_t b10, uint8_t b11,
    uint32_t plen
);

uint32_t sk_fnv1a32_init(void);
uint32_t sk_fnv1a32_step(uint32_t hash, uint8_t byte);

#endif /* SLIME_KERNEL_ABI_H */
