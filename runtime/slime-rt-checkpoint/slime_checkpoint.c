#include "slime_checkpoint.h"

#include <stdlib.h>
#include <string.h>

typedef struct sc_page_t {
    size_t refcount;
    uint8_t bytes[SLIME_CKPT_PAGE_SIZE];
} sc_page_t;

typedef struct sc_snap_t {
    uint64_t step;
    size_t dirty_count;
    sc_page_t **pages; /* refcounted CoW page pointer table */
} sc_snap_t;

typedef struct sc_log_entry_t {
    uint64_t step;
    uint32_t task_id;
    size_t addr;
    size_t len;
    uint8_t *prev_bytes;
    uint8_t *new_bytes;
    slime_ckpt_loc_t loc;
} sc_log_entry_t;

struct slime_ckpt_ring_t {
    size_t mem_len;
    size_t n_pages;
    size_t max_ckpts;
    sc_page_t *zero_page;
    sc_page_t **active_pages;
    uint8_t *dirty_bits;
    size_t last_dirty_count;

    sc_snap_t *snaps;
    size_t snaps_len;

    sc_log_entry_t *log;
    size_t log_len;
    size_t log_cap;
};

static sc_page_t *page_alloc_copy(const uint8_t *src) {
    sc_page_t *p = (sc_page_t *)malloc(sizeof(sc_page_t));
    if (!p) {
        return NULL;
    }
    p->refcount = 1;
    if (src) {
        memcpy(p->bytes, src, SLIME_CKPT_PAGE_SIZE);
    } else {
        memset(p->bytes, 0, SLIME_CKPT_PAGE_SIZE);
    }
    return p;
}

static bool page_retain(sc_page_t *p) {
    if (!p) {
        return true;
    }
    if (p->refcount == SIZE_MAX) {
        return false;
    }
    p->refcount++;
    return true;
}

static void page_release(sc_page_t *p) {
    if (p && --p->refcount == 0) {
        free(p);
    }
}

slime_ckpt_ring_t *slime_ckpt_ring_create(size_t mem_len, size_t max_checkpoints) {
    if (mem_len > SIZE_MAX - (SLIME_CKPT_PAGE_SIZE - 1U)) {
        return NULL;
    }
    slime_ckpt_ring_t *r = (slime_ckpt_ring_t *)calloc(1, sizeof(slime_ckpt_ring_t));
    if (!r) {
        return NULL;
    }
    r->mem_len = mem_len;
    r->n_pages = (mem_len + SLIME_CKPT_PAGE_SIZE - 1U) / SLIME_CKPT_PAGE_SIZE;
    r->max_ckpts = max_checkpoints == 0 ? 16 : max_checkpoints;
    r->zero_page = page_alloc_copy(NULL);
    if (!r->zero_page) {
        free(r);
        return NULL;
    }
    if (r->n_pages > 0) {
        if (r->n_pages > SIZE_MAX / sizeof(sc_page_t *)) {
            page_release(r->zero_page);
            free(r);
            return NULL;
        }
        r->active_pages = (sc_page_t **)malloc(r->n_pages * sizeof(sc_page_t *));
        r->dirty_bits = (uint8_t *)calloc(r->n_pages, 1);
        if (!r->active_pages || !r->dirty_bits) {
            free(r->active_pages);
            free(r->dirty_bits);
            page_release(r->zero_page);
            free(r);
            return NULL;
        }
        for (size_t i = 0; i < r->n_pages; i++) {
            if (!page_retain(r->zero_page)) {
                slime_ckpt_ring_destroy(r);
                return NULL;
            }
            r->active_pages[i] = r->zero_page;
        }
    }
    r->snaps = (sc_snap_t *)calloc(r->max_ckpts, sizeof(sc_snap_t));
    if (!r->snaps) {
        slime_ckpt_ring_destroy(r);
        return NULL;
    }
    return r;
}

void slime_ckpt_ring_destroy(slime_ckpt_ring_t *ring) {
    if (!ring) {
        return;
    }
    if (ring->snaps) {
        for (size_t s = 0; s < ring->snaps_len; s++) {
            if (ring->snaps[s].pages) {
                for (size_t i = 0; i < ring->n_pages; i++) {
                    page_release(ring->snaps[s].pages[i]);
                }
                free(ring->snaps[s].pages);
            }
        }
        free(ring->snaps);
    }
    if (ring->active_pages) {
        for (size_t i = 0; i < ring->n_pages; i++) {
            page_release(ring->active_pages[i]);
        }
        free(ring->active_pages);
    }
    free(ring->dirty_bits);
    if (ring->log) {
        for (size_t i = 0; i < ring->log_len; i++) {
            free(ring->log[i].prev_bytes);
            free(ring->log[i].new_bytes);
        }
        free(ring->log);
    }
    page_release(ring->zero_page);
    free(ring);
}

bool slime_ckpt_read(const slime_ckpt_ring_t *ring, size_t addr, void *out, size_t len) {
    if (!ring || !out || addr > ring->mem_len || len > ring->mem_len - addr) {
        return false;
    }
    uint8_t *dst = (uint8_t *)out;
    size_t cur = addr, done = 0;
    while (done < len) {
        size_t pidx = cur / SLIME_CKPT_PAGE_SIZE;
        size_t off = cur % SLIME_CKPT_PAGE_SIZE;
        size_t take = SLIME_CKPT_PAGE_SIZE - off;
        if (take > len - done) {
            take = len - done;
        }
        memcpy(dst + done, ring->active_pages[pidx]->bytes + off, take);
        cur += take;
        done += take;
    }
    return true;
}

bool slime_ckpt_write(
    slime_ckpt_ring_t *ring,
    uint64_t step,
    uint32_t task_id,
    size_t addr,
    const void *data,
    size_t len,
    slime_ckpt_loc_t loc) {
    if (!ring || !data || addr > ring->mem_len || len > ring->mem_len - addr) {
        return false;
    }
    if (ring->log_len == ring->log_cap) {
        size_t nc = ring->log_cap == 0 ? 64 : (ring->log_cap > SIZE_MAX / 2 ? 0 : ring->log_cap * 2);
        if (nc == 0 || nc > SIZE_MAX / sizeof(sc_log_entry_t)) {
            return false;
        }
        sc_log_entry_t *nl = (sc_log_entry_t *)realloc(ring->log, nc * sizeof(sc_log_entry_t));
        if (!nl) {
            return false;
        }
        ring->log = nl;
        ring->log_cap = nc;
    }
    uint8_t *prev = len > 0 ? (uint8_t *)malloc(len) : NULL;
    uint8_t *copy = len > 0 ? (uint8_t *)malloc(len) : NULL;
    if (len > 0 && (!prev || !copy)) {
        free(prev);
        free(copy);
        return false;
    }
    if (len > 0) {
        (void)slime_ckpt_read(ring, addr, prev, len);
        memcpy(copy, data, len);
        /* Preflight all CoW page copies before mutating any active page slot. */
        size_t first_p = addr / SLIME_CKPT_PAGE_SIZE;
        size_t last_p = (addr + len - 1U) / SLIME_CKPT_PAGE_SIZE;
        size_t span = last_p - first_p + 1U;
        sc_page_t **staged = (sc_page_t **)calloc(span, sizeof(sc_page_t *));
        if (!staged) {
            free(prev);
            free(copy);
            return false;
        }
        for (size_t i = 0; i < span; i++) {
            sc_page_t *cur = ring->active_pages[first_p + i];
            if (cur->refcount > 1) {
                staged[i] = page_alloc_copy(cur->bytes);
                if (!staged[i]) {
                    for (size_t j = 0; j < i; j++) {
                        page_release(staged[j]);
                    }
                    free(staged);
                    free(prev);
                    free(copy);
                    return false;
                }
            }
        }
        for (size_t i = 0; i < span; i++) {
            if (staged[i]) {
                page_release(ring->active_pages[first_p + i]);
                ring->active_pages[first_p + i] = staged[i];
            }
        }
        free(staged);
    }

    const uint8_t *src = (const uint8_t *)data;
    size_t cur = addr, done = 0;
    while (done < len) {
        size_t pidx = cur / SLIME_CKPT_PAGE_SIZE;
        size_t off = cur % SLIME_CKPT_PAGE_SIZE;
        size_t take = SLIME_CKPT_PAGE_SIZE - off;
        if (take > len - done) {
            take = len - done;
        }
        memcpy(ring->active_pages[pidx]->bytes + off, src + done, take);
        ring->dirty_bits[pidx] = 1;
        cur += take;
        done += take;
    }

    sc_log_entry_t *e = &ring->log[ring->log_len++];
    e->step = step;
    e->task_id = task_id;
    e->addr = addr;
    e->len = len;
    e->prev_bytes = prev;
    e->new_bytes = copy;
    e->loc = loc;
    return true;
}

bool slime_ckpt_snapshot(slime_ckpt_ring_t *ring, uint64_t step) {
    if (!ring) {
        return false;
    }
    sc_page_t **table = NULL;
    if (ring->n_pages > 0) {
        if (ring->n_pages > SIZE_MAX / sizeof(sc_page_t *)) {
            return false;
        }
        table = (sc_page_t **)malloc(ring->n_pages * sizeof(sc_page_t *));
        if (!table) {
            return false;
        }
        for (size_t i = 0; i < ring->n_pages; i++) {
            if (!page_retain(ring->active_pages[i])) {
                for (size_t j = 0; j < i; j++) {
                    page_release(table[j]);
                }
                free(table);
                return false;
            }
            table[i] = ring->active_pages[i];
        }
    }
    size_t dirty = 0;
    for (size_t i = 0; i < ring->n_pages; i++) {
        if (ring->dirty_bits[i]) {
            dirty++;
            ring->dirty_bits[i] = 0;
        }
    }
    if (ring->snaps_len == ring->max_ckpts) {
        /* Evict oldest snapshot in ring order. */
        if (ring->snaps[0].pages) {
            for (size_t i = 0; i < ring->n_pages; i++) {
                page_release(ring->snaps[0].pages[i]);
            }
            free(ring->snaps[0].pages);
        }
        memmove(ring->snaps, ring->snaps + 1, (ring->max_ckpts - 1) * sizeof(sc_snap_t));
        ring->snaps_len--;
    }
    sc_snap_t *s = &ring->snaps[ring->snaps_len++];
    s->step = step;
    s->dirty_count = dirty;
    s->pages = table;
    ring->last_dirty_count = dirty;
    return true;
}

bool slime_ckpt_restore_for_step(slime_ckpt_ring_t *ring, uint64_t target_step, uint64_t *out_step) {
    if (!ring || ring->snaps_len == 0) {
        return false;
    }
    size_t best = 0;
    bool found = false;
    for (size_t i = 0; i < ring->snaps_len; i++) {
        if (ring->snaps[i].step <= target_step) {
            best = i;
            found = true;
        } else {
            break;
        }
    }
    if (!found) {
        best = 0;
    }
    const sc_snap_t *s = &ring->snaps[best];
    for (size_t i = 0; i < ring->n_pages; i++) {
        if (!page_retain(s->pages[i])) {
            return false;
        }
        page_release(ring->active_pages[i]);
        ring->active_pages[i] = s->pages[i];
        ring->dirty_bits[i] = 0;
    }
    if (out_step) {
        *out_step = s->step;
    }
    return true;
}

bool slime_ckpt_find_last_write(
    const slime_ckpt_ring_t *ring,
    size_t watch_addr,
    size_t watch_len,
    uint64_t at_step,
    slime_ckpt_provenance_t *out) {
    if (!ring || !out || watch_len == 0 || watch_len > SIZE_MAX - watch_addr) {
        return false;
    }
    memset(out, 0, sizeof(*out));
    size_t w_end = watch_addr + watch_len;
    for (size_t i = ring->log_len; i > 0; i--) {
        const sc_log_entry_t *e = &ring->log[i - 1];
        if (e->step > at_step || e->len == 0 || e->len > SIZE_MAX - e->addr) {
            continue;
        }
        size_t e_end = e->addr + e->len;
        if (e->len > 0 && e->addr < w_end && watch_addr < e_end) {
            size_t copy_len = e->len > sizeof(out->new_bytes) ? sizeof(out->new_bytes) : e->len;
            out->found = true;
            out->step = e->step;
            out->task_id = e->task_id;
            out->addr = e->addr;
            out->len = e->len;
            if (e->prev_bytes && copy_len > 0) {
                memcpy(out->prev_bytes, e->prev_bytes, copy_len);
            }
            if (e->new_bytes && copy_len > 0) {
                memcpy(out->new_bytes, e->new_bytes, copy_len);
            }
            out->loc = e->loc;
            return true;
        }
    }
    return false;
}

size_t slime_ckpt_count(const slime_ckpt_ring_t *ring) {
    return ring ? ring->snaps_len : 0;
}

size_t slime_ckpt_dirty_pages_last(const slime_ckpt_ring_t *ring) {
    return ring ? ring->last_dirty_count : 0;
}
