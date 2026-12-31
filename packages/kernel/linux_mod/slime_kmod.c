/* Linux kernel module interface (/dev/slime_k03) wrapping Slime kernel_core.
 *
 * Dual-target build:
 *   1. Real Linux kbuild (`-D__KERNEL__` via Kbuild/Makefile): registers a miscdevice
 *      backed by spinlock/mutex-protected bounded ring storage and DMA lease tracking.
 *   2. Host strict checker build (`check_kmod_host.c`): compiles this exact state
 *      machine under ASan/UBSan/TSan with lock/leak/copy_user/init-failure checks.
 */
#include "slime_kmod_abi.h"

#ifdef __KERNEL__
#include <linux/module.h>
#include <linux/fs.h>
#include <linux/miscdevice.h>
#include <linux/mutex.h>
#include <linux/slab.h>
#include <linux/uaccess.h>
#include <linux/errno.h>
#else
#include <errno.h>
#include <limits.h>
#include <string.h>
#endif

struct slime_kmod_state {
    uint32_t head;
    uint32_t tail;
    uint32_t count;
    uint32_t next_seq;
    uint32_t drops;
    uint32_t pushed_total;
    uint32_t popped_total;
    uint32_t dma_state;
    uint32_t dma_epoch;
    uint32_t dma_seq;
    uint32_t dma_len;
    uint32_t dma_recoveries;
    uint32_t last_fnv32;
    struct slime_kmod_msg ring[SLIME_KMOD_RING_CAP];
    _Alignas(16) uint8_t dma_buf[SLIME_KMOD_MAX_PAYLOAD];
};

static uint32_t compute_fnv32(const uint8_t *buf, uint32_t len) {
    uint32_t h = sk_fnv1a32_init();
    for (uint32_t i = 0; i < len; ++i) {
        h = sk_fnv1a32_step(h, buf[i]);
    }
    return h;
}

static void slime_kmod_state_init(struct slime_kmod_state *st) {
    memset(st, 0, sizeof(*st));
    st->next_seq = 1U;
    st->dma_epoch = 1U;
    st->dma_state = SK_DMA_CPU_OWNED;
}

static int slime_kmod_push_locked(struct slime_kmod_state *st, const uint8_t *src, uint32_t len) {
    int32_t rc = sk_kmod_ring_can_push(st->count, SLIME_KMOD_RING_CAP, len, SLIME_KMOD_MAX_PAYLOAD);
    if (rc == SK_ERR_FULL) {
        st->drops++;
        return -ENOSPC;
    }
    if (rc != SK_ERR_OK) {
        return -EINVAL;
    }
    struct slime_kmod_msg *slot = &st->ring[st->tail];
    slot->seq = st->next_seq++;
    slot->len = len;
    slot->fnv32 = compute_fnv32(src, len);
    slot->reserved = 0U;
    memcpy(slot->data, src, len);
    st->tail = (st->tail + 1U) % SLIME_KMOD_RING_CAP;
    st->count++;
    st->pushed_total++;
    st->last_fnv32 = slot->fnv32;
    return (int)len;
}

static int slime_kmod_pop_locked(struct slime_kmod_state *st, uint8_t *dst, uint32_t cap, uint32_t *out_fnv) {
    int32_t rc = sk_kmod_ring_can_pop(st->count, SLIME_KMOD_RING_CAP);
    if (rc != SK_ERR_OK) {
        return -EAGAIN;
    }
    struct slime_kmod_msg *slot = &st->ring[st->head];
    if (cap < slot->len) {
        return -EINVAL;
    }
    uint32_t len = slot->len;
    uint32_t check = compute_fnv32(slot->data, len);
    if (check != slot->fnv32) {
        return -EIO;
    }
    memcpy(dst, slot->data, len);
    if (out_fnv) *out_fnv = check;
    slot->len = 0U;
    slot->fnv32 = 0U;
    st->head = (st->head + 1U) % SLIME_KMOD_RING_CAP;
    st->count--;
    st->popped_total++;
    return (int)len;
}

static int slime_kmod_dma_submit_locked(struct slime_kmod_state *st, uint32_t len) {
    /* Preserve real runtime alignment modulo 4 KiB without risking 32-bit wraparound on 64-bit pointers. */
    uint32_t buf_align_addr = 0x1000U + (uint32_t)((uintptr_t)st->dma_buf & 0xFFU);
    int32_t rc = sk_dma_can_submit(st->dma_state, buf_align_addr, len, SLIME_KMOD_MAX_PAYLOAD, 16U);
    if (rc == SK_ERR_DMA_BUSY) return -EBUSY;
    if (rc != SK_ERR_OK) return -EINVAL;
    st->dma_state = SK_DMA_SUBMITTED;
    st->dma_seq = st->dma_epoch;
    st->dma_len = len;
    return 0;
}

static int slime_kmod_dma_complete_locked(struct slime_kmod_state *st, uint32_t irq_seq) {
    int32_t rc = sk_dma_can_complete(st->dma_state, st->dma_seq, irq_seq);
    if (rc == SK_ERR_DMA_STALE_SEQ) return -ESTALE;
    if (rc != SK_ERR_OK) return -EBUSY;
    st->dma_state = SK_DMA_COMPLETE;
    return 0;
}

static int slime_kmod_dma_reclaim_locked(struct slime_kmod_state *st, uint32_t expected_seq) {
    int32_t rc = sk_dma_can_reclaim(st->dma_state, st->dma_seq, expected_seq);
    if (rc == SK_ERR_DMA_STALE_SEQ) return -ESTALE;
    if (rc != SK_ERR_OK) return -EBUSY;
    st->dma_state = SK_DMA_CPU_OWNED;
    st->dma_len = 0U;
    return 0;
}

static void slime_kmod_reset_recover_locked(struct slime_kmod_state *st) {
    if (st->dma_state == SK_DMA_SUBMITTED) {
        st->dma_state = SK_DMA_CANCELLED;
        st->dma_recoveries++;
    }
    st->dma_epoch = sk_dma_next_epoch(st->dma_epoch);
    st->dma_seq = st->dma_epoch;
    st->dma_state = SK_DMA_CPU_OWNED;
    st->dma_len = 0U;
    st->head = 0U;
    st->tail = 0U;
    st->count = 0U;
}

static int slime_kmod_ioctl_u32_arg(unsigned long arg, uint32_t *out) {
    if (arg > (unsigned long)UINT32_MAX) {
        return -EINVAL;
    }
    *out = (uint32_t)arg;
    return 0;
}

static int slime_kmod_peek_locked(const struct slime_kmod_state *st, uint8_t *dst, uint32_t cap, uint32_t *out_fnv) {
    int32_t rc = sk_kmod_ring_can_pop(st->count, SLIME_KMOD_RING_CAP);
    if (rc != SK_ERR_OK) {
        return -EAGAIN;
    }
    const struct slime_kmod_msg *slot = &st->ring[st->head];
    if (cap < slot->len) {
        return -EINVAL;
    }
    uint32_t len = slot->len;
    uint32_t check = compute_fnv32(slot->data, len);
    if (check != slot->fnv32) {
        return -EIO;
    }
    memcpy(dst, slot->data, len);
    if (out_fnv) *out_fnv = check;
    return (int)len;
}

static void slime_kmod_drop_head_locked(struct slime_kmod_state *st) {
    struct slime_kmod_msg *slot = &st->ring[st->head];
    slot->len = 0U;
    slot->fnv32 = 0U;
    st->head = (st->head + 1U) % SLIME_KMOD_RING_CAP;
    st->count--;
    st->popped_total++;
}

static int slime_kmod_dma_ioctl_locked(struct slime_kmod_state *st, unsigned int cmd, unsigned long arg) {
    uint32_t val = 0U;
    if (slime_kmod_ioctl_u32_arg(arg, &val) != 0) {
        return -EINVAL;
    }
    switch (cmd) {
    case SLIME_KMOD_IOCTL_DMA_SUBMIT:
        return slime_kmod_dma_submit_locked(st, val);
    case SLIME_KMOD_IOCTL_DMA_COMPLETE:
        return slime_kmod_dma_complete_locked(st, val);
    case SLIME_KMOD_IOCTL_DMA_RECLAIM:
        return slime_kmod_dma_reclaim_locked(st, val);
    default:
        return -ENOTTY;
    }
}

static void slime_kmod_get_stats_locked(const struct slime_kmod_state *st, struct slime_kmod_stats *out) {
    out->ring_count = st->count;
    out->ring_drops = st->drops;
    out->pushed_total = st->pushed_total;
    out->popped_total = st->popped_total;
    out->dma_epoch = st->dma_epoch;
    out->dma_state = st->dma_state;
    out->dma_recoveries = st->dma_recoveries;
    out->last_fnv32 = st->last_fnv32;
}

#ifdef __KERNEL__

static DEFINE_MUTEX(g_slime_lock);
static struct slime_kmod_state *g_slime_state;

static ssize_t slime_dev_write(struct file *filp, const char __user *ubuf, size_t len, loff_t *off) {
    uint8_t kbuf[SLIME_KMOD_MAX_PAYLOAD];
    int ret;
    (void)filp;
    (void)off;
    if (len == 0 || len > SLIME_KMOD_MAX_PAYLOAD) {
        return -EINVAL;
    }
    if (copy_from_user(kbuf, ubuf, len)) {
        return -EFAULT;
    }
    mutex_lock(&g_slime_lock);
    ret = slime_kmod_push_locked(g_slime_state, kbuf, (uint32_t)len);
    mutex_unlock(&g_slime_lock);
    memzero_explicit(kbuf, len);
    return ret;
}

static ssize_t slime_dev_read(struct file *filp, char __user *ubuf, size_t len, loff_t *off) {
    uint8_t kbuf[SLIME_KMOD_MAX_PAYLOAD];
    int ret;
    (void)filp;
    (void)off;
    if (len == 0) {
        return -EINVAL;
    }
    if (len > SLIME_KMOD_MAX_PAYLOAD) {
        len = SLIME_KMOD_MAX_PAYLOAD;
    }
    mutex_lock(&g_slime_lock);
    ret = slime_kmod_peek_locked(g_slime_state, kbuf, (uint32_t)len, NULL);
    if (ret > 0) {
        if (copy_to_user(ubuf, kbuf, (size_t)ret)) {
            ret = -EFAULT;
        } else {
            slime_kmod_drop_head_locked(g_slime_state);
        }
    }
    mutex_unlock(&g_slime_lock);
    memzero_explicit(kbuf, sizeof(kbuf));
    return ret;
}

static long slime_dev_ioctl(struct file *filp, unsigned int cmd, unsigned long arg) {
    int ret = 0;
    struct slime_kmod_stats stats;
    (void)filp;
    mutex_lock(&g_slime_lock);
    switch (cmd) {
    case SLIME_KMOD_IOCTL_RESET:
        slime_kmod_reset_recover_locked(g_slime_state);
        break;
    case SLIME_KMOD_IOCTL_STATS:
        slime_kmod_get_stats_locked(g_slime_state, &stats);
        if (copy_to_user((void __user *)arg, &stats, sizeof(stats))) {
            ret = -EFAULT;
        }
        break;
    case SLIME_KMOD_IOCTL_DMA_SUBMIT:
    case SLIME_KMOD_IOCTL_DMA_COMPLETE:
    case SLIME_KMOD_IOCTL_DMA_RECLAIM:
        ret = slime_kmod_dma_ioctl_locked(g_slime_state, cmd, arg);
        break;
    default:
        ret = -ENOTTY;
        break;
    }
    mutex_unlock(&g_slime_lock);
    return ret;
}

static const struct file_operations slime_fops = {
    .owner          = THIS_MODULE,
    .read           = slime_dev_read,
    .write          = slime_dev_write,
    .unlocked_ioctl = slime_dev_ioctl,
};

static struct miscdevice slime_miscdev = {
    .minor = MISC_DYNAMIC_MINOR,
    .name  = "slime_k03",
    .fops  = &slime_fops,
};

static int __init slime_kmod_init(void) {
    int err;
    g_slime_state = kzalloc(sizeof(*g_slime_state), GFP_KERNEL);
    if (!g_slime_state) {
        return -ENOMEM;
    }
    slime_kmod_state_init(g_slime_state);
    err = misc_register(&slime_miscdev);
    if (err) {
        kfree(g_slime_state);
        g_slime_state = NULL;
        return err;
    }
    return 0;
}

static void __exit slime_kmod_exit(void) {
    misc_deregister(&slime_miscdev);
    mutex_lock(&g_slime_lock);
    kfree(g_slime_state);
    g_slime_state = NULL;
    mutex_unlock(&g_slime_lock);
}

module_init(slime_kmod_init);
module_exit(slime_kmod_exit);
MODULE_LICENSE("Dual MIT/GPL");
MODULE_DESCRIPTION("Slime K03 kernel module interface wrapping @no_alloc kernel_core");

#endif /* __KERNEL__ */
