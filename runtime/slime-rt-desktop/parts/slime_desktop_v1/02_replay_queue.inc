
/* ---------- Recording & Replay Queue ---------- */

static int rec_append(slime_desktop_v1_t *ctx, const uint8_t *data, size_t n) {
    if (!ctx->recording) return 0;
    if (n > MAX_REC_BYTES || ctx->rec_len > MAX_REC_BYTES - n) return -1;
    if (ctx->rec_len + n > ctx->rec_cap) {
        size_t nc = ctx->rec_cap ? ctx->rec_cap * 2u : 4096u;
        while (nc < ctx->rec_len + n) nc *= 2u;
        uint8_t *nb = (uint8_t *)realloc(ctx->rec_buf, nc);
        if (!nb) return -1;
        ctx->rec_buf = nb;
        ctx->rec_cap = nc;
    }
    memcpy(ctx->rec_buf + ctx->rec_len, data, n);
    ctx->rec_len += n;
    return 0;
}

static void record_event_if_on(slime_desktop_v1_t *ctx, const slime_desktop_event_t *ev) {
    if (!ctx->recording || !ev || ev->kind == SLIME_DESKTOP_EV_NONE) return;
    (void)rec_append(ctx, (const uint8_t *)ev, sizeof(*ev));
}

static int queue_room(const slime_desktop_v1_t *ctx, size_t count) {
    return count <= SLIME_DESKTOP_QUEUE_MAX && ctx->q_len <= SLIME_DESKTOP_QUEUE_MAX - count;
}

/* Returns 0 on success, -1 on OOM, -2 when bounded queue is full (never drops/reorders edits). */
static int queue_push(slime_desktop_v1_t *ctx, const slime_desktop_event_t *ev) {
    if (ev->kind == SLIME_DESKTOP_EV_MOUSE_MOVE && ctx->q_len > 0u) {
        size_t tail = (ctx->q_head + ctx->q_len - 1u) % ctx->q_cap;
        if (ctx->queue[tail].kind == SLIME_DESKTOP_EV_MOUSE_MOVE) {
            ctx->queue[tail].x = ev->x;
            ctx->queue[tail].y = ev->y;
            ctx->queue[tail].dx += ev->dx;
            ctx->queue[tail].dy += ev->dy;
            ctx->q_coalesced++;
            return 0;
        }
    }
    if (!queue_room(ctx, 1u)) { ctx->q_rejected++; return -2; }
    if (ctx->q_len == ctx->q_cap) {
        size_t nc = ctx->q_cap ? ctx->q_cap * 2u : 64u;
        if (nc > SLIME_DESKTOP_QUEUE_MAX) nc = SLIME_DESKTOP_QUEUE_MAX;
        slime_desktop_event_t *nq = (slime_desktop_event_t *)calloc(nc, sizeof(*nq));
        if (!nq) return -1;
        for (size_t i = 0; i < ctx->q_len; i++) nq[i] = ctx->queue[(ctx->q_head + i) % ctx->q_cap];
        free(ctx->queue);
        ctx->queue = nq;
        ctx->q_head = 0;
        ctx->q_cap = nc;
    }
    ctx->queue[(ctx->q_head + ctx->q_len) % ctx->q_cap] = *ev;
    ctx->q_len++;
    if (ctx->q_len > ctx->q_high_water) ctx->q_high_water = (uint32_t)ctx->q_len;
    return 0;
}

static int queue_pop(slime_desktop_v1_t *ctx, slime_desktop_event_t *out) {
    if (ctx->q_len == 0) return 0;
    *out = ctx->queue[ctx->q_head];
    ctx->q_head = (ctx->q_head + 1u) % ctx->q_cap;
    ctx->q_len--;
    return 1;
}
