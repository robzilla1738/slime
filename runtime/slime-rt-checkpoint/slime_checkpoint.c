#include "slime_checkpoint.h"

#include <stdlib.h>
#include <string.h>

#define SC_CHUNK_PAGES 64U

typedef struct sc_page_t {
    size_t refcount;
    uint8_t bytes[SLIME_CKPT_PAGE_SIZE];
} sc_page_t;

typedef struct sc_chunk_t {
    size_t refcount;
    sc_page_t *pages[SC_CHUNK_PAGES];
} sc_chunk_t;

typedef struct sc_snap_t {
    uint64_t step;
    size_t dirty_count;
    sc_chunk_t **chunks; /* 2-level refcounted CoW chunk table */
} sc_snap_t;

typedef struct sc_log_entry_t {
    uint64_t step;
    uint32_t task_id;
    size_t addr, len;
    uint8_t *prev_bytes, *new_bytes;
    slime_ckpt_loc_t loc;
} sc_log_entry_t;

struct slime_ckpt_ring_t {
    size_t mem_len, n_pages, n_chunks, max_ckpts;
    sc_page_t *zero_page;
    sc_chunk_t *zero_chunk;
    sc_chunk_t **active_chunks;
    uint64_t *dirty_masks;
    size_t last_dirty_count;
    sc_snap_t *snaps;
    size_t snaps_len;
    sc_log_entry_t *log;
    size_t log_len, log_cap;
};

static size_t popcount64(uint64_t x) {
    size_t n = 0;
    for (; x; n++) x &= x - 1U;
    return n;
}

static sc_page_t *page_at(const slime_ckpt_ring_t *r, size_t pidx) {
    return r->active_chunks[pidx / SC_CHUNK_PAGES]->pages[pidx % SC_CHUNK_PAGES];
}

static sc_page_t *page_alloc_copy(const uint8_t *src) {
    sc_page_t *p = (sc_page_t *)malloc(sizeof(sc_page_t));
    if (!p) return NULL;
    p->refcount = 1;
    if (src) memcpy(p->bytes, src, SLIME_CKPT_PAGE_SIZE);
    else memset(p->bytes, 0, SLIME_CKPT_PAGE_SIZE);
    return p;
}

static bool page_retain(sc_page_t *p) {
    if (!p) return true;
    if (p->refcount == SIZE_MAX) return false;
    p->refcount++;
    return true;
}

static void page_release(sc_page_t *p) {
    if (p && --p->refcount == 0) free(p);
}

static bool chunk_retain(sc_chunk_t *c) {
    if (!c) return true;
    if (c->refcount == SIZE_MAX) return false;
    c->refcount++;
    return true;
}

static void chunk_release(sc_chunk_t *c) {
    if (c && --c->refcount == 0) {
        for (size_t i = 0; i < SC_CHUNK_PAGES; i++) page_release(c->pages[i]);
        free(c);
    }
}

static sc_chunk_t *chunk_alloc_fill(sc_page_t *const *pages, sc_page_t *fill) {
    sc_chunk_t *c = (sc_chunk_t *)malloc(sizeof(sc_chunk_t));
    if (!c) return NULL;
    c->refcount = 1;
    for (size_t i = 0; i < SC_CHUNK_PAGES; i++) {
        sc_page_t *p = pages ? pages[i] : fill;
        if (!page_retain(p)) {
            for (size_t j = 0; j < i; j++) page_release(c->pages[j]);
            free(c);
            return NULL;
        }
        c->pages[i] = p;
    }
    return c;
}

static void release_chunk_table(sc_chunk_t **chunks, size_t n_chunks) {
    if (!chunks) return;
    for (size_t i = 0; i < n_chunks; i++) chunk_release(chunks[i]);
    free(chunks);
}

/* Shared page-spanning copy helper; marks dirty bits when writing. */
static void rw_bytes(slime_ckpt_ring_t *r, size_t addr, uint8_t *buf, size_t len, bool write) {
    size_t cur = addr, done = 0;
    while (done < len) {
        size_t pidx = cur / SLIME_CKPT_PAGE_SIZE;
        size_t off = cur % SLIME_CKPT_PAGE_SIZE;
        size_t take = SLIME_CKPT_PAGE_SIZE - off;
        if (take > len - done) take = len - done;
        uint8_t *pbytes = page_at(r, pidx)->bytes + off;
        if (write) {
            memcpy(pbytes, buf + done, take);
            r->dirty_masks[pidx / SC_CHUNK_PAGES] |= (UINT64_C(1) << (pidx % SC_CHUNK_PAGES));
        } else {
            memcpy(buf + done, pbytes, take);
        }
        cur += take;
        done += take;
    }
}

slime_ckpt_ring_t *slime_ckpt_ring_create(size_t mem_len, size_t max_checkpoints) {
    if (mem_len > SIZE_MAX - (SLIME_CKPT_PAGE_SIZE - 1U)) return NULL;
    size_t n_pages = (mem_len + SLIME_CKPT_PAGE_SIZE - 1U) / SLIME_CKPT_PAGE_SIZE;
    if (n_pages > SIZE_MAX - (SC_CHUNK_PAGES - 1U)) return NULL;
    size_t n_chunks = (n_pages + SC_CHUNK_PAGES - 1U) / SC_CHUNK_PAGES;
    size_t max_ckpts = max_checkpoints == 0 ? 16 : max_checkpoints;
    if (n_chunks > SIZE_MAX / sizeof(sc_chunk_t *) || n_chunks > SIZE_MAX / sizeof(uint64_t) ||
        max_ckpts > SIZE_MAX / sizeof(sc_snap_t)) {
        return NULL;
    }
    slime_ckpt_ring_t *r = (slime_ckpt_ring_t *)calloc(1, sizeof(slime_ckpt_ring_t));
    if (!r) return NULL;
    r->mem_len = mem_len;
    r->n_pages = n_pages;
    r->n_chunks = n_chunks;
    r->max_ckpts = max_ckpts;
    r->zero_page = page_alloc_copy(NULL);
    r->zero_chunk = r->zero_page ? chunk_alloc_fill(NULL, r->zero_page) : NULL;
    r->snaps = (sc_snap_t *)calloc(max_ckpts, sizeof(sc_snap_t));
    if (!r->zero_page || !r->zero_chunk || !r->snaps) {
        slime_ckpt_ring_destroy(r);
        return NULL;
    }
    if (n_chunks > 0) {
        r->active_chunks = (sc_chunk_t **)calloc(n_chunks, sizeof(sc_chunk_t *));
        r->dirty_masks = (uint64_t *)calloc(n_chunks, sizeof(uint64_t));
        if (!r->active_chunks || !r->dirty_masks) {
            slime_ckpt_ring_destroy(r);
            return NULL;
        }
        for (size_t i = 0; i < n_chunks; i++) {
            if (!chunk_retain(r->zero_chunk)) {
                slime_ckpt_ring_destroy(r);
                return NULL;
            }
            r->active_chunks[i] = r->zero_chunk;
        }
    }
    return r;
}

void slime_ckpt_ring_destroy(slime_ckpt_ring_t *ring) {
    if (!ring) return;
    if (ring->snaps) {
        for (size_t s = 0; s < ring->snaps_len; s++) {
            release_chunk_table(ring->snaps[s].chunks, ring->n_chunks);
        }
        free(ring->snaps);
    }
    release_chunk_table(ring->active_chunks, ring->n_chunks);
    free(ring->dirty_masks);
    if (ring->log) {
        for (size_t i = 0; i < ring->log_len; i++) {
            free(ring->log[i].prev_bytes);
            free(ring->log[i].new_bytes);
        }
        free(ring->log);
    }
    chunk_release(ring->zero_chunk);
    page_release(ring->zero_page);
    free(ring);
}

bool slime_ckpt_read(const slime_ckpt_ring_t *ring, size_t addr, void *out, size_t len) {
    if (!ring || !out || addr > ring->mem_len || len > ring->mem_len - addr) return false;
    rw_bytes((slime_ckpt_ring_t *)ring, addr, (uint8_t *)out, len, false);
    return true;
}

static bool cow_stage_and_commit(slime_ckpt_ring_t *ring, size_t addr, size_t len) {
    size_t first_p = addr / SLIME_CKPT_PAGE_SIZE;
    size_t last_p = (addr + len - 1U) / SLIME_CKPT_PAGE_SIZE;
    size_t first_c = first_p / SC_CHUNK_PAGES;
    size_t cspan = (last_p / SC_CHUNK_PAGES) - first_c + 1U;
    size_t pspan = last_p - first_p + 1U;
    sc_chunk_t **staged_c = (sc_chunk_t **)calloc(cspan, sizeof(sc_chunk_t *));
    sc_page_t **staged_p = (sc_page_t **)calloc(pspan, sizeof(sc_page_t *));
    bool ok = staged_c && staged_p;
    for (size_t ci = 0; ok && ci < cspan; ci++) {
        sc_chunk_t *cur = ring->active_chunks[first_c + ci];
        if (cur->refcount > 1) ok = (staged_c[ci] = chunk_alloc_fill(cur->pages, NULL)) != NULL;
    }
    for (size_t pi = 0; ok && pi < pspan; pi++) {
        size_t pidx = first_p + pi;
        size_t ci = (pidx / SC_CHUNK_PAGES) - first_c;
        sc_chunk_t *base = staged_c[ci] ? staged_c[ci] : ring->active_chunks[first_c + ci];
        sc_page_t *cur = base->pages[pidx % SC_CHUNK_PAGES];
        if (cur->refcount > 1) ok = (staged_p[pi] = page_alloc_copy(cur->bytes)) != NULL;
    }
    if (!ok) {
        for (size_t pi = 0; staged_p && pi < pspan; pi++) page_release(staged_p[pi]);
        for (size_t ci = 0; staged_c && ci < cspan; ci++) chunk_release(staged_c[ci]);
        free(staged_p);
        free(staged_c);
        return false;
    }
    for (size_t ci = 0; ci < cspan; ci++) {
        if (staged_c[ci]) {
            chunk_release(ring->active_chunks[first_c + ci]);
            ring->active_chunks[first_c + ci] = staged_c[ci];
        }
    }
    for (size_t pi = 0; pi < pspan; pi++) {
        if (staged_p[pi]) {
            size_t pidx = first_p + pi;
            sc_chunk_t *c = ring->active_chunks[pidx / SC_CHUNK_PAGES];
            page_release(c->pages[pidx % SC_CHUNK_PAGES]);
            c->pages[pidx % SC_CHUNK_PAGES] = staged_p[pi];
        }
    }
    free(staged_p);
    free(staged_c);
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
    if (!ring || !data || addr > ring->mem_len || len > ring->mem_len - addr) return false;
    if (ring->log_len == ring->log_cap) {
        size_t nc = ring->log_cap == 0 ? 64 : (ring->log_cap > SIZE_MAX / 2 ? 0 : ring->log_cap * 2);
        if (nc == 0 || nc > SIZE_MAX / sizeof(sc_log_entry_t)) return false;
        sc_log_entry_t *nl = (sc_log_entry_t *)realloc(ring->log, nc * sizeof(sc_log_entry_t));
        if (!nl) return false;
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
        rw_bytes(ring, addr, prev, len, false);
        memcpy(copy, data, len);
        if (!cow_stage_and_commit(ring, addr, len)) {
            free(prev);
            free(copy);
            return false;
        }
        rw_bytes(ring, addr, copy, len, true);
    }
    ring->log[ring->log_len++] = (sc_log_entry_t){ step, task_id, addr, len, prev, copy, loc };
    return true;
}

bool slime_ckpt_snapshot(slime_ckpt_ring_t *ring, uint64_t step) {
    if (!ring) return false;
    sc_chunk_t **table = NULL;
    if (ring->n_chunks > 0) {
        table = (sc_chunk_t **)malloc(ring->n_chunks * sizeof(sc_chunk_t *));
        if (!table) return false;
        for (size_t i = 0; i < ring->n_chunks; i++) {
            if (!chunk_retain(ring->active_chunks[i])) {
                for (size_t j = 0; j < i; j++) chunk_release(table[j]);
                free(table);
                return false;
            }
            table[i] = ring->active_chunks[i];
        }
    }
    size_t dirty = 0;
    for (size_t i = 0; i < ring->n_chunks; i++) {
        if (ring->dirty_masks[i]) {
            dirty += popcount64(ring->dirty_masks[i]);
            ring->dirty_masks[i] = 0;
        }
    }
    if (ring->snaps_len == ring->max_ckpts) {
        release_chunk_table(ring->snaps[0].chunks, ring->n_chunks);
        if (ring->max_ckpts > 1) {
            memmove(ring->snaps, ring->snaps + 1, (ring->max_ckpts - 1) * sizeof(sc_snap_t));
        }
        ring->snaps_len--;
    }
    sc_snap_t *s = &ring->snaps[ring->snaps_len++];
    s->step = step;
    s->dirty_count = dirty;
    s->chunks = table;
    ring->last_dirty_count = dirty;
    return true;
}

bool slime_ckpt_restore_for_step(slime_ckpt_ring_t *ring, uint64_t target_step, uint64_t *out_step) {
    if (!ring || ring->snaps_len == 0) return false;
    size_t best = 0;
    bool found = false;
    for (size_t i = 0; i < ring->snaps_len; i++) {
        uint64_t st = ring->snaps[i].step;
        if (st <= target_step && (!found || st >= ring->snaps[best].step)) {
            best = i;
            found = true;
        }
    }
    if (!found) return false;
    const sc_snap_t *s = &ring->snaps[best];
    for (size_t i = 0; i < ring->n_chunks; i++) {
        if (ring->active_chunks[i] != s->chunks[i] && !chunk_retain(s->chunks[i])) {
            for (size_t j = 0; j < i; j++) {
                if (ring->active_chunks[j] != s->chunks[j]) chunk_release(s->chunks[j]);
            }
            return false;
        }
    }
    for (size_t i = 0; i < ring->n_chunks; i++) {
        if (ring->active_chunks[i] != s->chunks[i]) {
            chunk_release(ring->active_chunks[i]);
            ring->active_chunks[i] = s->chunks[i];
        }
        ring->dirty_masks[i] = 0;
    }
    if (out_step) *out_step = s->step;
    return true;
}

bool slime_ckpt_find_last_write(
    const slime_ckpt_ring_t *ring,
    size_t watch_addr,
    size_t watch_len,
    uint64_t at_step,
    slime_ckpt_provenance_t *out) {
    if (!ring || !out || watch_len == 0 || watch_len > SIZE_MAX - watch_addr) return false;
    memset(out, 0, sizeof(*out));
    size_t w_end = watch_addr + watch_len;
    for (size_t i = ring->log_len; i > 0; i--) {
        const sc_log_entry_t *e = &ring->log[i - 1];
        if (e->step > at_step || e->len == 0 || e->len > SIZE_MAX - e->addr) continue;
        if (e->addr < w_end && watch_addr < e->addr + e->len) {
            size_t copy_len = e->len > sizeof(out->new_bytes) ? sizeof(out->new_bytes) : e->len;
            out->found = true;
            out->step = e->step;
            out->task_id = e->task_id;
            out->addr = e->addr;
            out->len = e->len;
            if (e->prev_bytes && copy_len > 0) memcpy(out->prev_bytes, e->prev_bytes, copy_len);
            if (e->new_bytes && copy_len > 0) memcpy(out->new_bytes, e->new_bytes, copy_len);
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
