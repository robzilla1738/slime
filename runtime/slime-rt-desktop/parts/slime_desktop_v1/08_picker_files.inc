
/* ---------- Scoped Single-File Picker ---------- */

static void file_slot_reset(file_slot_t *f) {
    free(f->path);
    free(f->mem);
    free(f->name);
    free(f->tmp_path);
    free(f->pending);
    memset(f, 0, sizeof(*f));
    f->fd = -1;
}

static void save_temp_discard(file_slot_t *f) {
    if (f->fd >= 0) { (void)SLIME_CLOSE(f->fd); f->fd = -1; }
    if (f->tmp_path) {
        (void)SLIME_UNLINK(f->tmp_path);
        free(f->tmp_path);
        f->tmp_path = NULL;
    }
}

static char *make_sibling_temp_path(slime_desktop_v1_t *ctx, const char *target, unsigned attempt) {
    const char *last = NULL;
    for (const char *p = target; *p; p++) {
        if (*p == '/' || *p == '\\') last = p;
    }
    size_t dir_len = last ? (size_t)(last - target + 1) : 0u;
    char name[96];
    snprintf(name, sizeof(name), ".slime-save-%ld-%llu-%u.tmp",
             (long)SLIME_GETPID(), (unsigned long long)ctx->tmp_seq, attempt);
    size_t name_len = strlen(name);
    char *out = (char *)malloc(dir_len + name_len + 1u);
    if (!out) return NULL;
    if (dir_len) memcpy(out, target, dir_len);
    memcpy(out + dir_len, name, name_len + 1u);
    return out;
}

static slime_fd_t open_excl_file(const char *path) {
#if defined(_WIN32)
    return _open(path, SLIME_O_CREATE, _S_IREAD | _S_IWRITE);
#else
    return open(path, SLIME_O_CREATE, 0666);
#endif
}

static int replace_file_atomic(const char *from, const char *to) {
#if defined(_WIN32)
    return MoveFileExA(from, to, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) ? 0 : -1;
#else
    return rename(from, to);
#endif
}

static void sync_parent_dir(const char *path) {
#if !defined(_WIN32)
    const char *last = strrchr(path, '/');
    if (!last) return;
    size_t dir_len = (size_t)(last - path);
    if (dir_len == 0u) dir_len = 1u; /* "/" */
    char *dir = (char *)malloc(dir_len + 1u);
    if (!dir) return;
    memcpy(dir, path, dir_len);
    dir[dir_len] = '\0';
    int dfd = open(dir, O_RDONLY);
    if (dfd >= 0) {
        (void)fsync(dfd);
        (void)close(dfd);
    }
    free(dir);
#else
    (void)path;
#endif
}

static slime_io_err_t open_save_temp(slime_desktop_v1_t *ctx, file_slot_t *f) {
    slime_fd_t fd = -1;
    char *tmp = NULL;
    for (unsigned attempt = 0; attempt < 64u; attempt++) {
        char *candidate = make_sibling_temp_path(ctx, f->path, attempt);
        if (!candidate) return SLIME_IO_ERR_NO_SPACE;
        fd = open_excl_file(candidate);
        if (fd >= 0) { tmp = candidate; break; }
        int e = errno;
        free(candidate);
        if (e == EEXIST) continue;
        return errno_to_io(e);
    }
    if (fd < 0 || !tmp) return SLIME_IO_ERR_ALREADY_EXISTS;
    ctx->tmp_seq++;
#if !defined(_WIN32)
    struct stat st;
    if (stat(f->path, &st) == 0 && S_ISREG(st.st_mode)) {
        (void)fchmod(fd, st.st_mode & 07777);
    }
#endif
    f->fd = fd;
    f->tmp_path = tmp;
    return SLIME_IO_OK;
}

static slime_io_err_t write_all_fd(slime_desktop_v1_t *ctx, file_slot_t *f, const uint8_t *src, size_t len, size_t *out_written) {
    (void)ctx;
    size_t written = 0u;
#if defined(SLIME_DESKTOP_TEST_HOOKS)
    size_t chunks = 0u;
    size_t hook_chunk = test_hook_write_chunk();
    size_t fail_after = 0u;
    int fail_write = 0;
    const char *fail_spec = getenv("SLIME_DESKTOP_TEST_FAIL_WRITE_AFTER");
    if (fail_spec && fail_spec[0]) {
        long v = strtol(fail_spec, NULL, 10);
        if (v >= 0) { fail_after = (size_t)v; fail_write = 1; }
    }
#else
    (void)f;
#endif
    while (written < len) {
#if defined(SLIME_DESKTOP_TEST_HOOKS)
        if (fail_write && written >= fail_after) {
            *out_written = written;
            return SLIME_IO_ERR_NO_SPACE;
        }
#endif
        size_t want = len - written;
        if (want > (size_t)0x40000000u) want = (size_t)0x40000000u;
#if defined(SLIME_DESKTOP_TEST_HOOKS)
        if (hook_chunk > 0u && want > hook_chunk) want = hook_chunk;
        if (fail_write && want > fail_after - written) want = fail_after - written;
#endif
        long long n = (long long)SLIME_WRITE(f->fd, src + written, want);
        if (n < 0) {
#if !defined(_WIN32)
            if (errno == EINTR) continue;
#endif
            *out_written = written;
            return errno_to_io(errno);
        }
        if (n == 0) {
            *out_written = written;
            return SLIME_IO_ERR_IO;
        }
        written += (size_t)n;
#if defined(SLIME_DESKTOP_TEST_HOOKS)
        chunks++;
        char stage[32];
        snprintf(stage, sizeof(stage), "write:%zu", chunks);
        test_hook_crash(stage);
#endif
    }
    *out_written = written;
    return SLIME_IO_OK;
}

static slime_io_err_t commit_real_save(file_slot_t *f) {
    if (f->fd < 0 || !f->tmp_path) return SLIME_IO_ERR_IO;
#if defined(SLIME_DESKTOP_TEST_HOOKS)
    test_hook_crash("fsync");
    if (getenv("SLIME_DESKTOP_TEST_FAIL_FSYNC")) {
        save_temp_discard(f);
        return SLIME_IO_ERR_NO_SPACE;
    }
#endif
    if (SLIME_FSYNC(f->fd) != 0) {
        slime_io_err_t e = errno_to_io(errno);
        save_temp_discard(f);
        return e;
    }
#if defined(SLIME_DESKTOP_TEST_HOOKS)
    test_hook_crash("before_rename");
    if (getenv("SLIME_DESKTOP_TEST_FAIL_RENAME")) {
        save_temp_discard(f);
        return SLIME_IO_ERR_IO;
    }
#endif
    if (SLIME_CLOSE(f->fd) != 0) {
        slime_io_err_t e = errno_to_io(errno);
        f->fd = -1;
        save_temp_discard(f);
        return e;
    }
    f->fd = -1;
    if (replace_file_atomic(f->tmp_path, f->path) != 0) {
        slime_io_err_t e = errno_to_io(errno);
        save_temp_discard(f);
        return e;
    }
#if defined(SLIME_DESKTOP_TEST_HOOKS)
    test_hook_crash("after_rename");
#endif
    sync_parent_dir(f->path);
    free(f->tmp_path);
    f->tmp_path = NULL;
    return SLIME_IO_OK;
}

static slime_io_err_t pending_append(file_slot_t *f, const uint8_t *src, size_t len) {
    if (len == 0u) return SLIME_IO_OK;
    if (f->pending_len > SIZE_MAX - len) return SLIME_IO_ERR_NO_SPACE;
    size_t need = f->pending_len + len;
    if (need > f->pending_cap) {
        size_t nc = f->pending_cap ? f->pending_cap : 64u;
        while (nc < need) {
            if (nc > SIZE_MAX / 2u) { nc = need; break; }
            nc *= 2u;
        }
        uint8_t *nb = (uint8_t *)realloc(f->pending, nc);
        if (!nb) return SLIME_IO_ERR_NO_SPACE;
        f->pending = nb;
        f->pending_cap = nc;
    }
    memcpy(f->pending + f->pending_len, src, len);
    f->pending_len += len;
    return SLIME_IO_OK;
}

static slime_io_err_t open_dialog_common(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    int is_save,
    const char *default_name,
    const char *filter_spec,
    uint64_t *out_file,
    char *name_buf,
    size_t name_cap,
    size_t *out_name_len
) {
    (void)filter_spec;
    if (!ctx || !out_file) return SLIME_IO_ERR_INVALID_INPUT;
    if (ctx->kind == SLIME_DESKTOP_BACKEND_DENIED) return SLIME_IO_ERR_PERMISSION_DENIED;
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;

    uint32_t slot = MAX_FILES;
    for (uint32_t i = 0; i < MAX_FILES; i++) {
        if (!ctx->files[i].alive) { slot = i; break; }
    }
    if (slot == MAX_FILES) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    file_slot_t *f = &ctx->files[slot];
    uint32_t next_gen = f->gen + 1u;
    if (next_gen == 0) next_gen = 1u;
    memset(f, 0, sizeof(*f));
    f->gen = next_gen;
    f->is_save = is_save;
    f->fd = -1;

    if (!is_save && ctx->has_replay_open) {
        f->name = dup_cstr(ctx->replay_open_name ? ctx->replay_open_name : "");
        if (!f->name) return SLIME_IO_ERR_NO_SPACE;
        if (ctx->replay_open_len > 0) {
            f->mem = (uint8_t *)malloc(ctx->replay_open_len);
            if (!f->mem) { file_slot_reset(f); return SLIME_IO_ERR_NO_SPACE; }
            memcpy(f->mem, ctx->replay_open_data, ctx->replay_open_len);
            f->mem_len = ctx->replay_open_len;
            f->mem_cap = ctx->replay_open_len;
        }
        ctx->has_replay_open = 0;
    } else if (is_save && ctx->has_replay_save) {
        f->name = dup_cstr(ctx->replay_save_name ? ctx->replay_save_name : "");
        if (!f->name) return SLIME_IO_ERR_NO_SPACE;
        ctx->has_replay_save = 0;
    } else {
#if defined(SLIME_HAS_SDL3)
        if (!ctx->sdl_ready) return SLIME_IO_ERR_CANCELLED;
        dialog_state_t *st = (dialog_state_t *)calloc(1, sizeof(*st));
        if (!st) return SLIME_IO_ERR_NO_SPACE;
        atomic_init(&st->refs, 2);
        atomic_init(&st->done, 0);
        atomic_init(&st->ok, 0);
        if (is_save) {
            SDL_ShowSaveFileDialog(dialog_cb, st, w->sdl_win, NULL, 0, default_name);
        } else {
            SDL_ShowOpenFileDialog(dialog_cb, st, w->sdl_win, NULL, 0, default_name, false);
        }
        while (!atomic_load_explicit(&st->done, memory_order_acquire)) {
            SDL_Event ev;
            if (SDL_WaitEventTimeout(&ev, 50) && ev.type == SDL_EVENT_QUIT) break;
        }
        if (!atomic_load_explicit(&st->done, memory_order_acquire) ||
            !atomic_load_explicit(&st->ok, memory_order_acquire) || !st->path) {
            dialog_state_release(st);
            return SLIME_IO_ERR_CANCELLED;
        }
        f->path = st->path;
        st->path = NULL;
        dialog_state_release(st);
        const char *base = strrchr(f->path, '/');
        if (!base) base = strrchr(f->path, '\\');
        base = base ? base + 1 : f->path;
        f->name = dup_cstr(base);
        if (!f->name) { file_slot_reset(f); return SLIME_IO_ERR_NO_SPACE; }
#else
        (void)default_name;
        return SLIME_IO_ERR_CANCELLED;
#endif
    }
    f->alive = 1;
    *out_file = make_handle(slot, f->gen);
    if (name_buf && name_cap > 0) {
        size_t n = strlen(f->name);
        size_t wrote = copy_str_utf8(name_buf, name_cap, f->name, n);
        if (out_name_len) *out_name_len = wrote;
    } else if (out_name_len) {
        *out_name_len = strlen(f->name);
    }
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_open_file_dialog(
    slime_desktop_v1_t *ctx, uint64_t win, const char *default_name, const char *filter_spec,
    uint64_t *out_file, char *name_buf, size_t name_cap, size_t *out_name_len
) {
    return open_dialog_common(ctx, win, 0, default_name, filter_spec, out_file, name_buf, name_cap, out_name_len);
}

slime_io_err_t slime_desktop_save_file_dialog(
    slime_desktop_v1_t *ctx, uint64_t win, const char *default_name, const char *filter_spec,
    uint64_t *out_file, char *name_buf, size_t name_cap, size_t *out_name_len
) {
    return open_dialog_common(ctx, win, 1, default_name, filter_spec, out_file, name_buf, name_cap, out_name_len);
}

slime_io_err_t slime_desktop_file_read(
    slime_desktop_v1_t *ctx, uint64_t fh, uint64_t offset, uint8_t *dst, size_t cap, size_t *out_read
) {
    file_slot_t *f = get_file(ctx, fh);
    if (!f || !out_read || (cap > 0 && !dst)) return f ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_STALE_HANDLE;
    if (f->is_save) return SLIME_IO_ERR_PERMISSION_DENIED;
    if (offset > (uint64_t)LONG_MAX) return SLIME_IO_ERR_INVALID_INPUT;
    if (cap == 0u) { *out_read = 0u; return SLIME_IO_OK; }
    if (f->path) {
        FILE *fp = fopen(f->path, "rb");
        if (!fp) return errno_to_io(errno);
        if (fseek(fp, (long)offset, SEEK_SET) != 0) { int e = errno; fclose(fp); return errno_to_io(e); }
        size_t got = fread(dst, 1u, cap, fp);
        int failed = ferror(fp);
        int e = errno;
        fclose(fp);
        if (failed) return errno_to_io(e ? e : EIO);
        *out_read = got;
        return SLIME_IO_OK;
    }
    if (offset >= (uint64_t)f->mem_len) { *out_read = 0; return SLIME_IO_OK; }
    size_t avail = f->mem_len - (size_t)offset;
    size_t n = cap < avail ? cap : avail;
    if (n > 0) memcpy(dst, f->mem + offset, n);
    *out_read = n;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_file_write(
    slime_desktop_v1_t *ctx, uint64_t fh, const uint8_t *src, size_t len, size_t *out_written
) {
    file_slot_t *f = get_file(ctx, fh);
    if (!f || !out_written || (len > 0 && !src)) return f ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_STALE_HANDLE;
    if (!f->is_save) return SLIME_IO_ERR_PERMISSION_DENIED;
    *out_written = 0u;
    if (f->save_failed) return f->save_error ? f->save_error : SLIME_IO_ERR_IO;
    if (f->path) {
        if (!f->save_started) {
            f->save_started = 1;
            slime_io_err_t e = open_save_temp(ctx, f);
            if (e != SLIME_IO_OK) {
                f->save_failed = 1;
                f->save_error = e;
                return e;
            }
        }
        size_t wrote = 0u;
        slime_io_err_t e = write_all_fd(ctx, f, src, len, &wrote);
        *out_written = wrote;
        if (e != SLIME_IO_OK) {
            save_temp_discard(f);
            f->save_failed = 1;
            f->save_error = e;
        }
        return e;
    }
    f->save_started = 1;
    slime_io_err_t e = pending_append(f, src, len);
    if (e != SLIME_IO_OK) {
        f->save_failed = 1;
        f->save_error = e;
        return e;
    }
    *out_written = len;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_file_close(slime_desktop_v1_t *ctx, uint64_t fh) {
    file_slot_t *f = get_file(ctx, fh);
    if (!f) return SLIME_IO_ERR_STALE_HANDLE;
    slime_io_err_t result = SLIME_IO_OK;
    if (f->is_save && f->save_started) {
        if (f->save_failed) {
            result = f->save_error ? f->save_error : SLIME_IO_ERR_IO;
            save_temp_discard(f);
        } else if (f->path) {
            result = commit_real_save(f);
        } else {
            /* Replay save commits only on close. */
            free(ctx->replay_save_data);
            ctx->replay_save_data = f->pending;
            ctx->replay_save_len = f->pending_len;
            f->pending = NULL;
            f->pending_len = 0u;
            f->pending_cap = 0u;
        }
    }
    if (f->fd >= 0) { (void)SLIME_CLOSE(f->fd); f->fd = -1; }
    uint32_t keep_gen = f->gen;
    file_slot_reset(f);
    f->gen = keep_gen; /* preserve generation for stale-handle checks */
    return result;
}

slime_io_err_t slime_desktop_file_display_name(
    const slime_desktop_v1_t *ctx, uint64_t fh, const char **out_name, size_t *out_len
) {
    file_slot_t *f = get_file((slime_desktop_v1_t *)ctx, fh);
    if (!f) return SLIME_IO_ERR_STALE_HANDLE;
    if (!out_name || !out_len) return SLIME_IO_ERR_INVALID_INPUT;
    const char *name = f->name ? f->name : "";
    *out_name = name;
    *out_len = strlen(name);
    return SLIME_IO_OK;
}

#if defined(SLIME_DESKTOP_TEST_HOOKS)
slime_io_err_t slime_desktop_test_grant_path(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    int is_save,
    const char *path,
    uint64_t *out_file,
    char *name_buf,
    size_t name_cap,
    size_t *out_name_len
) {
    if (!ctx || !path || !out_file) return SLIME_IO_ERR_INVALID_INPUT;
    if (ctx->kind == SLIME_DESKTOP_BACKEND_DENIED) return SLIME_IO_ERR_PERMISSION_DENIED;
    if (!get_win(ctx, win)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = MAX_FILES;
    for (uint32_t i = 0; i < MAX_FILES; i++) {
        if (!ctx->files[i].alive) { slot = i; break; }
    }
    if (slot == MAX_FILES) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    file_slot_t *f = &ctx->files[slot];
    uint32_t next_gen = f->gen + 1u;
    if (next_gen == 0) next_gen = 1u;
    uint32_t keep_gen = next_gen;
    file_slot_reset(f);
    f->gen = keep_gen;
    f->is_save = is_save;
    f->fd = -1;
    f->path = dup_cstr(path);
    const char *base = strrchr(path, '/');
    if (!base) base = strrchr(path, '\\');
    base = base ? base + 1 : path;
    f->name = dup_cstr(base);
    if (!f->path || !f->name) { file_slot_reset(f); return SLIME_IO_ERR_NO_SPACE; }
    f->alive = 1;
    *out_file = make_handle(slot, f->gen);
    if (name_buf && name_cap > 0) {
        size_t n = strlen(f->name);
        size_t wrote = copy_str_utf8(name_buf, name_cap, f->name, n);
        if (out_name_len) *out_name_len = wrote;
    } else if (out_name_len) {
        *out_name_len = strlen(f->name);
    }
    return SLIME_IO_OK;
}
#endif
