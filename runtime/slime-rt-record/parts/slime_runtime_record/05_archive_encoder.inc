
/* Count and publish under one directory lock shared by native writers.
 * Never evict existing evidence. No state file or cleanup job is needed. */
static int archive_name(const char *name) {
    const size_t suffix = sizeof(".slimerun") - 1u;
    size_t len = strlen(name);
    return len >= suffix && strcasecmp(name + len - suffix, ".slimerun") == 0;
}

static int publish_archive(const char *temp) {
    if (!s_retention_enabled) return rename(temp, s_out_path) == 0;
    if (!s_retention_limit || !archive_name(s_out_path)) return 0;

    char parent[sizeof(s_out_path)];
    strcpy(parent, s_out_path);
    char *slash = strrchr(parent, '/');
    if (slash) slash[1] = '\0';
    DIR *dir = opendir(slash ? parent : ".");
    if (!dir) return 0;
    int fd = dirfd(dir);
    int ok = 0;
    /* Avoid an unbounded wait at server shutdown, even on a busy directory. */
    for (int attempt = 0; attempt < 100; attempt++) {
        if (flock(fd, LOCK_EX | LOCK_NB) == 0) {
            size_t count = 0;
            struct dirent *entry;
            errno = 0;
            while ((entry = readdir(dir)) != NULL) {
                if (archive_name(entry->d_name) && ++count >= s_retention_limit) break;
                errno = 0;
            }
            /* A hard link publishes only if the requested name is fresh. */
            if (!entry && !errno && link(temp, s_out_path) == 0) {
                ok = 1;
                if (unlink(temp)) fputs("slime: recording temporary file remains\n", stderr);
            }
            break;
        }
        if (errno != EWOULDBLOCK && errno != EINTR) break;
        struct timespec delay = {0, 1000000};
        nanosleep(&delay, NULL);
    }
    closedir(dir);
    return ok;
}

typedef struct {
    char reason[64];
    char signal[32];
    int exit_code;
    uint32_t signal_count;
    uint32_t reload_count;
    uint8_t timed_out;
    uint64_t elapsed_ms;
    uint64_t limit_ms;
    uint64_t completed;
    uint64_t cancelled;
    uint8_t noted;
} rec_shutdown_t;

static int s_live_fd = -1;
static char s_live_path[sizeof(s_out_path) + sizeof(".live")];
static size_t s_live_frames_written = 0u;
static pthread_mutex_t s_shutdown_mu = PTHREAD_MUTEX_INITIALIZER;
static rec_shutdown_t s_shutdown = {"normal", "none", 0, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u};

static int open_temp_archive(const char *target, char *temp, size_t temp_cap) {
    int n = snprintf(temp, temp_cap, "%s.tmp.XXXXXX", target);
    if (n <= 0 || (size_t)n >= temp_cap) return -1;
    int fd = mkstemp(temp);
#ifdef FD_CLOEXEC
    if (fd >= 0) (void)fcntl(fd, F_SETFD, FD_CLOEXEC);
#endif
    return fd;
}

static int write_all_fd(int fd, const void *buf, size_t n) {
    const uint8_t *p = (const uint8_t *)buf;
    size_t done = 0u;
    while (done < n) {
        ssize_t w = write(fd, p + done, n - done);
        if (w < 0 && errno == EINTR) continue;
        if (w <= 0) return -1;
        done += (size_t)w;
    }
    return 0;
}

static void close_live_archive(int remove_file) {
    if (s_live_fd >= 0) {
        close(s_live_fd);
        s_live_fd = -1;
    }
    if (remove_file && s_live_path[0] != '\0') {
        unlink(s_live_path);
        s_live_path[0] = '\0';
    }
    s_live_frames_written = 0u;
}

static void make_slmrun02_prefix(uint8_t prefix[20], const char *hdr, size_t hlen) {
    memcpy(prefix, "SLMRUN02", 8); put_u32_le(prefix + 8, (uint32_t)hlen); put_u64_le(prefix + 12, fnv1a64((const uint8_t *)hdr, hlen));
}
static void make_slmrun02_fhdr(uint8_t fhdr[22], const rec_frame_t *fr) {
    put_u32_le(fhdr, (uint32_t)fr->len); put_u64_le(fhdr + 4, fr->seq); put_u16_le(fhdr + 12, fr->kind);
    put_u64_le(fhdr + 14, fnv1a64_update(fnv1a64(fhdr + 4, 10), (const uint8_t *)fr->json, fr->len));
}
#define REC_LIVE_BUF_BYTES (128u * 1024u)
static void append_live_frames_enc(void) {
    if (s_live_fd < 0 || s_live_frames_written >= s_frames_len) return;
    uint8_t *buf = (uint8_t *)malloc(REC_LIVE_BUF_BYTES), fhdr[22];
    size_t used = 0u, cap = REC_LIVE_BUF_BYTES - sizeof(fhdr);
    for (; s_live_fd >= 0 && s_live_frames_written < s_frames_len; s_live_frames_written++) {
        rec_frame_t *fr = &s_frames[s_live_frames_written]; make_slmrun02_fhdr(fhdr, fr);
        size_t need = sizeof(fhdr) + fr->len;
        if (buf && fr->len <= cap && need <= REC_LIVE_BUF_BYTES - used) {
            memcpy(buf + used, fhdr, sizeof(fhdr)); memcpy(buf + used + sizeof(fhdr), fr->json, fr->len); used += need; continue;
        }
        if (used && write_all_fd(s_live_fd, buf, used) != 0) { close_live_archive(0); break; }
        used = 0u;
        if (buf && fr->len <= cap) {
            memcpy(buf, fhdr, sizeof(fhdr)); memcpy(buf + sizeof(fhdr), fr->json, fr->len); used = need;
        } else if (write_all_fd(s_live_fd, fhdr, sizeof(fhdr)) != 0 || write_all_fd(s_live_fd, fr->json, fr->len) != 0) {
            close_live_archive(0); break;
        }
    }
    if (s_live_fd >= 0 && used && write_all_fd(s_live_fd, buf, used) != 0) close_live_archive(0);
    free(buf);
}

static char *build_slmrun02_header(int live, size_t *out_len) {
    rec_shutdown_t sh = {"unclean_exit_or_killed", "none", 137, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u};
    if (!live) {
        pthread_mutex_lock(&s_shutdown_mu);
        sh = s_shutdown;
        pthread_mutex_unlock(&s_shutdown_mu);
        if (sh.timed_out || strstr(sh.reason, "_twice") != NULL) mark_incomplete_locked(sh.reason, 0);
    }
    int complete = !live && s_rec_complete;
    const char *reason = live ? sh.reason : s_incomplete_reason;
    json_buf header = {0}, *hmem = &header;
    json_format(hmem,
        "{\"abi_version\":\"0.0.7-v1\",\"build_options\":\"record\",\"capability_grants\":[],"
        "\"cancelled_tasks\":%llu,\"complete\":%s,\"compiler_version\":\"" SLIME_COMPILER_VERSION "\","
        "\"completed_tasks\":%llu,\"dropped_bytes\":%llu,\"dropped_events\":%llu,"
        "\"excluded_requests\":0,\"exit_code\":%d,\"fidelity\":\"exact\",\"format_version\":2,"
        "\"handle_abi\":\"u64((generation_u32 << 32) | slot_u32)\",\"handler_fn\":\"main\","
        "\"incomplete_reason\":",
        (unsigned long long)sh.cancelled, complete ? "true" : "false", (unsigned long long)sh.completed,
        live ? 0ULL : (unsigned long long)atomic_load_explicit(&s_rec_dropped_bytes, memory_order_relaxed),
        live ? 0ULL : (unsigned long long)atomic_load_explicit(&s_rec_dropped_events, memory_order_relaxed),
        sh.exit_code);
    if (!complete && reason[0] != '\0') json_escape_append(hmem, reason, strlen(reason));
    else json_text(hmem, "null");
    json_format(hmem,
        ",\"package_sha256\":\"\",\"policy\":{\"mode\":\"%s\"},"
        "\"provider_id\":\"native_sqlite_v1\",\"readonly_digests\":{},\"redacted_fields\":[",
        (live || s_rec_mode == 2) ? "all" : "failed");
    if (!live) for (size_t i = 0; i < s_redacted_len; i++) {
        if (i > 0u) json_char(hmem, ',');
        json_escape_append(hmem, s_redacted_fields[i], strlen(s_redacted_fields[i]));
    }
    json_format(hmem, "],\"reload_count\":%u,\"schema_id\":\"%s\",\"schema_version\":1,\"seed\":0,"
        "\"shutdown_elapsed_ms\":%llu,\"shutdown_limit_ms\":%llu,\"shutdown_reason\":",
        (unsigned)sh.reload_count, (!live && s_saw_http) ? "native_http_sql_v1" : "native_v1",
        (unsigned long long)sh.elapsed_ms, (unsigned long long)sh.limit_ms);
    json_escape_append(hmem, sh.reason, strlen(sh.reason));
    json_kv_s(hmem, ",\"shutdown_signal\":", sh.signal, strlen(sh.signal));
    json_format(hmem, ",\"shutdown_timed_out\":%s,\"signal_count\":%u,\"source_sha256\":\"\"",
        sh.timed_out ? "true" : "false", (unsigned)sh.signal_count);
#ifdef SLIME_TARGET_TRIPLE
    if (SLIME_TARGET_TRIPLE[0]) json_kv_s(hmem, ",\"target_triple\":", SLIME_TARGET_TRIPLE, strlen(SLIME_TARGET_TRIPLE));
#endif
    json_char(hmem, '}');
    char *hdr = json_finish(hmem); *out_len = hmem->len;
    if (!hdr || hmem->len > UINT32_MAX) { free(hdr); return NULL; }
    return hdr;
}

static void init_live_archive_locked(void) {
    close_live_archive(0); s_live_path[0] = '\0';
    if (s_mm_base || s_rec_tier != 0 || s_rec_mode != 2 || s_retention_enabled) return;
    struct stat st;
    if (lstat(s_out_path, &st) == 0 && !S_ISREG(st.st_mode)) return;
    int lp = snprintf(s_live_path, sizeof(s_live_path), "%s.live", s_out_path);
    if (lp <= 0 || (size_t)lp >= sizeof(s_live_path)) { s_live_path[0] = '\0'; return; }
    size_t hlen = 0u; char *hdr = build_slmrun02_header(1, &hlen);
    if (!hdr) { s_live_path[0] = '\0'; return; }
    char temp[sizeof(s_live_path) + sizeof(".tmp.XXXXXX")];
    int fd = open_temp_archive(s_live_path, temp, sizeof(temp));
    if (fd < 0) { free(hdr); s_live_path[0] = '\0'; return; }
    uint8_t prefix[20]; make_slmrun02_prefix(prefix, hdr, hlen);
    int ok = (write_all_fd(fd, prefix, sizeof(prefix)) == 0 && write_all_fd(fd, hdr, hlen) == 0);
    free(hdr);
    if (!ok || rename(temp, s_live_path) != 0) { close(fd); unlink(temp); s_live_path[0] = '\0'; return; }
    s_live_fd = fd; s_live_frames_written = 0u;
}

static void flush_archive_locked(void) {
    close_live_archive(0);
    if (s_rec_flushed || !s_rec_enabled) return;
    s_rec_flushed = 1;
    if (s_mm_base) { mm_ring_close(); return; }
    if (s_rec_mode == 1 && !s_rec_failed) return;
    for (size_t i = 0; i < SLIME_REC_MAX_CONNS; ++i) {
        const rec_conn_t *c = &s_conns[i];
        if (c->ws[0].have || c->ws[1].have) mark_incomplete_locked("truncated_ws_frame", 0);
        if (c->overlapping_tail || (c->pipelined && c->active))
            mark_incomplete_locked("incomplete_http_pipeline", 0);
    }
    struct stat st;
    if (lstat(s_out_path, &st) == 0 && !S_ISREG(st.st_mode)) {
        fputs("slime: recording output must be a regular file\n", stderr); return;
    }
    size_t hlen = 0u; char *hdr = build_slmrun02_header(0, &hlen);
    if (!hdr) return;

    char temp[sizeof(s_out_path) + sizeof(".tmp.XXXXXX")];
    int fd = open_temp_archive(s_out_path, temp, sizeof(temp));
    FILE *fp = fd < 0 ? NULL : fdopen(fd, "wb");
    if (!fp) {
        if (fd >= 0) { close(fd); unlink(temp); }
        free(hdr);
        fputs("slime: cannot create recording\n", stderr);
        return;
    }

    int io_ok = 1; uint8_t prefix[20]; make_slmrun02_prefix(prefix, hdr, hlen);
    if (fwrite(prefix, 1, sizeof(prefix), fp) != sizeof(prefix) || fwrite(hdr, 1, hlen, fp) != hlen) io_ok = 0;
    free(hdr);
    for (size_t i = 0; i < s_frames_len && io_ok; i++) {
        rec_frame_t *fr = &s_frames[i]; uint8_t fhdr[22]; make_slmrun02_fhdr(fhdr, fr);
        if (fwrite(fhdr, 1, sizeof(fhdr), fp) != sizeof(fhdr) || fwrite(fr->json, 1, fr->len, fp) != fr->len) io_ok = 0;
    }
    if (fflush(fp) != 0) io_ok = 0;
    if (fclose(fp) != 0) io_ok = 0;
    if (!io_ok || !publish_archive(temp)) {
        unlink(temp);
        fputs(!s_retention_enabled ? "slime: cannot publish recording\n"
            : "slime: cannot retain recording, check max_retained and fresh .slimerun path\n", stderr);
    } else close_live_archive(1);
}

static void enc_net_accept(uint64_t handle, uint64_t ns);
static void enc_net_read(uint64_t handle, const uint8_t *buf, size_t n, uint64_t ns);
static void enc_net_write(uint64_t handle, const uint8_t *buf, size_t n, uint64_t ns);
static void enc_net_close(uint64_t handle, uint64_t ns);
#ifdef SLIME_CAP_DB_ACTIVE
static void enc_store_event(const rec_ev_hdr_t *h, const rec_store_meta_t *meta,
                            const uint8_t *payload, const char *detail);
static void enc_attach_db(uint64_t conn, int ok, uint64_t ns);
#endif

static void rec_push_slab_locked(rec_slab_t *s) {
    s->next = NULL;
    if (s_q_tail) s_q_tail->next = s;
    else s_q_head = s;
    s_q_tail = s;
    s_q_queued_bytes += s->used;
    if (s_q_queued_bytes >= s_q_watermark_bytes || s_q_flush_done < s_q_flush_req || s_q_stop) {
        if (!s_q_woken) {
            s_q_woken = 1;
            pthread_cond_signal(&s_q_not_empty);
        }
    }
}

static rec_slab_t *rec_ensure_cur_locked(size_t need) {
    for (;;) {
        if (!s_q_active) return NULL;
        if (s_q_cur) {
            if (s_q_cur->cap - s_q_cur->used >= need) return s_q_cur;
            if (s_q_cur->used > 0u) rec_push_slab_locked(s_q_cur);
            else {
                s_q_cur->next = s_q_free;
                s_q_free = s_q_cur;
            }
            s_q_cur = NULL;
        }
        if (s_q_free && s_q_free->cap >= need) {
            s_q_cur = s_q_free;
            s_q_free = s_q_cur->next;
            s_q_cur->next = NULL;
            s_q_cur->used = 0u;
            continue;
        }
        if (s_q_alloc_slabs < s_q_max_slabs) {
            size_t cap = need > REC_SLAB_BYTES ? need : REC_SLAB_BYTES;
            rec_slab_t *s = (rec_slab_t *)malloc(sizeof(rec_slab_t) + cap);
            if (s) {
                s->next = NULL;
                s->used = 0u;
                s->cap = cap;
                s->oversized = 0;
                s_q_alloc_slabs++;
                s_q_cur = s;
                continue;
            }
            if (s_q_alloc_slabs == 0u) {
                atomic_store_explicit(&s_rec_failed, 1, memory_order_relaxed);
                atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
                return NULL;
            }
        }
        if (!s_q_woken) {
            s_q_woken = 1;
            pthread_cond_signal(&s_q_not_empty);
        }
        pthread_cond_wait(&s_q_not_full, &s_q_mu);
    }
}

static void rec_write_ev_bytes(uint8_t *dst, uint8_t op, uint8_t flags, uint16_t event_kind,
                               uint64_t handle, uint64_t ns, const rec_store_meta_t *meta,
                               const void *p1, size_t len1, const void *p2, size_t len2) {
    rec_ev_hdr_t h = {op, flags, event_kind, (uint32_t)len1, (uint32_t)len2, 0u, handle, ns};
    memcpy(dst, &h, sizeof(h)); size_t off = sizeof(h);
    if (meta) { memcpy(dst + off, meta, sizeof(*meta)); off += sizeof(*meta); }
    if (len1 && p1) { memcpy(dst + off, p1, len1); off += len1; }
    if (len2 && p2) memcpy(dst + off, p2, len2);
}

#ifdef SLIME_RECORD_HEAP
static size_t rec_heap_batch_need(const rec_tls_t *t) {
    return (sizeof(rec_ev_hdr_t) * 2u + sizeof(rec_heap_summary_t)
            + (size_t)t->live_n * sizeof(rec_pin_slot_t) + 7u) & ~(size_t)7u;
}
static size_t rec_encode_heap_batch(rec_tls_t *t, uint8_t *dst) {
    rec_live_slot_t batch[REC_TLS_LIVE_MAX];
    rec_pin_slot_t pin[REC_TLS_LIVE_MAX];
    size_t pn = 0u, bn = rec_pack_live_split(t, batch, pin, &pn), used = 0u;
    if (bn || t->transient_allocs || t->local_peak) {
        rec_heap_summary_t sum = {t->local_peak, t->transient_allocs, t->transient_bytes.hi, t->transient_bytes.lo};
        rec_ev_hdr_t h = {.op = REC_OP_HEAP_BATCH, .len1 = (uint32_t)sizeof(sum), .len2 = (uint32_t)(bn * sizeof(batch[0]))};
        memcpy(dst, &h, sizeof(h));
        memcpy(dst + sizeof(h), &sum, sizeof(sum));
        if (bn) memcpy(dst + sizeof(h) + sizeof(sum), batch, h.len2);
        used = (sizeof(h) + sizeof(sum) + h.len2 + 7u) & ~(size_t)7u;
    }
    if (pn) {
        rec_ev_hdr_t hp = {.op = REC_OP_HEAP_PIN, .len1 = (uint32_t)(pn * sizeof(pin[0])), .handle = t->tid};
        memcpy(dst + used, &hp, sizeof(hp));
        memcpy(dst + used + sizeof(hp), pin, hp.len1);
        used += (sizeof(hp) + hp.len1 + 7u) & ~(size_t)7u;
    }
    t->cur_cnt = 0u; t->local_live = t->local_peak = t->transient_allocs = 0u;
    t->transient_bytes = (rec_u128_t){0u, 0u}; rec_clear_last_fg(t); t->sync_gen++;
    return used;
}
#endif

static int rec_stage_heap_mark_extra(rec_tls_t *t, size_t extra) {
#ifdef SLIME_RECORD_HEAP
    size_t avail = REC_TLS_RAW_BYTES - t->raw_used;
    if (!t->cur_cnt && !t->transient_allocs && !t->local_peak) return extra <= avail;
    size_t need = sizeof(rec_ev_hdr_t) + sizeof(rec_heap_mark_t);
    if (need > avail || extra > avail - need) return 0;
    rec_ev_hdr_t h = {.op = REC_OP_HEAP_MARK, .len1 = (uint32_t)sizeof(rec_heap_mark_t), .handle = t->tid, .ns = t->sync_gen};
    rec_heap_mark_t m = {t->local_peak, t->local_live, t->transient_allocs,
                         t->transient_bytes.hi, t->transient_bytes.lo, t->cur_cnt};
    rec_clear_last_fg(t);
    memcpy(t->raw->data + t->raw_used, &h, sizeof(h));
    memcpy(t->raw->data + t->raw_used + sizeof(h), &m, sizeof(m));
    t->raw_used += need;
    if (t->cur_cnt) t->sync_gen++;
    t->cur_cnt = 0u; t->local_live = t->local_peak = t->transient_allocs = 0u;
    t->transient_bytes = (rec_u128_t){0u, 0u};
    return 1;
#else
    return extra <= REC_TLS_RAW_BYTES - t->raw_used;
#endif
}

/* Flush any staged TLS raw events, optional TLS heap batch, and deferred frees
 * into the global FIFO queue in exact causal order. Caller holds s_q_mu and
 * must free out_free[0..*out_free_n-1] strictly after unlocking s_q_mu. */
static void rec_flush_tls_locked(rec_tls_t *t, void ***out_free, uint32_t *out_free_n, int flush_heap) {
    *out_free = NULL;
    *out_free_n = 0u;
    if (!t || (!t->raw_used && !(flush_heap && rec_tls_has_heap(t)) && !rec_tls_has_free_q(t))) return;
#ifdef SLIME_RECORD_HEAP
    uint32_t fn = t->free_n;
    if (fn != 0u && t->free_q) { *out_free = t->free_q; *out_free_n = fn; t->free_q = NULL; t->free_n = 0u; }
#else
    (void)out_free;
#endif
    if (!s_q_active || t->epoch != atomic_load_explicit(&s_q_epoch, memory_order_relaxed)) {
        t->raw_used = 0u; t->last_fg_off = SIZE_MAX;
        if (flush_heap) rec_tls_reset_heap(t);
        return;
    }
    if (t->raw_used != 0u) {
        rec_clear_last_fg(t);
        if (t->raw_used >= REC_SLAB_BYTES / 2u && (!s_q_cur || s_q_cur->cap - s_q_cur->used < t->raw_used)) {
            rec_slab_t *rep = (s_q_free && s_q_free->cap == REC_TLS_RAW_BYTES) ? s_q_free
                : (s_q_alloc_slabs < s_q_max_slabs ? rec_tls_alloc_slab() : NULL);
            if (rep) {
                if (rep == s_q_free) s_q_free = rep->next;
                else s_q_alloc_slabs++;
                if (s_q_cur && s_q_cur->used > 0u) { rec_push_slab_locked(s_q_cur); s_q_cur = NULL; }
                rep->next = NULL; rep->used = 0u;
                t->raw->used = t->raw_used; t->raw->next = NULL; t->raw->oversized = 0;
                rec_push_slab_locked(t->raw);
                t->raw = rep; t->raw_used = 0u; t->last_fg_off = SIZE_MAX;
                goto maybe_heap;
            }
        }
        rec_slab_t *cur = rec_ensure_cur_locked(t->raw_used);
        if (cur) { memcpy(cur->data + cur->used, t->raw->data, t->raw_used); cur->used += t->raw_used; }
        t->raw_used = 0u; t->last_fg_off = SIZE_MAX;
    }
maybe_heap:
#ifdef SLIME_RECORD_HEAP
    if (flush_heap && rec_tls_has_heap(t)) {
        rec_slab_t *cur = rec_ensure_cur_locked(rec_heap_batch_need(t));
        if (cur) cur->used += rec_encode_heap_batch(t, cur->data + cur->used);
        else rec_tls_reset_heap(t);
    }
#else
    (void)flush_heap;
#endif
}
static void rec_flush_release(rec_tls_t *t, int flush_heap) {
    void **to_free = NULL; uint32_t free_n = 0u;
    pthread_mutex_lock(&s_q_mu); rec_flush_tls_locked(t, &to_free, &free_n, flush_heap); pthread_mutex_unlock(&s_q_mu);
    rec_release_free_q(to_free, free_n);
}

/* Try staging pending TLS heap ops into t->raw (reserving `extra` trailing bytes)
 * so causal order is preserved without acquiring s_q_mu. Returns 0 if t->raw lacks space. */
static int rec_stage_heap_in_tls_extra(rec_tls_t *t, size_t extra) {
#ifdef SLIME_RECORD_HEAP
    size_t avail = REC_TLS_RAW_BYTES - t->raw_used;
    if (!rec_tls_has_heap(t)) return extra <= avail;
    size_t need = rec_heap_batch_need(t);
    if (need > avail || extra > avail - need) return 0;
    t->raw_used += rec_encode_heap_batch(t, t->raw->data + t->raw_used);
    return 1;
#else
    return extra <= REC_TLS_RAW_BYTES - t->raw_used;
#endif
}

static void rec_enqueue(
    uint8_t op, uint8_t flags, uint16_t event_kind, uint64_t handle, uint64_t ns,
    const rec_store_meta_t *meta, const void *p1, size_t len1, const void *p2, size_t len2) {
    size_t msz = meta ? sizeof(*meta) : 0u;
    size_t need = 0u;
    if (op != REC_OP_NONE) {
        size_t base = sizeof(rec_ev_hdr_t) + msz;
        if (len1 > UINT32_MAX || len2 > UINT32_MAX ||
            len1 > SIZE_MAX - base || len2 > SIZE_MAX - (base + len1) ||
            base + len1 + len2 > SIZE_MAX - 7u ||
            ((base + len1 + len2 + 7u) & ~(size_t)7u) > SIZE_MAX - sizeof(rec_slab_t)) {
            atomic_store_explicit(&s_rec_failed, 1, memory_order_relaxed);
            atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
            return;
        }
        need = (base + len1 + len2 + 7u) & ~(size_t)7u;
    }
    /* Fast TLS staging for ordinary request/DB events including NET_CLOSE;
     * flush immediately on explicit syncs, cross-thread-ordering frees,
     * DB attach, DbConn/DbStmt close (so pooled workers cannot strand close
     * events across exit()), finish, invalidation, or events > 32 KiB TLS raw.
     * Keep t->live intact across DB/copy/accept/close events so request-scoped
     * alloc+free pairs cancel in TLS without triggering REC_OP_FREE locks. */
    int force_flush = (op == REC_OP_NONE || op == REC_OP_FREE ||
                       op == REC_OP_ATTACH_DB || op == REC_OP_FINISH ||
                       op == REC_OP_HEAP_INVALID || need > REC_TLS_RAW_BYTES ||
                       (op == REC_OP_STORE && event_kind == SLIME_EV_HANDLE_CLOSE &&
                        meta && meta->stmt == 0u && meta->tx == 0u));
    int need_heap_mark = (op == REC_OP_NET_READ || op == REC_OP_NET_WRITE);
    if (!force_flush) {
        uint64_t epoch = atomic_load_explicit(&s_q_epoch, memory_order_acquire);
        rec_tls_t *t = rec_tls_ensure(epoch);
        if (t && !t->raw) t->raw = rec_tls_alloc_slab();
        if (t && t->raw && (!need_heap_mark ? (need <= REC_TLS_RAW_BYTES - t->raw_used)
                                            : rec_stage_heap_mark_extra(t, need))) {
            rec_clear_last_fg(t);
            rec_write_ev_bytes(t->raw->data + t->raw_used, op, flags, event_kind, handle, ns, meta, p1, len1, p2, len2);
            t->raw_used += need;
            return;
        }
    }
    rec_slab_t *big = NULL;
    if (need > REC_SLAB_BYTES) {
        big = (rec_slab_t *)malloc(sizeof(rec_slab_t) + need);
        if (!big) {
            atomic_store_explicit(&s_rec_failed, 1, memory_order_relaxed);
            atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
            return;
        }
        big->next = NULL;
        big->used = need;
        big->cap = need;
        big->oversized = 1;
        rec_write_ev_bytes(big->data, op, flags, event_kind, handle, ns, meta, p1, len1, p2, len2);
    }
    rec_tls_t *t = s_tls_ptr;
    int flush_heap = force_flush;
    if (flush_heap && t && t->raw && t->epoch == atomic_load_explicit(&s_q_epoch, memory_order_relaxed))
        (void)rec_stage_heap_in_tls_extra(t, 0u);
    else if (!flush_heap && need_heap_mark && t && t->epoch == atomic_load_explicit(&s_q_epoch, memory_order_relaxed))
        if (!t->raw || !rec_stage_heap_mark_extra(t, 0u)) flush_heap = 1;
    void **to_free = NULL; uint32_t free_n = 0u;
    pthread_mutex_lock(&s_q_mu);
    rec_flush_tls_locked(t, &to_free, &free_n, flush_heap);
    if (!s_q_active) {
        pthread_mutex_unlock(&s_q_mu); rec_release_free_q(to_free, free_n); free(big); return;
    }
    if (big) {
        if (s_q_cur && s_q_cur->used > 0u) { rec_push_slab_locked(s_q_cur); s_q_cur = NULL; }
        rec_push_slab_locked(big);
    } else if (need > 0u) {
        rec_slab_t *cur = rec_ensure_cur_locked(need);
        if (cur) { rec_write_ev_bytes(cur->data + cur->used, op, flags, event_kind, handle, ns, meta, p1, len1, p2, len2); cur->used += need; }
    }
    pthread_mutex_unlock(&s_q_mu);
    rec_release_free_q(to_free, free_n);
}

static void rec_drain_encoder(void) {
    rec_tls_t *t = s_tls_ptr;
    rec_flush_drops_tls(t);
    if (rec_tls_has_any(t)) {
        rec_enqueue(REC_OP_NONE, 0u, 0u, 0u, 0u, NULL, NULL, 0u, NULL, 0u);
    }
    pthread_mutex_lock(&s_q_mu);
    if (!s_enc_running || !s_q_active) {
        pthread_mutex_unlock(&s_q_mu);
        return;
    }
    if (s_q_cur && s_q_cur->used > 0u) {
        rec_push_slab_locked(s_q_cur);
        s_q_cur = NULL;
    }
    uint64_t target = ++s_q_flush_req;
    s_q_woken = 1;
    pthread_cond_signal(&s_q_not_empty);
    while (s_q_flush_done < target && s_q_active) {
        pthread_cond_wait(&s_q_flush_cv, &s_q_mu);
    }
    pthread_mutex_unlock(&s_q_mu);
}

static void enc_process_slab(const rec_slab_t *s) {
    size_t pos = 0u;
    while (pos < s->used) {
        rec_ev_hdr_t h;
        memcpy(&h, s->data + pos, sizeof(h));
        size_t off = pos + sizeof(h);
        size_t msz = (h.op == REC_OP_STORE) ? sizeof(rec_store_meta_t) : 0u;
        size_t total = (sizeof(h) + msz + h.len1 + h.len2 + 7u) & ~(size_t)7u;
        const uint8_t *p = s->data + off;
        switch (h.op) {
#ifdef SLIME_RECORD_HEAP
            case REC_OP_HEAP_BATCH: {
                rec_heap_summary_t sum;
                memcpy(&sum, p, sizeof(sum));
                size_t cnt = h.len2 / sizeof(rec_live_slot_t);
                const rec_live_slot_t *live = cnt ? (const rec_live_slot_t *)(p + sizeof(sum)) : NULL;
                enc_heap_batch(&sum, live, cnt);
                break;
            }
            case REC_OP_HEAP_MARK: {
                rec_heap_mark_t m; memcpy(&m, p, sizeof(m)); enc_heap_mark(h.handle, h.ns, &m); break;
            }
            case REC_OP_FREE_GEN: {
                rec_free_gen_t fg; memcpy(&fg, p, sizeof(fg)); enc_free_gen(h.handle, h.ns, &fg); break;
            }
            case REC_OP_HEAP_PIN:
                enc_heap_pin(h.handle, (const rec_pin_slot_t *)p, h.len1 / sizeof(rec_pin_slot_t));
                break;
            case REC_OP_FREE:
                enc_free((const void *)(uintptr_t)h.handle);
                break;
            case REC_OP_HEAP_INVALID:
                enc_heap_invalidate_locked();
                break;
            case REC_OP_HTTP_COPY:
                enc_http_copy_batch(h.handle, h.ns);
                break;
#endif
            case REC_OP_NET_ACCEPT:
                enc_net_accept(h.handle, h.ns);
                break;
            case REC_OP_NET_READ:
                enc_net_read(h.handle, h.len1 ? p : NULL, h.len1, h.ns);
                break;
            case REC_OP_NET_WRITE:
                enc_net_write(h.handle, p, h.len1, h.ns);
                break;
            case REC_OP_NET_CLOSE:
                enc_net_close(h.handle, h.ns);
                break;
#ifdef SLIME_CAP_DB_ACTIVE
            case REC_OP_STORE: {
                rec_store_meta_t meta;
                memcpy(&meta, p, sizeof(meta));
                if (s_rec_tier == 1 && meta.db_err == 0 && !(h.flags & 0x10u) &&
                    (h.flags & 0x0fu) != SLIME_DB_OUTCOME_UNCERTAIN) {
                    int skip = ((h.event_kind == SLIME_EV_TX_PRESTATE || h.event_kind == SLIME_EV_TX_COMMIT_INTENT)
                        && ((s_mm_snap_n++ & 255u) != 0u))
                        || h.event_kind == SLIME_EV_CAP_CALL
                        || ((h.event_kind == SLIME_EV_HANDLE_OPEN || h.event_kind == SLIME_EV_HANDLE_CLOSE)
                            && (meta.stmt != 0u || meta.tx != 0u));
                    if (skip) {
                        uint64_t sq = s_rec_seq++, fb = (uint64_t)(h.len1 + h.len2 + 22u);
                        if (s_mm_base) mm_note_drop(1u, fb, sq, sq, "flight_history_filtered");
                        else { mark_incomplete_locked("flight_history_filtered", 0); add_drops(1u, fb); }
                        break;
                    }
                }
                const uint8_t *payload = h.len1 ? (p + sizeof(meta)) : NULL;
                const char *detail = h.len2 ? (const char *)(p + sizeof(meta) + h.len1) : NULL;
                enc_store_event(&h, &meta, payload, detail);
                break;
            }
            case REC_OP_ATTACH_DB:
                enc_attach_db(h.handle, (int)h.flags, h.ns);
                break;
#endif
            case REC_OP_FINISH:
                flush_archive_locked();
                break;
            default:
                break;
        }
        pos += total;
    }
    append_live_frames_enc();
    if (s_mm_base) mm_ring_flush();
}

static void *encoder_main(void *arg) {
    (void)arg;
    for (;;) {
        pthread_mutex_lock(&s_q_mu);
        while ((!s_q_head || (!s_q_woken && s_q_queued_bytes < s_q_watermark_bytes))
               && !s_q_stop && s_q_flush_done >= s_q_flush_req) {
            if (s_mm_base) {
                struct timespec ts;
                clock_gettime(CLOCK_REALTIME, &ts);
                ts.tv_nsec += 50000000L;
                if (ts.tv_nsec >= 1000000000L) { ts.tv_sec += 1; ts.tv_nsec -= 1000000000L; }
                int rc = pthread_cond_timedwait(&s_q_not_empty, &s_q_mu, &ts);
                if (rc == ETIMEDOUT) {
                    if (!s_q_head && s_q_cur && s_q_cur->used > 0u) { rec_push_slab_locked(s_q_cur); s_q_cur = NULL; }
                    if (s_q_head) { s_q_woken = 1; break; }
                }
            } else {
                pthread_cond_wait(&s_q_not_empty, &s_q_mu);
            }
        }
        if (s_q_head) {
            rec_slab_t *s = s_q_head;
            s_q_head = s->next;
            if (!s_q_head) {
                s_q_tail = NULL;
                s_q_woken = 0;
            }
            if (s_q_queued_bytes >= s->used) s_q_queued_bytes -= s->used;
            else s_q_queued_bytes = 0u;
            pthread_mutex_unlock(&s_q_mu);
            enc_process_slab(s);
            if (s->oversized) {
                free(s);
            } else {
                pthread_mutex_lock(&s_q_mu);
                s->next = s_q_free;
                s->used = 0u;
                s_q_free = s;
                /* Broadcast so all blocked producers re-check s_q_cur/s_q_free;
                 * a single signal can leave peers stranded if the woken thread
                 * finishes without refilling the slab. */
                pthread_cond_broadcast(&s_q_not_full);
                pthread_mutex_unlock(&s_q_mu);
            }
            continue;
        }
        if (s_q_flush_done < s_q_flush_req || s_q_stop) {
            if (s_q_cur && s_q_cur->used > 0u) { rec_push_slab_locked(s_q_cur); s_q_cur = NULL; pthread_mutex_unlock(&s_q_mu); continue; }
            if (s_q_flush_done < s_q_flush_req) { s_q_flush_done = s_q_flush_req; pthread_cond_broadcast(&s_q_flush_cv); pthread_mutex_unlock(&s_q_mu); continue; }
            pthread_mutex_unlock(&s_q_mu); break;
        }
        pthread_mutex_unlock(&s_q_mu);
    }
    flush_archive_locked();
    return NULL;
}

static void free_slab_list(rec_slab_t *s) { while (s) { rec_slab_t *n = s->next; free(s); s = n; } }

static void on_exit_flush(void) {
    pthread_mutex_lock(&s_life_mu);
    if (!s_enc_running && !s_rec_enabled && !s_frames && !s_tail.data) {
        pthread_mutex_unlock(&s_life_mu);
        return;
    }
    atomic_store_explicit(&slime_record_enabled, 0, memory_order_seq_cst);
    atomic_store_explicit(&slime_record_events_active, 0, memory_order_seq_cst);
    atomic_store_explicit(&slime_record_heap_active, 0, memory_order_seq_cst);
    rec_tls_t *t = s_tls_ptr;
    rec_flush_drops_tls(t);
    if (s_enc_running) {
        void **to_free = NULL; uint32_t free_n = 0u;
        pthread_mutex_lock(&s_q_mu);
        rec_flush_tls_locked(t, &to_free, &free_n, 1);
        s_q_active = 0; s_q_stop = 1; s_q_woken = 1;
        pthread_cond_broadcast(&s_q_not_empty); pthread_cond_broadcast(&s_q_not_full); pthread_cond_broadcast(&s_q_flush_cv);
        pthread_mutex_unlock(&s_q_mu);
        rec_release_free_q(to_free, free_n);
        (void)pthread_join(s_enc_thread, NULL); s_enc_running = 0;
    } else {
        if (rec_tls_has_free_q(t)) rec_flush_release(t, 1);
        flush_archive_locked();
    }

    pthread_mutex_lock(&s_pub_mu);
#ifdef SLIME_CAP_DB_ACTIVE
    s_pub_active = 0;
#endif
    clear_strings_raw(&s_extra_deny, &s_extra_deny_len, &s_extra_deny_cap);
    clear_deny_matcher(&s_deny_matcher);
    memset(s_public_labels_cold, 0, sizeof(s_public_labels_cold));
    pthread_mutex_unlock(&s_pub_mu);

    s_tail = (json_buf){0};
    for (size_t i = 0; i < s_frames_len; i++)
        if (!s_frames[i].borrowed) free(s_frames[i].json);
    clear_strings_raw(&s_redacted_fields, &s_redacted_len, &s_redacted_cap);
#ifdef SLIME_CAP_DB_ACTIVE
    clear_prefixes_locked();
#endif
    free(s_frames); s_frames = NULL; s_frames_len = s_frames_cap = 0u;
    for (size_t i = 0; i < SLIME_REC_MAX_CONNS; i++) { free(s_conns[i].rx.data); free(s_conns[i].tx.data); memset(&s_conns[i], 0, sizeof(s_conns[i])); }
#ifdef SLIME_RECORD_HEAP
    s_window_count = 0; heap_clear_locked();
#endif
    free_slab_list(s_q_free); free_slab_list(s_q_cur); free_slab_list(s_q_head);
    s_q_free = s_q_cur = s_q_head = s_q_tail = NULL;
    s_q_alloc_slabs = s_q_queued_bytes = 0u; s_q_woken = s_rec_enabled = 0;
    mm_ring_close();
    close_live_archive(0);
    pthread_mutex_unlock(&s_life_mu);
}

static void register_atexit_once(void) {
    atexit(on_exit_flush);
}
