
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

static int s_live_fd = -1;
static char s_live_path[sizeof(s_out_path) + sizeof(".live")];
static size_t s_live_frames_written = 0u;
static pthread_mutex_t s_shutdown_mu = PTHREAD_MUTEX_INITIALIZER;
static char s_shutdown_reason[64] = "normal";
static char s_shutdown_signal[32] = "none";
static int s_exit_code = 0;
static uint32_t s_signal_count = 0u;
static uint32_t s_reload_count = 0u;
static uint8_t s_shutdown_timed_out = 0u;
static uint64_t s_shutdown_elapsed_ms = 0u;
static uint64_t s_shutdown_limit_ms = 0u;
static uint64_t s_shutdown_completed = 0u;
static uint64_t s_shutdown_cancelled = 0u;
static uint8_t s_shutdown_noted = 0u;

static int write_all_fd(int fd, const void *buf, size_t n) {
    const uint8_t *p = (const uint8_t *)buf;
    size_t done = 0u;
    while (done < n) {
        ssize_t w = write(fd, p + done, n - done);
        if (w < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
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

static void append_live_frames_enc(void) {
    if (s_live_fd < 0 || s_frames_len <= s_live_frames_written) return;
    while (s_live_frames_written < s_frames_len) {
        rec_frame_t *fr = &s_frames[s_live_frames_written];
        uint8_t fhdr[22];
        put_u32_le(fhdr, (uint32_t)fr->len);
        put_u64_le(fhdr + 4, fr->seq);
        put_u16_le(fhdr + 12, fr->kind);
        uint64_t csum = fnv1a64(fhdr + 4, 10);
        csum = fnv1a64_update(csum, (const uint8_t *)fr->json, fr->len);
        put_u64_le(fhdr + 14, csum);
        if (write_all_fd(s_live_fd, fhdr, sizeof(fhdr)) != 0 ||
            write_all_fd(s_live_fd, fr->json, fr->len) != 0) {
            close_live_archive(0);
            return;
        }
        s_live_frames_written++;
    }
}

static void init_live_archive_locked(void) {
    close_live_archive(0);
    s_live_path[0] = '\0';
    if (s_mm_base || s_rec_tier != 0 || s_rec_mode != 2 || s_retention_enabled) return;
    struct stat st;
    if (lstat(s_out_path, &st) == 0 && !S_ISREG(st.st_mode)) return;
    /* Write crash-readable checkpoint to <out>.live so SIGKILL never leaves
     * zero trace while preserving atomic non-clobbering publish of <out>. */
    int lp = snprintf(s_live_path, sizeof(s_live_path), "%s.live", s_out_path);
    if (lp <= 0 || (size_t)lp >= sizeof(s_live_path)) {
        s_live_path[0] = '\0';
        return;
    }

    json_buf header = {0}, *hmem = &header;
    json_format(hmem,
        "{\"abi_version\":\"0.0.7-v1\",\"build_options\":\"record\",\"capability_grants\":[],"
        "\"cancelled_tasks\":0,\"complete\":false,\"compiler_version\":\"" SLIME_COMPILER_VERSION "\","
        "\"completed_tasks\":0,\"dropped_bytes\":0,\"dropped_events\":0,"
        "\"excluded_requests\":0,\"exit_code\":137,\"fidelity\":\"exact\",\"format_version\":2,"
        "\"handle_abi\":\"u64((generation_u32 << 32) | slot_u32)\",\"handler_fn\":\"main\","
        "\"incomplete_reason\":\"unclean_exit_or_killed\","
        "\"package_sha256\":\"\",\"policy\":{\"mode\":\"all\"},"
        "\"provider_id\":\"native_sqlite_v1\",\"readonly_digests\":{},\"redacted_fields\":[],"
        "\"reload_count\":0,\"schema_id\":\"native_v1\",\"schema_version\":1,\"seed\":0,"
        "\"shutdown_elapsed_ms\":0,\"shutdown_limit_ms\":0,\"shutdown_reason\":\"unclean_exit_or_killed\","
        "\"shutdown_signal\":\"none\",\"shutdown_timed_out\":false,\"signal_count\":0,"
        "\"source_sha256\":\"\"}");
    char *hdr = json_finish(hmem);
    size_t hlen = hmem->len;
    if (!hdr || hlen > UINT32_MAX) { free(hdr); s_live_path[0] = '\0'; return; }

    char temp[sizeof(s_live_path) + sizeof(".tmp.XXXXXX")];
    snprintf(temp, sizeof(temp), "%s.tmp.XXXXXX", s_live_path);
    int fd = mkstemp(temp);
    if (fd < 0) { free(hdr); s_live_path[0] = '\0'; return; }
#ifdef FD_CLOEXEC
    (void)fcntl(fd, F_SETFD, FD_CLOEXEC);
#endif
    uint8_t prefix[20];
    memcpy(prefix, "SLMRUN02", 8);
    put_u32_le(prefix + 8, (uint32_t)hlen);
    put_u64_le(prefix + 12, fnv1a64((const uint8_t *)hdr, hlen));
    int ok = (write_all_fd(fd, prefix, sizeof(prefix)) == 0 &&
              write_all_fd(fd, hdr, hlen) == 0);
    free(hdr);
    if (!ok || rename(temp, s_live_path) != 0) {
        close(fd);
        unlink(temp);
        s_live_path[0] = '\0';
        return;
    }
    s_live_fd = fd;
    s_live_frames_written = 0u;
}

static void flush_archive_locked(void) {
    close_live_archive(0);
    if (s_rec_flushed || !s_rec_enabled) return;
    s_rec_flushed = 1;
    if (s_mm_base) { mm_ring_close(); return; }
    if (s_rec_mode == 1 && !s_rec_failed) return;

    /* A process may flush before the connection close callback. */
    for (size_t i = 0; i < SLIME_REC_MAX_CONNS; ++i) {
        const rec_conn_t *c = &s_conns[i];
        if (c->overlapping_tail || (c->pipelined && c->active)) {
            if (s_rec_complete) strcpy(s_incomplete_reason, "incomplete_http_pipeline");
            s_rec_complete = 0;
        }
    }
    pthread_mutex_lock(&s_shutdown_mu);
    char sh_reason[sizeof(s_shutdown_reason)];
    char sh_signal[sizeof(s_shutdown_signal)];
    memcpy(sh_reason, s_shutdown_reason, sizeof(sh_reason));
    memcpy(sh_signal, s_shutdown_signal, sizeof(sh_signal));
    int sh_exit_code = s_exit_code;
    uint32_t sh_sig_count = s_signal_count;
    uint32_t sh_reload_count = s_reload_count;
    uint8_t sh_timed_out = s_shutdown_timed_out;
    uint64_t sh_elapsed_ms = s_shutdown_elapsed_ms;
    uint64_t sh_limit_ms = s_shutdown_limit_ms;
    uint64_t sh_completed = s_shutdown_completed;
    uint64_t sh_cancelled = s_shutdown_cancelled;
    pthread_mutex_unlock(&s_shutdown_mu);

    if (sh_timed_out || strstr(sh_reason, "_twice") != NULL) {
        if (s_rec_complete) {
            snprintf(s_incomplete_reason, sizeof(s_incomplete_reason), "%s", sh_reason);
        }
        s_rec_complete = 0;
    }

    /* A short write at a frame boundary could otherwise look complete. */
    struct stat st;
    if (lstat(s_out_path, &st) == 0 && !S_ISREG(st.st_mode)) {
        fputs("slime: recording output must be a regular file\n", stderr);
        return;
    }

    json_buf header = {0}, *hmem = &header;
    const char *mode_s = (s_rec_mode == 2) ? "all" : "failed";
    json_format(hmem,
        "{\"abi_version\":\"0.0.7-v1\",\"build_options\":\"record\",\"capability_grants\":[],"
        "\"complete\":%s,\"compiler_version\":\"" SLIME_COMPILER_VERSION "\","
        "\"dropped_bytes\":%llu,\"dropped_events\":%llu,"
        "\"excluded_requests\":0,\"fidelity\":\"exact\",\"format_version\":2,"
        "\"handle_abi\":\"u64((generation_u32 << 32) | slot_u32)\",\"handler_fn\":\"main\","
        "\"incomplete_reason\":",
        s_rec_complete ? "true" : "false",
        (unsigned long long)atomic_load_explicit(&s_rec_dropped_bytes, memory_order_relaxed),
        (unsigned long long)atomic_load_explicit(&s_rec_dropped_events, memory_order_relaxed));
    if (!s_rec_complete && s_incomplete_reason[0] != '\0') {
        json_escape_append(hmem, s_incomplete_reason, strlen(s_incomplete_reason));
    } else {
        json_text(hmem, "null");
    }
    json_format(hmem,
        ",\"package_sha256\":\"\",\"policy\":{\"mode\":\"%s\"},"
        "\"provider_id\":\"native_sqlite_v1\",\"readonly_digests\":{},\"redacted_fields\":[",
        mode_s);
    for (size_t i = 0; i < s_redacted_len; i++) {
        if (i > 0u) json_char(hmem, ',');
        json_escape_append(hmem, s_redacted_fields[i], strlen(s_redacted_fields[i]));
    }
    json_format(hmem,
        "],\"cancelled_tasks\":%llu,\"completed_tasks\":%llu,"
        "\"exit_code\":%d,\"reload_count\":%u,\"schema_id\":\"",
        (unsigned long long)sh_cancelled,
        (unsigned long long)sh_completed,
        sh_exit_code,
        (unsigned)sh_reload_count);
    json_text(hmem, s_saw_http ? "native_http_sql_v1" : "native_v1");
    json_format(hmem,
        "\",\"schema_version\":1,\"seed\":0,"
        "\"shutdown_elapsed_ms\":%llu,\"shutdown_limit_ms\":%llu,\"shutdown_reason\":",
        (unsigned long long)sh_elapsed_ms,
        (unsigned long long)sh_limit_ms);
    json_escape_append(hmem, sh_reason, strlen(sh_reason));
    json_text(hmem, ",\"shutdown_signal\":");
    json_escape_append(hmem, sh_signal, strlen(sh_signal));
    json_format(hmem,
        ",\"shutdown_timed_out\":%s,\"signal_count\":%u,\"source_sha256\":\"\"}",
        sh_timed_out ? "true" : "false",
        (unsigned)sh_sig_count);
    char *hdr = json_finish(hmem);
    size_t hlen = hmem->len;
    if (!hdr || hlen > UINT32_MAX) { free(hdr); return; }

    char temp[sizeof(s_out_path) + sizeof(".tmp.XXXXXX")];
    snprintf(temp, sizeof(temp), "%s.tmp.XXXXXX", s_out_path);
    int fd = mkstemp(temp);
#ifdef FD_CLOEXEC
    if (fd >= 0) (void)fcntl(fd, F_SETFD, FD_CLOEXEC);
#endif
    FILE *fp = fd < 0 ? NULL : fdopen(fd, "wb");
    if (!fp) {
        if (fd >= 0) { close(fd); unlink(temp); }
        free(hdr);
        fputs("slime: cannot create recording\n", stderr);
        return;
    }

    int io_ok = 1;
    uint8_t prefix[20];
    memcpy(prefix, "SLMRUN02", 8);
    put_u32_le(prefix + 8, (uint32_t)hlen);
    put_u64_le(prefix + 12, fnv1a64((const uint8_t *)hdr, hlen));
    if (fwrite(prefix, 1, sizeof(prefix), fp) != sizeof(prefix) || fwrite(hdr, 1, hlen, fp) != hlen) {
        io_ok = 0;
    }
    free(hdr);

    for (size_t i = 0; i < s_frames_len && io_ok; i++) {
        rec_frame_t *fr = &s_frames[i];
        uint8_t fhdr[22];
        put_u32_le(fhdr, (uint32_t)fr->len);
        put_u64_le(fhdr + 4, fr->seq);
        put_u16_le(fhdr + 12, fr->kind);
        /* The checksum covers little-endian sequence and kind followed by
         * the payload. Stream both spans directly from their wire buffers. */
        uint64_t csum = fnv1a64(fhdr + 4, 10);
        csum = fnv1a64_update(csum, (const uint8_t *)fr->json, fr->len);
        put_u64_le(fhdr + 14, csum);
        if (fwrite(fhdr, 1, sizeof(fhdr), fp) != sizeof(fhdr)
            || fwrite(fr->json, 1, fr->len, fp) != fr->len) {
            io_ok = 0;
        }
    }
    if (fflush(fp) != 0) io_ok = 0;
    if (fclose(fp) != 0) io_ok = 0;
    if (!io_ok || !publish_archive(temp)) {
        unlink(temp);
        fputs(!s_retention_enabled ? "slime: cannot publish recording\n"
            : "slime: cannot retain recording, check max_retained and fresh .slimerun path\n", stderr);
    } else if (s_live_path[0] != '\0') {
        unlink(s_live_path);
        s_live_path[0] = '\0';
    }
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

static void rec_write_ev_bytes(
    uint8_t *dst, uint8_t op, uint8_t flags, uint16_t event_kind,
    uint64_t handle, uint64_t ns,
    const rec_store_meta_t *meta, const void *p1, size_t len1, const void *p2, size_t len2) {
    rec_ev_hdr_t h = {
        .op = op, .flags = flags, .event_kind = event_kind,
        .len1 = (uint32_t)len1, .len2 = (uint32_t)len2, .pad = 0u,
        .handle = handle, .ns = ns,
    };
    memcpy(dst, &h, sizeof(h));
    size_t off = sizeof(h);
    if (meta) {
        memcpy(dst + off, meta, sizeof(*meta));
        off += sizeof(*meta);
    }
    if (len1 && p1) {
        memcpy(dst + off, p1, len1);
        off += len1;
    }
    if (len2 && p2) {
        memcpy(dst + off, p2, len2);
    }
}

/* Flush any staged TLS raw events, pending TLS heap batch, and deferred frees
 * into the global FIFO queue in exact causal order. Caller holds s_q_mu and
 * must free out_free[0..*out_free_n-1] strictly after unlocking s_q_mu. */
static void rec_flush_tls_locked(rec_tls_t *t, void **out_free, uint32_t *out_free_n) {
    *out_free_n = 0u;
    if (!rec_tls_has_any(t)) return;
#ifdef SLIME_RECORD_HEAP
    uint32_t fn = t->free_n;
    if (fn != 0u) {
        memcpy(out_free, t->free_q, (size_t)fn * sizeof(void *));
        t->free_n = 0u;
        *out_free_n = fn;
    }
#else
    (void)out_free;
#endif
    if (!s_q_active || t->epoch != atomic_load_explicit(&s_q_epoch, memory_order_relaxed)) {
        t->raw_used = 0u;
        rec_tls_reset_heap(t);
        return;
    }
    if (t->raw_used != 0u) {
        rec_slab_t *cur = rec_ensure_cur_locked(t->raw_used);
        if (cur) {
            memcpy(cur->data + cur->used, t->raw, t->raw_used);
            cur->used += t->raw_used;
        }
        t->raw_used = 0u;
    }
#ifdef SLIME_RECORD_HEAP
    if (rec_tls_has_heap(t)) {
        rec_heap_summary_t sum = {
            .peak_over_entry = t->local_peak,
            .transient_allocs = t->transient_allocs,
            .transient_bytes_hi = t->transient_bytes.hi,
            .transient_bytes_lo = t->transient_bytes.lo,
        };
        size_t payload2 = (size_t)t->live_n * sizeof(rec_live_slot_t);
        size_t need = (sizeof(rec_ev_hdr_t) + sizeof(sum) + payload2 + 7u) & ~(size_t)7u;
        rec_slab_t *cur = rec_ensure_cur_locked(need);
        if (cur) {
            uint8_t *dst = cur->data + cur->used;
            rec_ev_hdr_t h = {
                .op = REC_OP_HEAP_BATCH, .flags = 0u, .event_kind = 0u,
                .len1 = (uint32_t)sizeof(sum), .len2 = 0u, .pad = 0u,
                .handle = 0u, .ns = 0u,
            };
            memcpy(dst + sizeof(h), &sum, sizeof(sum));
            size_t cnt = rec_pack_live_slots(t, dst + sizeof(h) + sizeof(sum));
            h.len2 = (uint32_t)(cnt * sizeof(rec_live_slot_t));
            memcpy(dst, &h, sizeof(h));
            cur->used += (sizeof(h) + sizeof(sum) + h.len2 + 7u) & ~(size_t)7u;
        } else {
            rec_tls_reset_heap(t);
        }
        t->local_live = 0u;
        t->local_peak = 0u;
        t->transient_allocs = 0u;
        t->transient_bytes = (rec_u128_t){0u, 0u};
    }
#endif
}

/* Try staging pending TLS heap ops into t->raw (reserving `extra` trailing bytes)
 * so causal order is preserved without acquiring s_q_mu. Returns 0 if t->raw lacks space. */
static int rec_stage_heap_in_tls_extra(rec_tls_t *t, size_t extra) {
#ifdef SLIME_RECORD_HEAP
    size_t avail = REC_TLS_RAW_BYTES - t->raw_used;
    if (!rec_tls_has_heap(t)) return extra <= avail;
    size_t payload2 = (size_t)t->live_n * sizeof(rec_live_slot_t);
    size_t need = (sizeof(rec_ev_hdr_t) + sizeof(rec_heap_summary_t) + payload2 + 7u) & ~(size_t)7u;
    if (need > avail || extra > avail - need) return 0;
    rec_heap_summary_t sum = {
        .peak_over_entry = t->local_peak,
        .transient_allocs = t->transient_allocs,
        .transient_bytes_hi = t->transient_bytes.hi,
        .transient_bytes_lo = t->transient_bytes.lo,
    };
    uint8_t *dst = t->raw + t->raw_used;
    rec_ev_hdr_t h = {
        .op = REC_OP_HEAP_BATCH, .flags = 0u, .event_kind = 0u,
        .len1 = (uint32_t)sizeof(sum), .len2 = 0u, .pad = 0u,
        .handle = 0u, .ns = 0u,
    };
    memcpy(dst + sizeof(h), &sum, sizeof(sum));
    size_t cnt = rec_pack_live_slots(t, dst + sizeof(h) + sizeof(sum));
    h.len2 = (uint32_t)(cnt * sizeof(rec_live_slot_t));
    memcpy(dst, &h, sizeof(h));
    t->local_live = 0u;
    t->local_peak = 0u;
    t->transient_allocs = 0u;
    t->transient_bytes = (rec_u128_t){0u, 0u};
    t->raw_used += (sizeof(h) + sizeof(sum) + h.len2 + 7u) & ~(size_t)7u;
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
                        meta && meta->tx == 0u));
    int need_heap_flush = (op == REC_OP_NET_READ || op == REC_OP_NET_WRITE);
    if (!force_flush) {
        uint64_t epoch = atomic_load_explicit(&s_q_epoch, memory_order_acquire);
        rec_tls_t *t = rec_tls_ensure(epoch);
        if (t && !t->raw) t->raw = (uint8_t *)malloc(REC_TLS_RAW_BYTES);
        if (t && t->raw && (!need_heap_flush ? (need <= REC_TLS_RAW_BYTES - t->raw_used)
                                              : rec_stage_heap_in_tls_extra(t, need))) {
            rec_write_ev_bytes(t->raw + t->raw_used, op, flags, event_kind, handle, ns, meta, p1, len1, p2, len2);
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
    void *to_free[REC_TLS_FREE_CAP];
    uint32_t free_n = 0u;
    pthread_mutex_lock(&s_q_mu);
    rec_flush_tls_locked(t, to_free, &free_n);
    if (!s_q_active) {
        pthread_mutex_unlock(&s_q_mu);
        rec_release_ptrs(to_free, free_n);
        free(big);
        return;
    }
    if (big) {
        if (s_q_cur && s_q_cur->used > 0u) {
            rec_push_slab_locked(s_q_cur);
            s_q_cur = NULL;
        }
        rec_push_slab_locked(big);
    } else if (need > 0u) {
        rec_slab_t *cur = rec_ensure_cur_locked(need);
        if (cur) {
            rec_write_ev_bytes(cur->data + cur->used, op, flags, event_kind, handle, ns, meta, p1, len1, p2, len2);
            cur->used += need;
        }
    }
    pthread_mutex_unlock(&s_q_mu);
    rec_release_ptrs(to_free, free_n);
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
        if (s_q_flush_done < s_q_flush_req) {
            if (s_q_cur && s_q_cur->used > 0u) {
                rec_push_slab_locked(s_q_cur);
                s_q_cur = NULL;
                pthread_mutex_unlock(&s_q_mu);
                continue;
            }
            s_q_flush_done = s_q_flush_req;
            pthread_cond_broadcast(&s_q_flush_cv);
            pthread_mutex_unlock(&s_q_mu);
            continue;
        }
        if (s_q_stop) {
            if (s_q_cur && s_q_cur->used > 0u) {
                rec_push_slab_locked(s_q_cur);
                s_q_cur = NULL;
                pthread_mutex_unlock(&s_q_mu);
                continue;
            }
            pthread_mutex_unlock(&s_q_mu);
            break;
        }
        pthread_mutex_unlock(&s_q_mu);
    }
    flush_archive_locked();
    return NULL;
}

static void free_slab_list(rec_slab_t *s) {
    while (s) {
        rec_slab_t *next = s->next;
        free(s);
        s = next;
    }
}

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
        void *to_free[REC_TLS_FREE_CAP];
        uint32_t free_n = 0u;
        pthread_mutex_lock(&s_q_mu);
        rec_flush_tls_locked(t, to_free, &free_n);
        s_q_active = 0;
        s_q_stop = 1;
        s_q_woken = 1;
        pthread_cond_broadcast(&s_q_not_empty);
        pthread_cond_broadcast(&s_q_not_full);
        pthread_cond_broadcast(&s_q_flush_cv);
        pthread_mutex_unlock(&s_q_mu);
        rec_release_ptrs(to_free, free_n);

        (void)pthread_join(s_enc_thread, NULL);
        s_enc_running = 0;
    } else {
        if (rec_tls_has_free_q(t)) {
            void *to_free[REC_TLS_FREE_CAP];
            uint32_t free_n = 0u;
            pthread_mutex_lock(&s_q_mu);
            rec_flush_tls_locked(t, to_free, &free_n);
            pthread_mutex_unlock(&s_q_mu);
            rec_release_ptrs(to_free, free_n);
        }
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
    free(s_frames);
    s_frames = NULL;
    s_frames_len = 0u;
    s_frames_cap = 0u;
    for (size_t i = 0; i < SLIME_REC_MAX_CONNS; i++) {
        free(s_conns[i].rx);
        free(s_conns[i].tx);
        memset(&s_conns[i], 0, sizeof(s_conns[i]));
    }
#ifdef SLIME_RECORD_HEAP
    s_window_count = 0;
    heap_clear_locked();
#endif
    free_slab_list(s_q_free); s_q_free = NULL;
    free_slab_list(s_q_cur);  s_q_cur = NULL;
    free_slab_list(s_q_head); s_q_head = s_q_tail = NULL;
    s_q_alloc_slabs = 0u;
    s_q_queued_bytes = 0u;
    s_q_woken = 0;
    s_rec_enabled = 0;
    mm_ring_close();
    close_live_archive(0);
    pthread_mutex_unlock(&s_life_mu);
}

static void register_atexit_once(void) {
    atexit(on_exit_flush);
}
