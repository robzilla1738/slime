/* K03 bootable freestanding OS kernel (`riscv32` `virt` full kernel, plus
 * `aarch64` `virt` and `x86_64` Multiboot1 bare-metal bring-up entries).
 *
 * Subsystems (all core validation, Sv32 PTE checks, DMA ring state machine,
 * scheduling, checksums, TCP state transitions, and HTTP routing run in Slime
 * `packages/kernel/core`):
 *   - NS16550A / PL011 / COM1 UART console
 *   - Real Sv32 hardware MMU paging (W^X enforced, kernel/user separation)
 *   - Real U-mode processes with ecall syscalls & Store Page Fault recovery
 *   - Real VirtIO-MMIO v2 `virtio-blk` storage driver (bounded DMA + reset recovery)
 *   - Real PLIC IRQ-driven VirtIO-MMIO v2 `virtio-net` driver + ARP/IPv4/ICMP/TCP/HTTP server
 */
#include "kernel_abi.h"

#if defined(__riscv)

extern void *memset(void *dst, int c, size_t n);
extern void *memcpy(void *dst, const void *src, size_t n);
extern int   memcmp(const void *a, const void *b, size_t n);

extern uint8_t _stext[], _etext[], _srodata[], _erodata[], _sdata[], _kernel_end[];
extern uint8_t _u_text_start[], _u_stack_low[], _u_stack_top[], _u_guard_ro[];
extern void    u_proc_a(void);
extern void    u_proc_b(void);
extern void    enter_user_process(uintptr_t entry_va, uintptr_t user_sp);
extern void    return_from_user_exit(void);

/* ===== Console (NS16550A @ 0x10000000) ===== */
#define UART0_BASE 0x10000000U
static inline void uart_putc(char c) {
    volatile uint8_t *thr = (volatile uint8_t *)(UART0_BASE + 0U);
    volatile uint8_t *lsr = (volatile uint8_t *)(UART0_BASE + 5U);
    while ((*lsr & 0x20U) == 0U) {}
    *thr = (uint8_t)c;
}
static void puts(const char *s) {
    while (*s) uart_putc(*s++);
}
static void put_hex32(uint32_t v) {
    static const char hex[] = "0123456789abcdef";
    puts("0x");
    for (int i = 28; i >= 0; i -= 4) uart_putc(hex[(v >> i) & 0xFU]);
}
static void put_u32(uint32_t v) {
    char buf[12];
    int n = 0;
    if (v == 0U) { uart_putc('0'); return; }
    while (v > 0U) { buf[n++] = (char)('0' + (v % 10U)); v /= 10U; }
    while (n > 0) uart_putc(buf[--n]);
}

/* ===== Kernel telemetry ===== */
static volatile uint32_t g_syscalls = 0;
static volatile uint32_t g_priv_denied = 0;
static volatile uint32_t g_page_faults = 0;
static volatile uint32_t g_procs_run = 0;
static volatile uint32_t g_ticks = 1;
static uint32_t g_blk_fnv1 = 0, g_blk_fnv2 = 0, g_dma_recoveries = 0;
static uint32_t g_net_rx = 0, g_net_tx = 0, g_http_served = 0;
static uint32_t g_pte_count = 0;
static volatile uint32_t g_net_irq = 0;
static volatile uint32_t g_net_irq_pending = 0;
static volatile uint32_t g_net_irqs_handled = 0;
static volatile uint32_t g_net_base_irq = 0;
static void virtio_net_irq_service(void);

/* ===== SiFive PLIC (QEMU `virt` @ 0x0C000000, S-mode context 1) ===== */
#define PLIC_BASE      0x0C000000U
#define PLIC_PRIO(irq) (PLIC_BASE + 4U * (irq))
#define PLIC_SENABLE   (PLIC_BASE + 0x002080U)
#define PLIC_STHRESH   (PLIC_BASE + 0x201000U)
#define PLIC_SCLAIM    (PLIC_BASE + 0x201004U)

static inline void plic_init_irq(uint32_t irq) {
    if (irq == 0U || irq >= 32U) return;
    *(volatile uint32_t *)PLIC_PRIO(irq) = 1U;
    volatile uint32_t *en = (volatile uint32_t *)PLIC_SENABLE;
    *en |= (1U << irq);
    *(volatile uint32_t *)PLIC_STHRESH = 0U;
}
static inline uint32_t plic_claim(void) {
    return *(const volatile uint32_t *)PLIC_SCLAIM;
}
static inline void plic_complete(uint32_t irq) {
    *(volatile uint32_t *)PLIC_SCLAIM = irq;
}

/* ===== Trap handler (S-mode) ===== */
uintptr_t s_trap_handler(uint32_t scause, uintptr_t sepc, uint32_t stval, uint32_t sys_num) {
    if (scause == 0x80000009U) { /* S-mode external interrupt (PLIC) */
        uint32_t irq = plic_claim();
        if (irq != 0U) {
            if (irq == g_net_irq && g_net_base_irq != 0U) {
                virtio_net_irq_service();
            }
            plic_complete(irq);
        }
        return sepc;
    }
    if (scause == 8U) { /* Environment call from U-mode */
        g_syscalls++;
        int32_t ok = sk_syscall_validate(sys_num, 1U);
        if (ok == KERR_PRIV_DENIED) {
            g_priv_denied++;
            return sepc + 4U;
        }
        if (sys_num == 2U) g_ticks++;
        if (sys_num == 4U) { /* SYS_EXIT */
            return_from_user_exit();
        }
        return sepc + 4U;
    }
    if (scause == 15U && stval == (uint32_t)(uintptr_t)_u_guard_ro) {
        /* Real Sv32 Store Page Fault on read-only guard page: recover cleanly! */
        g_page_faults++;
        return sepc + 4U;
    }
    puts("[FATAL TRAP] scause="); put_hex32(scause);
    puts(" sepc="); put_hex32((uint32_t)sepc);
    puts(" stval="); put_hex32(stval); puts("\n");
    for (;;) __asm__ volatile("wfi");
}

/* ===== Sv32 hardware MMU paging ===== */
static _Alignas(4096) uint32_t g_root_pt[1024];
static _Alignas(4096) uint32_t g_kern_pt[1024];
static _Alignas(4096) uint32_t g_user_pt[1024];

static void map_leaf(uint32_t *pt, uint32_t va, uint32_t pa, uint32_t flags) {
    int32_t err = sk_sv32_validate_leaf(va, pa, flags);
    if (err != KERR_OK) {
        puts("[MMU] invalid leaf PTE\n");
        for (;;) __asm__ volatile("wfi");
    }
    uint32_t pte = sk_sv32_pte_make(pa, flags | PTE_A | PTE_D);
    if (pte == 0U) {
        puts("[MMU] W^X rejected PTE\n");
        for (;;) __asm__ volatile("wfi");
    }
    pt[sk_sv32_vpn0(va)] = pte;
    g_pte_count++;
}

static void setup_sv32_paging(void) {
    memset(g_root_pt, 0, sizeof(g_root_pt));
    memset(g_kern_pt, 0, sizeof(g_kern_pt));
    memset(g_user_pt, 0, sizeof(g_user_pt));

    /* Negative control: verify Slime rejects W+X mapping before enabling MMU. */
    if (sk_sv32_validate_leaf(0x80000000U, 0x80000000U, PTE_R | PTE_W | PTE_X) != KERR_WX_VIOLATION) {
        puts("[FAIL] W^X guard failed\n");
        for (;;) __asm__ volatile("wfi");
    }

    /* Superpage 4 MiB mappings for MMIO regions (R|W|G). */
    g_root_pt[sk_sv32_vpn1(0x02000000U)] = sk_sv32_pte_make(0x02000000U, PTE_R | PTE_W | PTE_G | PTE_A | PTE_D);
    g_root_pt[sk_sv32_vpn1(0x0C000000U)] = sk_sv32_pte_make(0x0C000000U, PTE_R | PTE_W | PTE_G | PTE_A | PTE_D);
    g_root_pt[sk_sv32_vpn1(0x10000000U)] = sk_sv32_pte_make(0x10000000U, PTE_R | PTE_W | PTE_G | PTE_A | PTE_D);

    /* Fine-grained 4 KiB leaf mappings for kernel (W^X enforced!). */
    uint32_t stext = (uint32_t)(uintptr_t)_stext;
    uint32_t etext = (uint32_t)(uintptr_t)_etext;
    uint32_t srodata = (uint32_t)(uintptr_t)_srodata;
    uint32_t erodata = (uint32_t)(uintptr_t)_erodata;
    uint32_t sdata = (uint32_t)(uintptr_t)_sdata;

    for (uint32_t a = stext; a < etext; a += 4096U)
        map_leaf(g_kern_pt, a, a, PTE_R | PTE_X | PTE_G);
    for (uint32_t a = srodata; a < erodata; a += 4096U)
        map_leaf(g_kern_pt, a, a, PTE_R | PTE_G);
    for (uint32_t a = sdata; a < 0x80400000U; a += 4096U)
        map_leaf(g_kern_pt, a, a, PTE_R | PTE_W | PTE_G);
    g_root_pt[sk_sv32_vpn1(0x80000000U)] = (((uint32_t)(uintptr_t)g_kern_pt) >> 12) << 10 | PTE_V;

    /* User-space 4 KiB leaf mappings at 0x80400000 (strictly isolated U=1!). */
    map_leaf(g_user_pt, 0x80400000U, 0x80400000U, PTE_R | PTE_X | PTE_U); /* user text */
    map_leaf(g_user_pt, 0x80401000U, 0x80401000U, PTE_R | PTE_W | PTE_U); /* user stack */
    map_leaf(g_user_pt, 0x80402000U, 0x80402000U, PTE_R | PTE_U);         /* read-only guard */
    g_root_pt[sk_sv32_vpn1(0x80400000U)] = (((uint32_t)(uintptr_t)g_user_pt) >> 12) << 10 | PTE_V;

    uint32_t satp = sk_sv32_satp((uint32_t)(uintptr_t)g_root_pt);
    __asm__ volatile("csrw satp, %0\nsfence.vma zero, zero" :: "r"(satp) : "memory");
    puts("[OK] Sv32 paging enabled ptes="); put_u32(g_pte_count); puts(" W^X=enforced\n");
}

/* ===== VirtIO-MMIO v2 helpers ===== */
#define VIRTIO_MAGIC      0x74726976U
#define VIO_MAGIC         0x000U
#define VIO_VERSION       0x004U
#define VIO_DEVICE_ID     0x008U
#define VIO_DEV_FEAT      0x010U
#define VIO_DEV_FEAT_SEL  0x014U
#define VIO_DRV_FEAT      0x020U
#define VIO_DRV_FEAT_SEL  0x024U
#define VIO_Q_SEL         0x030U
#define VIO_Q_NUM_MAX     0x034U
#define VIO_Q_NUM         0x038U
#define VIO_Q_READY       0x044U
#define VIO_Q_NOTIFY      0x050U
#define VIO_INT_STATUS    0x060U
#define VIO_INT_ACK       0x064U
#define VIO_STATUS        0x070U
#define VIO_Q_DESC_LO     0x080U
#define VIO_Q_DESC_HI     0x084U
#define VIO_Q_DRV_LO      0x090U
#define VIO_Q_DRV_HI      0x094U
#define VIO_Q_DEV_LO      0x0A0U
#define VIO_Q_DEV_HI      0x0A4U
#define VIO_CFG           0x100U

static inline uint32_t mmio_r32(uint32_t addr) { return *(const volatile uint32_t *)addr; }
static inline void mmio_w32(uint32_t addr, uint32_t v) { *(volatile uint32_t *)addr = v; }
static inline uint8_t mmio_r8(uint32_t addr) { return *(const volatile uint8_t *)addr; }
static inline void fence_rw(void) { __asm__ volatile("fence iorw, iorw" ::: "memory"); }

static uint32_t probe_virtio(uint32_t wanted_id) {
    for (uint32_t slot = 0; slot < 8U; ++slot) {
        uint32_t base = 0x10001000U + slot * 0x1000U;
        if (mmio_r32(base + VIO_MAGIC) == VIRTIO_MAGIC &&
            mmio_r32(base + VIO_VERSION) == 2U &&
            mmio_r32(base + VIO_DEVICE_ID) == wanted_id) {
            return base;
        }
    }
    return 0U;
}

#define QSZ 8U
struct virtq_layout {
    struct virtq_desc desc[QSZ];
    uint16_t avail_flags;
    uint16_t avail_idx;
    uint16_t avail_ring[QSZ];
    uint16_t avail_used_event;
    uint8_t  pad[4096 - QSZ * 16 - 6 - QSZ * 2];
    uint16_t used_flags;
    uint16_t used_idx;
    struct virtq_used_elem used_ring[QSZ];
};

static int virtio_init_device(uint32_t base) {
    mmio_w32(base + VIO_STATUS, 0U);
    fence_rw();
    mmio_w32(base + VIO_STATUS, 1U); /* ACKNOWLEDGE */
    mmio_w32(base + VIO_STATUS, 3U); /* + DRIVER */
    /* Negotiate VIRTIO_F_VERSION_1 (bit 32 = word 1 bit 0). */
    mmio_w32(base + VIO_DEV_FEAT_SEL, 1U);
    uint32_t hi = mmio_r32(base + VIO_DEV_FEAT);
    if ((hi & 1U) == 0U) return -1;
    mmio_w32(base + VIO_DRV_FEAT_SEL, 1U);
    mmio_w32(base + VIO_DRV_FEAT, 1U);
    mmio_w32(base + VIO_DRV_FEAT_SEL, 0U);
    mmio_w32(base + VIO_DRV_FEAT, 0U);
    mmio_w32(base + VIO_STATUS, 3U | 8U); /* FEATURES_OK */
    if ((mmio_r32(base + VIO_STATUS) & 8U) == 0U) return -2;
    return 0;
}

static void virtio_setup_queue(uint32_t base, uint32_t qidx, struct virtq_layout *vq) {
    memset(vq, 0, sizeof(*vq));
    mmio_w32(base + VIO_Q_SEL, qidx);
    mmio_w32(base + VIO_Q_NUM, QSZ);
    uint32_t desc_pa = (uint32_t)(uintptr_t)&vq->desc[0];
    uint32_t drv_pa  = (uint32_t)(uintptr_t)&vq->avail_flags;
    uint32_t dev_pa  = (uint32_t)(uintptr_t)&vq->used_flags;
    mmio_w32(base + VIO_Q_DESC_LO, desc_pa); mmio_w32(base + VIO_Q_DESC_HI, 0U);
    mmio_w32(base + VIO_Q_DRV_LO, drv_pa);   mmio_w32(base + VIO_Q_DRV_HI, 0U);
    mmio_w32(base + VIO_Q_DEV_LO, dev_pa);   mmio_w32(base + VIO_Q_DEV_HI, 0U);
    mmio_w32(base + VIO_Q_READY, 1U);
}

/* ===== VirtIO-blk storage driver with bounded DMA & reset recovery ===== */
static _Alignas(4096) struct virtq_layout g_blk_q;
static _Alignas(16) struct virtio_blk_req_hdr g_blk_hdr;
static _Alignas(16) uint8_t g_blk_buf[512];
static _Alignas(16) uint8_t g_blk_status;
static uint32_t g_blk_base = 0, g_blk_used = 0, g_blk_epoch = 1;

static uint32_t fnv32_buf(const uint8_t *buf, uint32_t len) {
    uint32_t h = sk_fnv1a32_init();
    for (uint32_t i = 0; i < len; ++i) h = sk_fnv1a32_step(h, buf[i]);
    return h;
}

static int blk_io(uint32_t type, uint64_t sector, uint32_t *dma_state) {
    uint32_t buf_pa = (uint32_t)(uintptr_t)g_blk_buf;
    if (sk_dma_can_submit(*dma_state, buf_pa, 512U, 4096U, 16U) != KERR_OK) return -1;
    *dma_state = DMA_SUBMITTED;
    uint32_t seq = g_blk_epoch;

    g_blk_hdr.type = type;
    g_blk_hdr.reserved = 0U;
    g_blk_hdr.sector = sector;
    g_blk_status = 0xFFU;

    g_blk_q.desc[0].addr = (uint32_t)(uintptr_t)&g_blk_hdr;
    g_blk_q.desc[0].len = sizeof(g_blk_hdr);
    g_blk_q.desc[0].flags = 1U; /* NEXT */
    g_blk_q.desc[0].next = 1U;

    g_blk_q.desc[1].addr = buf_pa;
    g_blk_q.desc[1].len = 512U;
    g_blk_q.desc[1].flags = (type == 0U ? 2U : 0U) | 1U; /* WRITE if READ, NEXT */
    g_blk_q.desc[1].next = 2U;

    g_blk_q.desc[2].addr = (uint32_t)(uintptr_t)&g_blk_status;
    g_blk_q.desc[2].len = 1U;
    g_blk_q.desc[2].flags = 2U; /* WRITE */
    g_blk_q.desc[2].next = 0U;

    g_blk_q.avail_ring[g_blk_q.avail_idx % QSZ] = 0U;
    fence_rw();
    g_blk_q.avail_idx++;
    fence_rw();
    mmio_w32(g_blk_base + VIO_Q_NOTIFY, 0U);

    for (uint32_t spin = 0; spin < 5000000U; ++spin) {
        fence_rw();
        if (g_blk_q.used_idx != g_blk_used) break;
    }
    if (g_blk_q.used_idx == g_blk_used) return -2;
    g_blk_used = g_blk_q.used_idx;
    mmio_w32(g_blk_base + VIO_INT_ACK, mmio_r32(g_blk_base + VIO_INT_STATUS));

    if (sk_dma_can_complete(*dma_state, g_blk_epoch, seq) != KERR_OK) return -3;
    *dma_state = DMA_COMPLETE;
    if (sk_dma_can_reclaim(*dma_state, g_blk_epoch, seq) != KERR_OK) return -4;
    *dma_state = DMA_CPU_OWNED;
    return (g_blk_status == 0U) ? 0 : -5;
}

static void run_virtio_blk_test(void) {
    g_blk_base = probe_virtio(2U);
    if (!g_blk_base || virtio_init_device(g_blk_base) != 0) {
        puts("[FAIL] virtio-blk init\n"); for (;;) __asm__ volatile("wfi");
    }
    virtio_setup_queue(g_blk_base, 0U, &g_blk_q);
    g_blk_used = 0U;
    mmio_w32(g_blk_base + VIO_STATUS, 3U | 8U | 4U); /* DRIVER_OK */

    uint32_t dma_state = DMA_CPU_OWNED;
    for (uint32_t i = 0; i < 512U; ++i) g_blk_buf[i] = (uint8_t)((i * 7U + 0x53U) & 0xFFU);
    g_blk_fnv1 = fnv32_buf(g_blk_buf, 512U);
    if (blk_io(1U, 1U, &dma_state) != 0) { puts("[FAIL] blk write 1\n"); for (;;) __asm__ volatile("wfi"); }
    memset(g_blk_buf, 0, 512U);
    if (blk_io(0U, 1U, &dma_state) != 0) { puts("[FAIL] blk read 1\n"); for (;;) __asm__ volatile("wfi"); }
    if (fnv32_buf(g_blk_buf, 512U) != g_blk_fnv1) { puts("[FAIL] blk mismatch 1\n"); for (;;) __asm__ volatile("wfi"); }

    /* Intentional reset + stale-completion rejection + recovery test. */
    uint32_t pre_reset_epoch = g_blk_epoch;
    dma_state = DMA_SUBMITTED;
    mmio_w32(g_blk_base + VIO_STATUS, 0U);
    fence_rw();
    g_blk_epoch = sk_dma_next_epoch(g_blk_epoch);
    if (sk_dma_can_complete(dma_state, g_blk_epoch, pre_reset_epoch) != KERR_DMA_STALE_SEQ) {
        puts("[FAIL] stale DMA completion accepted\n"); for (;;) __asm__ volatile("wfi");
    }
    dma_state = DMA_CANCELLED;
    if (sk_dma_can_reclaim(dma_state, g_blk_epoch, g_blk_epoch) != KERR_OK) {
        puts("[FAIL] reset reclaim failed\n"); for (;;) __asm__ volatile("wfi");
    }
    dma_state = DMA_CPU_OWNED;
    g_dma_recoveries++;

    if (virtio_init_device(g_blk_base) != 0) { puts("[FAIL] blk reinit\n"); for (;;) __asm__ volatile("wfi"); }
    virtio_setup_queue(g_blk_base, 0U, &g_blk_q);
    g_blk_used = 0U;
    mmio_w32(g_blk_base + VIO_STATUS, 3U | 8U | 4U);

    for (uint32_t i = 0; i < 512U; ++i) g_blk_buf[i] = (uint8_t)((i * 13U + 0xA9U) & 0xFFU);
    g_blk_fnv2 = fnv32_buf(g_blk_buf, 512U);
    if (blk_io(1U, 2U, &dma_state) != 0) { puts("[FAIL] blk write 2\n"); for (;;) __asm__ volatile("wfi"); }
    memset(g_blk_buf, 0, 512U);
    if (blk_io(0U, 2U, &dma_state) != 0) { puts("[FAIL] blk read 2\n"); for (;;) __asm__ volatile("wfi"); }
    if (fnv32_buf(g_blk_buf, 512U) != g_blk_fnv2) { puts("[FAIL] blk mismatch 2\n"); for (;;) __asm__ volatile("wfi"); }

    puts("[OK] virtio-blk sectors=1,2 fnv1="); put_hex32(g_blk_fnv1);
    puts(" fnv2="); put_hex32(g_blk_fnv2);
    puts(" dma_recoveries="); put_u32(g_dma_recoveries); puts("\n");
}

/* ===== VirtIO-net driver + ARP/IPv4/ICMP/TCP/HTTP server ===== */
static _Alignas(4096) struct virtq_layout g_net_rx_q;
static _Alignas(4096) struct virtq_layout g_net_tx_q;
static _Alignas(16) uint8_t g_net_rx_bufs[QSZ][2048];
static _Alignas(16) uint8_t g_net_tx_buf[2048];
static uint32_t g_net_base = 0, g_rx_used = 0, g_tx_used = 0;
static uint8_t g_mac[6];
static const uint8_t g_ip[4] = {10, 0, 2, 15};

static void virtio_net_irq_service(void) {
    uint32_t base = g_net_base_irq;
    uint32_t istat = mmio_r32(base + VIO_INT_STATUS);
    if (istat != 0U) {
        mmio_w32(base + VIO_INT_ACK, istat);
    }
    fence_rw();
    if (g_net_tx_q.used_idx != g_tx_used) {
        g_tx_used = g_net_tx_q.used_idx;
    }
    g_net_irq_pending = 1U;
    g_net_irqs_handled++;
}

static uint16_t rd_be16(const uint8_t *p) { return (uint16_t)(((uint16_t)p[0] << 8) | p[1]); }
static uint32_t rd_be32(const uint8_t *p) {
    return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) | ((uint32_t)p[2] << 8) | p[3];
}
static void wr_be16(uint8_t *p, uint16_t v) { p[0] = (uint8_t)(v >> 8); p[1] = (uint8_t)v; }
static void wr_be32(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v >> 24); p[1] = (uint8_t)(v >> 16); p[2] = (uint8_t)(v >> 8); p[3] = (uint8_t)v;
}

static uint16_t inet_csum(const uint8_t *buf, uint32_t len, uint32_t seed) {
    uint32_t s = seed;
    uint32_t i = 0;
    while (i + 1U < len) {
        s = sk_inet_checksum_step(s, buf[i], buf[i + 1U]);
        i += 2U;
    }
    if (i < len) s = sk_inet_checksum_step(s, buf[i], 0U);
    return (uint16_t)sk_inet_checksum_finish(s);
}

static void net_post_rx(uint16_t idx) {
    g_net_rx_q.desc[idx].addr = (uint32_t)(uintptr_t)g_net_rx_bufs[idx];
    g_net_rx_q.desc[idx].len = 2048U;
    g_net_rx_q.desc[idx].flags = 2U; /* WRITE */
    g_net_rx_q.desc[idx].next = 0U;
    g_net_rx_q.avail_ring[g_net_rx_q.avail_idx % QSZ] = idx;
    fence_rw();
    g_net_rx_q.avail_idx++;
    fence_rw();
    mmio_w32(g_net_base + VIO_Q_NOTIFY, 0U);
}

static void net_send_frame(const uint8_t *frame, uint32_t len) {
    if (len > 1514U) return;
    if (sk_dma_validate_range((uint32_t)(uintptr_t)g_net_tx_buf, 12U + len, 2048U, 16U) != KERR_OK) return;
    memset(g_net_tx_buf, 0, 12U); /* virtio_net_hdr_v1 */
    memcpy(g_net_tx_buf + 12U, frame, len);
    g_net_tx_q.desc[0].addr = (uint32_t)(uintptr_t)g_net_tx_buf;
    g_net_tx_q.desc[0].len = 12U + len;
    g_net_tx_q.desc[0].flags = 0U;
    g_net_tx_q.desc[0].next = 0U;
    uint16_t prev_tx_used = g_net_tx_q.used_idx;
    g_net_tx_q.avail_ring[g_net_tx_q.avail_idx % QSZ] = 0U;
    fence_rw();
    g_net_tx_q.avail_idx++;
    fence_rw();
    mmio_w32(g_net_base + VIO_Q_NOTIFY, 1U);
    for (uint32_t spin = 0; spin < 2000000U; ++spin) {
        fence_rw();
        if (g_net_tx_q.used_idx != prev_tx_used || g_net_tx_q.used_idx != g_tx_used) {
            g_tx_used = g_net_tx_q.used_idx;
            uint32_t istat = mmio_r32(g_net_base + VIO_INT_STATUS);
            if (istat != 0U) mmio_w32(g_net_base + VIO_INT_ACK, istat);
            break;
        }
    }
    g_net_tx++;
}

static uint32_t append_str(uint8_t *dst, uint32_t pos, const char *s) {
    while (*s) dst[pos++] = (uint8_t)*s++;
    return pos;
}
static uint32_t append_u32(uint8_t *dst, uint32_t pos, uint32_t v) {
    char tmp[12]; int n = 0;
    if (v == 0U) { dst[pos++] = '0'; return pos; }
    while (v > 0U) { tmp[n++] = (char)('0' + (v % 10U)); v /= 10U; }
    while (n > 0) dst[pos++] = (uint8_t)tmp[--n];
    return pos;
}

static uint32_t g_tcp_state = 1U; /* TCP_LISTEN */
static uint32_t g_srv_seq = 0x10000U;
static uint32_t g_cli_ack = 0U;

static void send_tcp_packet(
    const uint8_t *dst_mac, const uint8_t *dst_ip,
    uint16_t src_port, uint16_t dst_port,
    uint32_t seq, uint32_t ack, uint8_t flags,
    const uint8_t *payload, uint32_t plen
) {
    uint8_t pkt[1514];
    memset(pkt, 0, 54U);
    memcpy(pkt, dst_mac, 6U);
    memcpy(pkt + 6U, g_mac, 6U);
    wr_be16(pkt + 12U, 0x0800U);

    uint32_t ip_len = 20U + 20U + plen;
    uint8_t *ip = pkt + 14U;
    ip[0] = 0x45U;
    wr_be16(ip + 2U, (uint16_t)ip_len);
    ip[8] = 64U;
    ip[9] = 6U; /* TCP */
    memcpy(ip + 12U, g_ip, 4U);
    memcpy(ip + 16U, dst_ip, 4U);
    wr_be16(ip + 10U, inet_csum(ip, 20U, 0U));

    uint8_t *tcp = ip + 20U;
    wr_be16(tcp + 0U, src_port);
    wr_be16(tcp + 2U, dst_port);
    wr_be32(tcp + 4U, seq);
    wr_be32(tcp + 8U, ack);
    tcp[12] = 0x50U; /* data offset 5 words = 20 B */
    tcp[13] = flags;
    wr_be16(tcp + 14U, 8192U);
    if (plen > 0U) memcpy(tcp + 20U, payload, plen);

    /* RFC 793 pseudo-header checksum */
    uint32_t psum = 0U;
    psum = sk_inet_checksum_step(psum, g_ip[0], g_ip[1]);
    psum = sk_inet_checksum_step(psum, g_ip[2], g_ip[3]);
    psum = sk_inet_checksum_step(psum, dst_ip[0], dst_ip[1]);
    psum = sk_inet_checksum_step(psum, dst_ip[2], dst_ip[3]);
    psum = sk_inet_checksum_step(psum, 0U, 6U);
    uint32_t tcp_len = 20U + plen;
    psum = sk_inet_checksum_step(psum, (uint8_t)(tcp_len >> 8), (uint8_t)tcp_len);
    wr_be16(tcp + 16U, inet_csum(tcp, tcp_len, psum));

    net_send_frame(pkt, 14U + ip_len);
}

static void handle_frame(const uint8_t *f, uint32_t len) {
    if (len < 14U) return;
    g_net_rx++;
    uint32_t etype = sk_eth_classify(len, f[12], f[13]);

    if (etype == 0x0806U && len >= 42U) { /* ARP */
        uint16_t oper = rd_be16(f + 20U);
        if (oper == 1U && memcmp(f + 38U, g_ip, 4U) == 0) {
            uint8_t rep[42];
            memcpy(rep, f + 6U, 6U);
            memcpy(rep + 6U, g_mac, 6U);
            wr_be16(rep + 12U, 0x0806U);
            wr_be16(rep + 14U, 1U);
            wr_be16(rep + 16U, 0x0800U);
            rep[18] = 6U; rep[19] = 4U;
            wr_be16(rep + 20U, 2U); /* reply */
            memcpy(rep + 22U, g_mac, 6U);
            memcpy(rep + 28U, g_ip, 4U);
            memcpy(rep + 32U, f + 22U, 6U);
            memcpy(rep + 38U, f + 28U, 4U);
            net_send_frame(rep, 42U);
        }
        return;
    }

    if (etype != 0x0800U || len < 34U) return; /* IPv4 */
    const uint8_t *ip = f + 14U;
    uint32_t ihl = (uint32_t)(ip[0] & 0x0FU) * 4U;
    uint32_t total = rd_be16(ip + 2U);
    if (sk_ipv4_header_valid(ip[0], total, len - 14U) != KERR_OK) return;
    if (memcmp(ip + 16U, g_ip, 4U) != 0) return;

    uint8_t proto = ip[9];
    const uint8_t *l4 = ip + ihl;
    uint32_t l4_len = total - ihl;

    if (proto == 1U && l4_len >= 8U && l4[0] == 8U) { /* ICMP echo request */
        uint8_t rep[1514];
        if (14U + total > sizeof(rep)) return;
        memcpy(rep, f + 6U, 6U);
        memcpy(rep + 6U, g_mac, 6U);
        wr_be16(rep + 12U, 0x0800U);
        memcpy(rep + 14U, ip, total);
        memcpy(rep + 14U + 12U, g_ip, 4U);
        memcpy(rep + 14U + 16U, ip + 12U, 4U);
        wr_be16(rep + 14U + 10U, 0U);
        wr_be16(rep + 14U + 10U, inet_csum(rep + 14U, ihl, 0U));
        uint8_t *ic = rep + 14U + ihl;
        ic[0] = 0U; /* echo reply */
        wr_be16(ic + 2U, 0U);
        wr_be16(ic + 2U, inet_csum(ic, l4_len, 0U));
        net_send_frame(rep, 14U + total);
        return;
    }

    if (proto != 6U || l4_len < 20U) return; /* TCP */
    uint16_t src_port = rd_be16(l4 + 0U);
    uint16_t dst_port = rd_be16(l4 + 2U);
    if (dst_port != 80U) return;
    uint32_t cseq = rd_be32(l4 + 4U);
    uint32_t doff = (uint32_t)(l4[12] >> 4) * 4U;
    uint8_t flags = l4[13];
    if (doff < 20U || doff > l4_len) return;
    const uint8_t *pay = l4 + doff;
    uint32_t plen = l4_len - doff;

    uint32_t prev = g_tcp_state;
    g_tcp_state = sk_tcp_next_state(prev, flags, plen);

    if ((flags & 0x04U) != 0U) { /* RST */
        return;
    }
    if ((flags & 0x02U) != 0U) { /* SYN */
        g_tcp_state = 2U; /* TCP_SYN_RCVD */
        g_srv_seq += 1024U;
        g_cli_ack = cseq + 1U;
        send_tcp_packet(f + 6U, ip + 12U, 80U, src_port, g_srv_seq, g_cli_ack, 0x12U, NULL, 0U); /* SYN+ACK */
        g_srv_seq += 1U;
        return;
    }
    if (plen > 0U && (prev == 2U || prev == 3U)) {
        g_cli_ack = cseq + plen;
        uint8_t h[12];
        memset(h, 0, sizeof(h));
        uint32_t copy_n = plen < 12U ? plen : 12U;
        memcpy(h, pay, copy_n);
        uint32_t route = sk_http_route_target(
            h[0], h[1], h[2], h[3], h[4], h[5],
            h[6], h[7], h[8], h[9], h[10], h[11], plen
        );
        uint8_t resp[768];
        uint8_t body[512];
        uint32_t bl = 0U, rl = 0U;
        if (route == 200U) {
            g_http_served++;
            bl = append_str(body, bl, "<!doctype html><html><body><h1>Slime K03 Kernel</h1><p>sv32=on ptes=");
            bl = append_u32(body, bl, g_pte_count);
            bl = append_str(body, bl, " page_faults_recovered=");
            bl = append_u32(body, bl, g_page_faults);
            bl = append_str(body, bl, " priv_denied=");
            bl = append_u32(body, bl, g_priv_denied);
            bl = append_str(body, bl, " procs=");
            bl = append_u32(body, bl, g_procs_run);
            bl = append_str(body, bl, " dma_recoveries=");
            bl = append_u32(body, bl, g_dma_recoveries);
            bl = append_str(body, bl, " rx=");
            bl = append_u32(body, bl, g_net_rx);
            bl = append_str(body, bl, " tx=");
            bl = append_u32(body, bl, g_net_tx);
            bl = append_str(body, bl, " irqs=");
            bl = append_u32(body, bl, g_net_irqs_handled);
            bl = append_str(body, bl, " http_served=");
            bl = append_u32(body, bl, g_http_served);
            bl = append_str(body, bl, "</p></body></html>\n");
            rl = append_str(resp, rl, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: ");
            rl = append_u32(resp, rl, bl);
            rl = append_str(resp, rl, "\r\n\r\n");
            memcpy(resp + rl, body, bl); rl += bl;
        } else if (route == 201U) {
            bl = append_str(body, bl, "{\"ok\":true}\n");
            rl = append_str(resp, rl, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: ");
            rl = append_u32(resp, rl, bl);
            rl = append_str(resp, rl, "\r\n\r\n");
            memcpy(resp + rl, body, bl); rl += bl;
            g_http_served++;
        } else if (route == 400U) {
            bl = append_str(body, bl, "bad request\n");
            rl = append_str(resp, rl, "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nConnection: close\r\nContent-Length: ");
            rl = append_u32(resp, rl, bl);
            rl = append_str(resp, rl, "\r\n\r\n");
            memcpy(resp + rl, body, bl); rl += bl;
        } else {
            bl = append_str(body, bl, "not found\n");
            rl = append_str(resp, rl, "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nConnection: close\r\nContent-Length: ");
            rl = append_u32(resp, rl, bl);
            rl = append_str(resp, rl, "\r\n\r\n");
            memcpy(resp + rl, body, bl); rl += bl;
        }
        send_tcp_packet(f + 6U, ip + 12U, 80U, src_port, g_srv_seq, g_cli_ack, 0x19U, resp, rl); /* PSH? no FIN+PSH+ACK = 0x19 */
        g_srv_seq += rl + 1U;
        g_tcp_state = 1U; /* ready for next connection */
        return;
    }
    if ((flags & 0x01U) != 0U) { /* FIN */
        g_cli_ack = cseq + 1U;
        send_tcp_packet(f + 6U, ip + 12U, 80U, src_port, g_srv_seq, g_cli_ack, 0x11U, NULL, 0U); /* FIN+ACK */
        g_srv_seq += 1U;
        g_tcp_state = 1U;
    }
}

void kmain(void) {
    puts("\n[BOOT] Slime K03 RISC-V32 virt kernel starting\n");

    setup_sv32_paging();

    /* Schedule & run two real U-mode processes via Slime round-robin scheduler. */
    uint32_t ready = 0x03U; /* proc 0 and proc 1 */
    uint32_t cur = sk_sched_next(7U, ready);
    if (cur == 0U) {
        enter_user_process((uintptr_t)u_proc_a, (uintptr_t)_u_stack_top);
        g_procs_run++;
        ready &= ~1U;
    }
    cur = sk_sched_next(cur, ready);
    if (cur == 1U) {
        enter_user_process((uintptr_t)u_proc_b, (uintptr_t)_u_stack_top);
        g_procs_run++;
        ready &= ~2U;
    }
    puts("[OK] U-mode procs="); put_u32(g_procs_run);
    puts(" syscalls="); put_u32(g_syscalls);
    puts(" priv_denied="); put_u32(g_priv_denied);
    puts(" page_faults_recovered="); put_u32(g_page_faults); puts("\n");
    __asm__ volatile("csrw sscratch, zero" ::: "memory");

    run_virtio_blk_test();

    g_net_base = probe_virtio(1U);
    if (!g_net_base || virtio_init_device(g_net_base) != 0) {
        puts("[FAIL] virtio-net init\n"); for (;;) __asm__ volatile("wfi");
    }
    for (int i = 0; i < 6; ++i) g_mac[i] = mmio_r8(g_net_base + VIO_CFG + (uint32_t)i);
    virtio_setup_queue(g_net_base, 0U, &g_net_rx_q);
    virtio_setup_queue(g_net_base, 1U, &g_net_tx_q);
    mmio_w32(g_net_base + VIO_STATUS, 3U | 8U | 4U); /* DRIVER_OK */
    for (uint16_t i = 0; i < 4U; ++i) net_post_rx(i);
    g_net_base_irq = g_net_base;
    g_net_irq = ((g_net_base - 0x10001000U) / 0x1000U) + 1U;
    plic_init_irq(g_net_irq);
    __asm__ volatile("csrs sie, %0\ncsrs sstatus, %1" :: "r"(1U << 9), "r"(1U << 1) : "memory");
    puts("[OK] virtio-net READY ip=10.0.2.15:80 plic_irq="); put_u32(g_net_irq); puts("\n");

    for (;;) {
        fence_rw();
        if (g_net_rx_q.used_idx != g_rx_used) {
            uint32_t slot = g_rx_used % QSZ;
            uint32_t id = g_net_rx_q.used_ring[slot].id;
            uint32_t len = g_net_rx_q.used_ring[slot].len;
            g_rx_used++;
            uint32_t istat = mmio_r32(g_net_base + VIO_INT_STATUS);
            if (istat != 0U) mmio_w32(g_net_base + VIO_INT_ACK, istat);
            if (id < QSZ) {
                if (len > 12U && len <= 2048U) {
                    handle_frame(g_net_rx_bufs[id] + 12U, len - 12U);
                }
                net_post_rx((uint16_t)id);
            }
            continue;
        }
        /* Race-free sleep waiting for PLIC external interrupt (`wfi` wakes on pending SEIP). */
        __asm__ volatile("csrc sstatus, %0" :: "r"(1U << 1) : "memory");
        fence_rw();
        if (g_net_rx_q.used_idx == g_rx_used && !g_net_irq_pending) {
            __asm__ volatile("wfi" ::: "memory");
        }
        g_net_irq_pending = 0U;
        __asm__ volatile("csrs sstatus, %0" :: "r"(1U << 1) : "memory");
    }
}

#elif defined(__aarch64__)

/* QEMU `virt` PL011 UART0 @ 0x09000000 */
#define PL011_BASE 0x09000000UL
static inline void pl011_putc(char c) {
    volatile uint32_t *fr = (volatile uint32_t *)(PL011_BASE + 0x18UL);
    volatile uint32_t *dr = (volatile uint32_t *)(PL011_BASE + 0x00UL);
    while ((*fr & (1U << 5)) != 0U) {}
    *dr = (uint32_t)(uint8_t)c;
}
static void pl011_puts(const char *s) {
    while (*s) pl011_putc(*s++);
}
void kmain_aarch64(void) {
    pl011_puts("\n[BOOT] Slime K03 aarch64 virt kernel ready\n");
    for (;;) __asm__ volatile("wfe");
}

#elif defined(__x86_64__)

#define COM1_PORT 0x3F8U
static inline void outb(uint16_t port, uint8_t val) {
    __asm__ volatile("outb %0, %1" :: "a"(val), "Nd"(port));
}
static inline uint8_t inb(uint16_t port) {
    uint8_t val;
    __asm__ volatile("inb %1, %0" : "=a"(val) : "Nd"(port));
    return val;
}
static void com1_init(void) {
    outb(COM1_PORT + 1U, 0x00U);
    outb(COM1_PORT + 3U, 0x80U);
    outb(COM1_PORT + 0U, 0x03U);
    outb(COM1_PORT + 1U, 0x00U);
    outb(COM1_PORT + 3U, 0x03U);
    outb(COM1_PORT + 2U, 0xC7U);
}
static void com1_puts(const char *s) {
    while (*s) {
        while ((inb(COM1_PORT + 5U) & 0x20U) == 0U) {}
        outb(COM1_PORT, (uint8_t)*s++);
    }
}
static uint64_t rdmsr(uint32_t msr) {
    uint32_t lo, hi;
    __asm__ volatile("rdmsr" : "=a"(lo), "=d"(hi) : "c"(msr));
    return ((uint64_t)hi << 32) | (uint64_t)lo;
}
void kmain_x86_64(uint32_t multiboot_magic) {
    com1_init();
    uint64_t efer = rdmsr(0xC0000080U);
    com1_puts("\n[BOOT] Slime K03 x86_64 Multiboot1 kernel ready\n");
    if ((efer & (1ULL << 10)) != 0ULL) {
        com1_puts("[OK] x86_64 long mode active EFER.LMA=1\n");
    } else {
        com1_puts("[FAIL] x86_64 EFER.LMA=0\n");
    }
    if (multiboot_magic == 0x2BADB002U) {
        com1_puts("[OK] Multiboot1 magic verified 0x2BADB002\n");
    } else {
        com1_puts("[FAIL] Multiboot1 magic mismatch\n");
    }
    /* Clean exit when QEMU runs with `-device isa-debug-exit,iobase=0xf4,iosize=0x04`. */
    outb(0xF4U, 0x00U);
    for (;;) __asm__ volatile("hlt");
}

#else
#error "Unsupported K03 bare-metal architecture"
#endif
