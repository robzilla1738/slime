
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

#if !defined(_WIN32)
static char *parent_dir_dup(const char *path) {
    const char *last = strrchr(path, '/');
    if (!last) return dup_cstr(".");
    size_t dir_len = (size_t)(last - path);
    if (dir_len == 0u) dir_len = 1u;
    char *dir = (char *)malloc(dir_len + 1u);
    if (!dir) return NULL;
    memcpy(dir, path, dir_len);
    dir[dir_len] = '\0';
    return dir;
}

static int scan_digits(const char **cursor) {
    const char *p = *cursor;
    if (*p < '0' || *p > '9') return 0;
    while (*p >= '0' && *p <= '9') p++;
    *cursor = p;
    return 1;
}

static int is_dead_orphan_save_name(const char *name) {
    if (strncmp(name, ".slime-save-", 12) != 0) return 0;
    const char *p = name + 12;
    if (*p < '0' || *p > '9') return 0;
    errno = 0;
    char *end = NULL;
    long pid = strtol(p, &end, 10);
    if (errno != 0 || pid <= 0 || pid > (long)INT_MAX || end == p || *end != '-') return 0;
    p = end + 1;
    if (!scan_digits(&p) || *p != '-') return 0;
    p++;
    if (!scan_digits(&p) || strcmp(p, ".tmp") != 0) return 0;
    if ((pid_t)pid == SLIME_GETPID()) return 0;
    return kill((pid_t)pid, 0) == -1 && errno == ESRCH;
}

static void cleanup_orphan_save_temps_in_dir(const char *dir) {
    DIR *dp = opendir(dir);
    if (!dp) return;
    int dfd = dirfd(dp);
    struct dirent *ent;
    while (dfd >= 0 && (ent = readdir(dp)) != NULL) {
        if (!is_dead_orphan_save_name(ent->d_name)) continue;
        struct stat st;
        if (fstatat(dfd, ent->d_name, &st, AT_SYMLINK_NOFOLLOW) == 0 && S_ISREG(st.st_mode)) {
            (void)unlinkat(dfd, ent->d_name, 0);
        }
    }
    (void)closedir(dp);
}
#endif

static slime_io_err_t sync_parent_dir(const char *path) {
#if !defined(_WIN32)
    char *dir = parent_dir_dup(path);
    if (!dir) return SLIME_IO_ERR_NO_SPACE;
    int dfd = open(dir, O_RDONLY), open_err = errno; free(dir);
    if (dfd < 0) return errno_to_io(open_err);
    int rc = fsync(dfd), saved = errno;
    if (close(dfd) != 0 && rc == 0) { rc = -1; saved = errno; }
    return (rc != 0 && saved != EINVAL && saved != ENOTSUP) ? errno_to_io(saved) : SLIME_IO_OK;
#else
    (void)path; return SLIME_IO_OK;
#endif
}

static int flush_fd_durable(slime_fd_t fd) {
#if defined(__APPLE__) && defined(F_FULLFSYNC)
    if (fcntl(fd, F_FULLFSYNC) == 0) return 0;
#endif
    return SLIME_FSYNC(fd);
}

static slime_io_err_t open_save_temp(slime_desktop_v1_t *ctx, file_slot_t *f) {
#if !defined(_WIN32)
    char *dir = parent_dir_dup(f->path);
    if (dir) { cleanup_orphan_save_temps_in_dir(dir); free(dir); }
#endif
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
    if (flush_fd_durable(f->fd) != 0) {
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
    slime_io_err_t sync_err = sync_parent_dir(f->path);
    free(f->tmp_path); f->tmp_path = NULL;
    return sync_err;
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

static char *join_state_path(const slime_desktop_v1_t *ctx, const char *leaf) {
    if (!ctx->state_dir || !leaf) return NULL;
    size_t dl = strlen(ctx->state_dir), ll = strlen(leaf);
    char *p = (char *)malloc(dl + ll + 2u);
    if (p) { memcpy(p, ctx->state_dir, dl); p[dl] = '/'; memcpy(p + dl + 1u, leaf, ll + 1u); }
    return p;
}

static int make_dir_one(const char *dir) {
#if defined(_WIN32)
    if (CreateDirectoryA(dir, NULL)) return 0;
    return GetLastError() == ERROR_ALREADY_EXISTS ? 0 : -1;
#else
    if (mkdir(dir, 0700) == 0 || errno == EEXIST) return 0;
    return -1;
#endif
}

static int ensure_dir_exists(const char *dir) {
    if (!dir || !dir[0]) return -1;
    char *copy = dup_cstr(dir);
    if (!copy) return -1;
    size_t len = strlen(copy);
    for (size_t i = 1u; i < len; i++) {
        if (copy[i] != '/' && copy[i] != '\\') continue;
#if defined(_WIN32)
        if (i == 2u && copy[1] == ':') continue;
#endif
        char saved = copy[i];
        copy[i] = '\0';
        if (make_dir_one(copy) != 0) { free(copy); return -1; }
        copy[i] = saved;
    }
    int rc = make_dir_one(copy);
    free(copy);
    return rc;
}

static int utf8_valid_no_nul(const uint8_t *s, size_t n) {
    return (n == 0u || !memchr(s, 0, n)) && utf8_valid(s, n);
}

static char *canonical_path(const char *path) {
    if (!path || !path[0]) return NULL;
#if !defined(_WIN32)
    char *rp = realpath(path, NULL);
    if (rp) return rp;
    const char *slash = strrchr(path, '/');
    const char *base = slash ? slash + 1 : path;
    char *dir = NULL;
    if (slash) {
        size_t dl = (size_t)(slash - path);
        dir = (char *)malloc(dl + 2u);
        if (!dir) return NULL;
        if (dl == 0u) { dir[0] = '/'; dir[1] = '\0'; }
        else { memcpy(dir, path, dl); dir[dl] = '\0'; }
    } else {
        dir = dup_cstr(".");
    }
    char *rdir = dir ? realpath(dir, NULL) : NULL;
    free(dir);
    if (rdir) {
        size_t rl = strlen(rdir), bl = strlen(base);
        int need_sep = (rl > 0u && rdir[rl - 1u] != '/');
        char *out = (char *)malloc(rl + (size_t)need_sep + bl + 1u);
        if (out) {
            memcpy(out, rdir, rl);
            if (need_sep) out[rl++] = '/';
            memcpy(out + rl, base, bl + 1u);
        }
        free(rdir);
        return out;
    }
#endif
    return dup_cstr(path);
}

static uint8_t *read_meta_file(const char *path, size_t max_bytes, size_t *out_len) {
    *out_len = 0u;
    FILE *fp = fopen(path, "rb");
    if (!fp) return NULL;
    if (fseek(fp, 0, SEEK_END) != 0) { fclose(fp); return NULL; }
    long sz = ftell(fp);
    if (sz < 0 || (size_t)sz > max_bytes || fseek(fp, 0, SEEK_SET) != 0) { fclose(fp); return NULL; }
    uint8_t *buf = (uint8_t *)malloc((size_t)sz + 1u);
    if (!buf) { fclose(fp); return NULL; }
    size_t got = sz > 0 ? fread(buf, 1u, (size_t)sz, fp) : 0u;
    int bad = ferror(fp); fclose(fp);
    if (bad || got != (size_t)sz) { free(buf); return NULL; }
    buf[got] = '\0'; *out_len = got;
    return buf;
}

static slime_io_err_t write_file_atomic(slime_desktop_v1_t *ctx, const char *target, const uint8_t *src, size_t len) {
    if (ctx->state_dir && ensure_dir_exists(ctx->state_dir) != 0) return errno_to_io(errno);
    file_slot_t tmp; memset(&tmp, 0, sizeof(tmp)); tmp.fd = -1; tmp.path = (char *)target;
    slime_io_err_t e = open_save_temp(ctx, &tmp);
    if (e != SLIME_IO_OK) return e;
    for (size_t off = 0u; off < len; ) {
        long long n = (long long)SLIME_WRITE(tmp.fd, src + off, len - off > 0x40000000u ? 0x40000000u : len - off);
#if !defined(_WIN32)
        if (n < 0 && errno == EINTR) continue;
#endif
        if (n <= 0) { e = n < 0 ? errno_to_io(errno) : SLIME_IO_ERR_IO; save_temp_discard(&tmp); return e; }
        off += (size_t)n;
    }
    int f_ok = (flush_fd_durable(tmp.fd) == 0);
    int f_err = errno;
    int c_ok = (SLIME_CLOSE(tmp.fd) == 0);
    int c_err = errno;
    tmp.fd = -1;
    if (!f_ok || !c_ok) {
        save_temp_discard(&tmp);
        return errno_to_io(!f_ok ? f_err : c_err);
    }
    if (replace_file_atomic(tmp.tmp_path, target) != 0) { e = errno_to_io(errno); save_temp_discard(&tmp); return e; }
    slime_io_err_t sync_err = sync_parent_dir(target); free(tmp.tmp_path);
    return sync_err;
}

static void sanitize_display(char *s, size_t n) {
    for (size_t i = 0; i < n; i++) if (s[i] == '\t' || s[i] == '\n' || s[i] == '\r') s[i] = ' ';
}
static void buf_put(uint8_t *dst, size_t *off, const void *src, size_t n) { memcpy(dst + *off, src, n); *off += n; }
static uint32_t grant_count_active(const slime_desktop_v1_t *ctx) {
    uint32_t n = 0u; for (size_t i = 0; i < MAX_GRANTS; i++) if (ctx->grants[i].active) n++; return n;
}
static int grant_is_active(const slime_desktop_v1_t *ctx, uint64_t gid) {
    for (size_t i = 0; i < MAX_GRANTS; i++) if (ctx->grants[i].active && ctx->grants[i].id == gid) return 1;
    return 0;
}

static slime_io_err_t grant_save(slime_desktop_v1_t *ctx) {
    char *path = join_state_path(ctx, "grants.slmg");
    if (!path) return SLIME_IO_OK;
    uint32_t count = grant_count_active(ctx), magic = SLIME_DESKTOP_GRANT_MAGIC, ver = 1u;
    size_t total = 24u, off = 0u;
    for (size_t i = 0; i < MAX_GRANTS; i++) if (ctx->grants[i].active) total += 20u + strlen(ctx->grants[i].name) + strlen(ctx->grants[i].path);
    uint8_t *buf = (uint8_t *)malloc(total);
    if (!buf) { free(path); return SLIME_IO_ERR_NO_SPACE; }
    buf_put(buf, &off, &magic, 4u); buf_put(buf, &off, &ver, 4u);
    buf_put(buf, &off, &ctx->next_grant_id, 8u); buf_put(buf, &off, &count, 4u);
    for (size_t i = 0; i < MAX_GRANTS; i++) {
        if (!ctx->grants[i].active) continue;
        uint32_t nl = (uint32_t)strlen(ctx->grants[i].name), pl = (uint32_t)strlen(ctx->grants[i].path);
        buf_put(buf, &off, &ctx->grants[i].id, 8u); buf_put(buf, &off, &ctx->grants[i].mode, 4u);
        buf_put(buf, &off, &nl, 4u); buf_put(buf, &off, &pl, 4u);
        buf_put(buf, &off, ctx->grants[i].name, nl); buf_put(buf, &off, ctx->grants[i].path, pl);
    }
    uint32_t csum = fnv1a_32(buf + 8u, off - 8u); buf_put(buf, &off, &csum, 4u);
    slime_io_err_t err = write_file_atomic(ctx, path, buf, off);
    free(buf); free(path);
    return err;
}

static void grant_load(slime_desktop_v1_t *ctx) {
    ctx->next_grant_id = 1u;
    char *path = join_state_path(ctx, "grants.slmg");
    if (!path) return;
    size_t len = 0u, off = 20u, loaded = 0u;
    uint8_t *buf = read_meta_file(path, 4u * 1024u * 1024u, &len); free(path);
    if (!buf || len < 24u) { free(buf); return; }
    uint32_t magic = 0u, ver = 0u, count = 0u, csum = 0u; uint64_t nid = 1u;
    memcpy(&magic, buf, 4u); memcpy(&ver, buf + 4u, 4u); memcpy(&nid, buf + 8u, 8u);
    memcpy(&count, buf + 16u, 4u); memcpy(&csum, buf + len - 4u, 4u);
    if (magic != SLIME_DESKTOP_GRANT_MAGIC || ver != 1u || count > MAX_GRANTS || fnv1a_32(buf + 8u, len - 12u) != csum) { free(buf); return; }
    size_t end = len - 4u;
    grant_entry_t tmp[MAX_GRANTS]; memset(tmp, 0, sizeof(tmp));
    for (uint32_t i = 0u; i < count; i++) {
        if (end - off < 20u) goto bad;
        uint64_t id = 0u; uint32_t mode = 0u, nl = 0u, pl = 0u;
        memcpy(&id, buf + off, 8u); memcpy(&mode, buf + off + 8u, 4u);
        memcpy(&nl, buf + off + 12u, 4u); memcpy(&pl, buf + off + 16u, 4u); off += 20u;
        if (!id || (mode & ~3u) || !mode || nl == 0u || pl == 0u ||
            nl > end - off || pl > end - off - nl ||
            !utf8_valid_no_nul(buf + off, nl) || !utf8_valid_no_nul(buf + off + nl, pl)) goto bad;
        for (size_t j = 0; j < loaded; j++) {
            if (tmp[j].id == id || (strlen(tmp[j].path) == pl && memcmp(tmp[j].path, buf + off + nl, pl) == 0)) goto bad;
        }
        char *nm = (char *)malloc(nl + 1u), *pt = (char *)malloc(pl + 1u);
        if (!nm || !pt) { free(nm); free(pt); goto bad; }
        memcpy(nm, buf + off, nl); nm[nl] = '\0'; off += nl;
        memcpy(pt, buf + off, pl); pt[pl] = '\0'; off += pl;
        tmp[loaded] = (grant_entry_t){id, mode, 1, nm, pt}; loaded++;
        if (id >= nid) nid = id + 1u;
    }
    if (off != end) goto bad;
    memcpy(ctx->grants, tmp, sizeof(tmp)); ctx->next_grant_id = nid ? nid : 1u; free(buf); return;
bad:
    for (size_t i = 0; i < loaded; i++) { free(tmp[i].name); free(tmp[i].path); }
    free(buf);
}

static slime_io_err_t grant_record(
    slime_desktop_v1_t *ctx, const char *path, const char *name, uint32_t mode, uint64_t *out_id
) {
    *out_id = 0u;
    if (!path || !name || !path[0] || !name[0]) return SLIME_IO_ERR_INVALID_INPUT;
    char *canon = canonical_path(path);
    if (!canon) return SLIME_IO_ERR_NO_SPACE;
    size_t slot = MAX_GRANTS;
    for (size_t i = 0; i < MAX_GRANTS; i++) {
        if (ctx->grants[i].active && strcmp(ctx->grants[i].path, canon) == 0) {
            uint32_t old_mode = ctx->grants[i].mode;
            ctx->grants[i].mode |= mode;
            slime_io_err_t err = grant_save(ctx);
            free(canon);
            if (err != SLIME_IO_OK) { ctx->grants[i].mode = old_mode; return err; }
            *out_id = ctx->grants[i].id;
            return SLIME_IO_OK;
        }
        if (!ctx->grants[i].active && slot == MAX_GRANTS) slot = i;
    }
    if (slot == MAX_GRANTS) { free(canon); return SLIME_IO_ERR_LIMIT_EXCEEDED; }
    char *nm = dup_cstr(name);
    if (!nm) { free(canon); return SLIME_IO_ERR_NO_SPACE; }
    uint64_t old_next = ctx->next_grant_id;
    uint64_t id = ctx->next_grant_id ? ctx->next_grant_id++ : 1u;
    ctx->grants[slot] = (grant_entry_t){id, mode, 1, nm, canon};
    slime_io_err_t err = grant_save(ctx);
    if (err != SLIME_IO_OK) {
        free(nm); free(canon);
        memset(&ctx->grants[slot], 0, sizeof(ctx->grants[slot]));
        ctx->next_grant_id = old_next;
        return err;
    }
    *out_id = id;
    return SLIME_IO_OK;
}

static void invalidate_files_for_grant(slime_desktop_v1_t *ctx, uint64_t gid, int all) {
    for (uint32_t i = 0; i < MAX_FILES; i++) {
        file_slot_t *f = &ctx->files[i];
        if (f->alive && f->grant_id && (all || f->grant_id == gid)) {
            save_temp_discard(f); f->revoked = 1; f->save_failed = 1; f->save_error = SLIME_IO_ERR_PERMISSION_DENIED;
        }
    }
}

static slime_io_err_t grant_revoke_spec(slime_desktop_v1_t *ctx, const uint8_t *data, size_t len) {
    while (len > 0u && (data[len - 1u] == '\n' || data[len - 1u] == '\r' || data[len - 1u] == ' ')) len--;
    while (len > 0u && (data[0] == ' ' || data[0] == '\t')) { data++; len--; }
    if (!len) return SLIME_IO_ERR_INVALID_INPUT;
    if (len == 1u && data[0] == '*') {
        int was_active[MAX_GRANTS];
        for (size_t i = 0; i < MAX_GRANTS; i++) { was_active[i] = ctx->grants[i].active; ctx->grants[i].active = 0; }
        slime_io_err_t err = grant_save(ctx);
        if (err != SLIME_IO_OK) {
            for (size_t i = 0; i < MAX_GRANTS; i++) ctx->grants[i].active = was_active[i];
            return err;
        }
        for (size_t i = 0; i < MAX_GRANTS; i++) { free(ctx->grants[i].name); free(ctx->grants[i].path); memset(&ctx->grants[i], 0, sizeof(ctx->grants[i])); }
        invalidate_files_for_grant(ctx, 0u, 1);
        return SLIME_IO_OK;
    }
    uint64_t gid = 0u;
    for (size_t i = 0; i < len; i++) {
        if (data[i] < '0' || data[i] > '9' || gid > (UINT64_MAX - (uint64_t)(data[i] - '0')) / 10u) return SLIME_IO_ERR_INVALID_INPUT;
        gid = gid * 10u + (uint64_t)(data[i] - '0');
    }
    if (!gid) return SLIME_IO_ERR_INVALID_INPUT;
    for (size_t i = 0; i < MAX_GRANTS; i++) {
        if (ctx->grants[i].active && ctx->grants[i].id == gid) {
            ctx->grants[i].active = 0;
            slime_io_err_t err = grant_save(ctx);
            if (err != SLIME_IO_OK) { ctx->grants[i].active = 1; return err; }
            free(ctx->grants[i].name); free(ctx->grants[i].path); memset(&ctx->grants[i], 0, sizeof(ctx->grants[i]));
            invalidate_files_for_grant(ctx, gid, 0);
            return SLIME_IO_OK;
        }
    }
    return SLIME_IO_ERR_NOT_FOUND;
}

static uint8_t *grant_format_list(const slime_desktop_v1_t *ctx, size_t *out_len) {
    size_t cap = 64u, len = 0u; uint8_t *out = (uint8_t *)malloc(cap);
    if (!out) { *out_len = 0u; return NULL; }
    for (size_t i = 0; i < MAX_GRANTS; i++) {
        if (!ctx->grants[i].active) continue;
        const char *sc = ctx->grants[i].mode == 3u ? "readwrite" : (ctx->grants[i].mode == 2u ? "write" : "read");
        size_t nl = strlen(ctx->grants[i].name);
        char hdr[48]; int hl = snprintf(hdr, sizeof(hdr), "%llu\t%s\t", (unsigned long long)ctx->grants[i].id, sc);
        if (hl < 0) continue;
        if (len + (size_t)hl + nl + 1u > cap) {
            while (cap < len + (size_t)hl + nl + 1u) cap *= 2u;
            uint8_t *nb = (uint8_t *)realloc(out, cap);
            if (!nb) { free(out); *out_len = 0u; return NULL; }
            out = nb;
        }
        memcpy(out + len, hdr, (size_t)hl); len += (size_t)hl;
        memcpy(out + len, ctx->grants[i].name, nl); sanitize_display((char *)out + len, nl);
        len += nl; out[len++] = '\n';
    }
    *out_len = len; return out;
}

static void recovery_load(slime_desktop_v1_t *ctx) {
    free(ctx->recovery_name); free(ctx->recovery_data);
    ctx->recovery_name = NULL; ctx->recovery_data = NULL; ctx->recovery_len = 0u; ctx->has_recovery = 0;
    char *path = join_state_path(ctx, "recovery.slmr"); if (!path) return;
    size_t len = 0u; uint8_t *buf = read_meta_file(path, SLIME_DESKTOP_CLIPBOARD_MAX + 4128u, &len); free(path);
    if (!buf || len < 20u) { free(buf); return; }
    uint32_t magic = 0u, ver = 0u, nl = 0u, bl = 0u, csum = 0u;
    memcpy(&magic, buf, 4u); memcpy(&ver, buf + 4u, 4u); memcpy(&nl, buf + 8u, 4u);
    memcpy(&bl, buf + 12u, 4u); memcpy(&csum, buf + len - 4u, 4u);
    size_t payload = len - 20u;
    if (magic != SLIME_DESKTOP_RECOVERY_MAGIC || ver != 1u || nl == 0u || nl > 4096u || bl > SLIME_DESKTOP_CLIPBOARD_MAX ||
        nl > payload || bl != payload - nl || fnv1a_32(buf + 8u, len - 12u) != csum ||
        !utf8_valid_no_nul(buf + 16u, nl) || !utf8_valid_no_nul(buf + 16u + nl, bl)) { free(buf); return; }
    char *nm = (char *)malloc(nl + 1u); uint8_t *body = bl ? (uint8_t *)malloc(bl) : NULL;
    if (!nm || (bl && !body)) { free(nm); free(body); free(buf); return; }
    memcpy(nm, buf + 16u, nl); nm[nl] = '\0'; sanitize_display(nm, nl);
    if (bl) memcpy(body, buf + 16u + nl, bl);
    free(buf); ctx->recovery_name = nm; ctx->recovery_data = body; ctx->recovery_len = bl; ctx->has_recovery = 1;
}

static slime_io_err_t recovery_save(slime_desktop_v1_t *ctx, const char *name, const uint8_t *data, size_t len) {
    const char *nm = (name && name[0]) ? name : "Untitled.txt"; size_t nl = strlen(nm);
    if (len > SLIME_DESKTOP_CLIPBOARD_MAX || nl == 0u || nl > 4096u || !utf8_valid_no_nul(data, len) || !utf8_valid_no_nul((const uint8_t *)nm, nl)) return SLIME_IO_ERR_INVALID_INPUT;
    char *nm_copy = dup_cstr(nm); uint8_t *bd_copy = len ? (uint8_t *)malloc(len) : NULL;
    if (!nm_copy || (len && !bd_copy)) { free(nm_copy); free(bd_copy); return SLIME_IO_ERR_NO_SPACE; }
    sanitize_display(nm_copy, nl); if (len) memcpy(bd_copy, data, len);
    char *path = join_state_path(ctx, "recovery.slmr"); slime_io_err_t err = SLIME_IO_OK;
    if (path) {
        size_t off = 0u; uint8_t *buf = (uint8_t *)malloc(20u + nl + len);
        if (!buf) err = SLIME_IO_ERR_NO_SPACE;
        else {
            uint32_t magic = SLIME_DESKTOP_RECOVERY_MAGIC, ver = 1u, nl32 = (uint32_t)nl, bl32 = (uint32_t)len;
            buf_put(buf, &off, &magic, 4u); buf_put(buf, &off, &ver, 4u);
            buf_put(buf, &off, &nl32, 4u); buf_put(buf, &off, &bl32, 4u);
            buf_put(buf, &off, nm_copy, nl); if (len) buf_put(buf, &off, bd_copy, len);
            uint32_t csum = fnv1a_32(buf + 8u, off - 8u); buf_put(buf, &off, &csum, 4u);
            err = write_file_atomic(ctx, path, buf, off); free(buf);
        }
        free(path);
    }
    if (err != SLIME_IO_OK) { free(nm_copy); free(bd_copy); return err; }
    free(ctx->recovery_name); free(ctx->recovery_data);
    ctx->recovery_name = nm_copy; ctx->recovery_data = bd_copy; ctx->recovery_len = len; ctx->has_recovery = 1;
    return SLIME_IO_OK;
}

static void recovery_clear(slime_desktop_v1_t *ctx) {
    char *path = join_state_path(ctx, "recovery.slmr");
    if (path) { (void)SLIME_UNLINK(path); (void)sync_parent_dir(path); free(path); }
    free(ctx->recovery_name); free(ctx->recovery_data);
    ctx->recovery_name = NULL; ctx->recovery_data = NULL; ctx->recovery_len = 0u; ctx->has_recovery = 0;
}

#if defined(_WIN32)
static int win_lookup_state_id(char *out, size_t cap) { char exe[MAX_PATH], sub[256], raw[MAX_PATH], loc[MAX_PATH], tmp[MAX_PATH]; HKEY root = NULL, app = NULL; DWORD n = GetModuleFileNameA(NULL, exe, MAX_PATH), i = 0, sl, vl, ty, er; if (!n || n >= MAX_PATH) return 0; while (n > 0 && exe[n - 1] != '\\' && exe[n - 1] != '/') n--; exe[n ? n - 1 : 0] = '\0'; if (RegOpenKeyExA(HKEY_CURRENT_USER, "Software\\Slime\\Apps", 0, KEY_READ, &root) != ERROR_SUCCESS) return 0; while (sl = (DWORD)sizeof(sub), (er = RegEnumKeyExA(root, i++, sub, &sl, NULL, NULL, NULL, NULL)) != ERROR_NO_MORE_ITEMS) { if (er == ERROR_MORE_DATA) continue; if (er != ERROR_SUCCESS || RegOpenKeyExA(root, sub, 0, KEY_READ, &app) != ERROR_SUCCESS) continue; vl = (DWORD)(sizeof(raw) - 1u); ty = 0; const char *lp = raw; if (RegQueryValueExA(app, "InstallLocation", NULL, &ty, (LPBYTE)raw, &vl) == ERROR_SUCCESS && (ty == REG_SZ || ty == REG_EXPAND_SZ)) { raw[vl] = '\0'; if (ty == REG_EXPAND_SZ) { DWORD en = ExpandEnvironmentStringsA(raw, loc, MAX_PATH); if (en && en < MAX_PATH) lp = loc; } snprintf(tmp, sizeof(tmp), "%s", lp); size_t ll = strlen(tmp); while (ll > 0 && (tmp[ll - 1] == '\\' || tmp[ll - 1] == '/')) tmp[--ll] = '\0'; if (!_stricmp(tmp, exe) && (vl = (DWORD)(cap - 1u), RegQueryValueExA(app, "StateId", NULL, &ty, (LPBYTE)out, &vl) == ERROR_SUCCESS) && ty == REG_SZ && vl > 0) { out[vl] = '\0'; RegCloseKey(app); RegCloseKey(root); return 1; } } RegCloseKey(app); } RegCloseKey(root); return 0; }
#endif
static void init_state_store(slime_desktop_v1_t *ctx) {
    const char *raw_id = getenv("SLIME_DESKTOP_APP_ID");
#if defined(_WIN32)
    char reg_id[52]; if ((!raw_id || !raw_id[0]) && win_lookup_state_id(reg_id, sizeof(reg_id))) raw_id = reg_id;
#endif
    char id[52]; size_t k = 0u;
    if (raw_id) for (size_t i = 0; raw_id[i] && k < 48u; i++) {
        unsigned char c = (unsigned char)raw_id[i];
        if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '_' || c == '-') id[k++] = (char)c;
    }
    if (!k) memcpy(id, "slime-app", 10u); else id[k] = '\0';
    ctx->app_id = dup_cstr(id);
    const char *env_dir = getenv("SLIME_DESKTOP_STATE_DIR");
    if (env_dir && env_dir[0]) ctx->state_dir = dup_cstr(env_dir);
#if defined(SLIME_HAS_SDL3)
    else if (ctx->sdl_ready) {
#if defined(__APPLE__)
        const char *root = getenv("HOME"), *fmt = "%s/Library/Application Support/Slime-%s";
#elif defined(_WIN32)
        const char *root = getenv("LOCALAPPDATA"), *fmt = "%s\\Slime-%s";
#else
        const char *root = getenv("XDG_STATE_HOME"), *fmt = "%s/slime-%s";
        if (!root || !root[0]) { root = getenv("HOME"); fmt = "%s/.local/state/slime-%s"; }
#endif
        if (root && root[0]) { size_t n = strlen(root) + strlen(id) + 48u; ctx->state_dir = (char *)malloc(n); if (ctx->state_dir) snprintf(ctx->state_dir, n, fmt, root, id); }
    }
#endif
    if (ctx->state_dir) {
#if !defined(_WIN32)
        cleanup_orphan_save_temps_in_dir(ctx->state_dir);
#endif
        grant_load(ctx); recovery_load(ctx);
    }
}

static void destroy_state_store(slime_desktop_v1_t *ctx) {
    for (size_t i = 0; i < MAX_GRANTS; i++) { free(ctx->grants[i].name); free(ctx->grants[i].path); }
    free(ctx->recovery_name); free(ctx->recovery_data); free(ctx->state_dir); free(ctx->app_id);
}

static file_slot_t *file_slot_alloc(slime_desktop_v1_t *ctx, int is_save, uint32_t *out_slot) {
    for (uint32_t i = 0; i < MAX_FILES; i++) if (!ctx->files[i].alive) {
        file_slot_t *f = &ctx->files[i]; uint32_t next_gen = f->gen + 1u ? f->gen + 1u : 1u;
        file_slot_reset(f); f->gen = next_gen; f->is_save = is_save; *out_slot = i; return f;
    }
    return NULL;
}

static void file_finish_grant(
    file_slot_t *f, uint32_t slot, uint64_t *out_file,
    char *name_buf, size_t name_cap, size_t *out_name_len
) {
    f->alive = 1;
    *out_file = make_handle(slot, f->gen);
    size_t n = strlen(f->name);
    if (name_buf && name_cap > 0) {
        size_t wrote = copy_str_utf8(name_buf, name_cap, f->name, n);
        if (out_name_len) *out_name_len = wrote;
    } else if (out_name_len) {
        *out_name_len = n;
    }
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

    uint32_t slot = 0;
    file_slot_t *f = file_slot_alloc(ctx, is_save, &slot);
    if (!f) return SLIME_IO_ERR_LIMIT_EXCEEDED;

    if (filter_spec && !is_save && strcmp(filter_spec, "slime:grants") == 0) {
        size_t len = 0u;
        uint8_t *list = grant_format_list(ctx, &len);
        if (!list) { file_slot_reset(f); return SLIME_IO_ERR_NO_SPACE; }
        f->mem = list; f->mem_len = len; f->mem_cap = len;
        f->name = dup_cstr("grants");
    } else if (filter_spec && is_save && strcmp(filter_spec, "slime:grant-revoke") == 0) {
        f->special_kind = FILE_KIND_GRANT_REVOKE;
        f->name = dup_cstr("grant-revoke");
    } else if (filter_spec && !is_save && strcmp(filter_spec, "slime:recovery") == 0) {
        if (!ctx->has_recovery || !ctx->recovery_name) { file_slot_reset(f); return SLIME_IO_ERR_NOT_FOUND; }
        size_t nl = strlen(ctx->recovery_name), total = nl + 1u + ctx->recovery_len;
        uint8_t *buf = (uint8_t *)malloc(total);
        if (!buf) { file_slot_reset(f); return SLIME_IO_ERR_NO_SPACE; }
        memcpy(buf, ctx->recovery_name, nl); buf[nl] = '\n';
        if (ctx->recovery_len) memcpy(buf + nl + 1u, ctx->recovery_data, ctx->recovery_len);
        f->mem = buf; f->mem_len = total; f->mem_cap = total;
        f->name = dup_cstr(ctx->recovery_name);
    } else if (filter_spec && is_save && strcmp(filter_spec, "slime:recovery") == 0) {
        f->special_kind = FILE_KIND_RECOVERY;
        f->name = dup_cstr(default_name && default_name[0] ? default_name : "Untitled.txt");
    } else if (!is_save && ctx->has_replay_open) {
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
    } else if (!is_save && w->pending_drop_path) {
        f->path = w->pending_drop_path; w->pending_drop_path = NULL;
        f->name = dup_cstr(path_basename(f->path));
        if (!f->name) { file_slot_reset(f); return SLIME_IO_ERR_NO_SPACE; }
        slime_io_err_t gerr = grant_record(ctx, f->path, f->name, GRANT_READ, &f->grant_id);
        if (gerr != SLIME_IO_OK) { file_slot_reset(f); return gerr; }
    } else if (is_save && ctx->has_replay_save) {
        f->name = dup_cstr(ctx->replay_save_name ? ctx->replay_save_name : "");
        if (!f->name) return SLIME_IO_ERR_NO_SPACE;
        ctx->has_replay_save = 0;
    } else if (ctx->kind == SLIME_DESKTOP_BACKEND_HEADLESS &&
               (ctx->options & SLIME_DESKTOP_FLAG_VIRTUAL_PICKER)) {
        /* Queued responses take priority. Only copy a display name. Never
         * populate f->path or register a grant from an application hint. */
        f->name = dup_cstr(path_basename(default_name ? default_name : ""));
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
        f->name = dup_cstr(path_basename(f->path));
        if (!f->name) { file_slot_reset(f); return SLIME_IO_ERR_NO_SPACE; }
        slime_io_err_t gerr = grant_record(ctx, f->path, f->name, is_save ? GRANT_WRITE : GRANT_READ, &f->grant_id);
        if (gerr != SLIME_IO_OK) { file_slot_reset(f); return gerr; }
#else
        (void)default_name;
        return SLIME_IO_ERR_CANCELLED;
#endif
    }
    if (!f->name) { file_slot_reset(f); return SLIME_IO_ERR_NO_SPACE; }
    file_finish_grant(f, slot, out_file, name_buf, name_cap, out_name_len);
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
    if (f->is_save || f->revoked || (f->grant_id && !grant_is_active(ctx, f->grant_id))) {
        return SLIME_IO_ERR_PERMISSION_DENIED;
    }
    if (offset > (uint64_t)LONG_MAX) return SLIME_IO_ERR_INVALID_INPUT;
    if (cap == 0u) { *out_read = 0u; return SLIME_IO_OK; }
    if (f->path) {
#if !defined(_WIN32)
        int fd = open(f->path, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
        if (fd < 0) return errno_to_io(errno);
        struct stat st;
        if (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode)) { close(fd); return SLIME_IO_ERR_INVALID_INPUT; }
        FILE *fp = fdopen(fd, "rb");
        if (!fp) { int e = errno; close(fd); return errno_to_io(e); }
#else
        FILE *fp = fopen(f->path, "rb");
        if (!fp) return errno_to_io(errno);
#endif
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
    if (!f->is_save || f->revoked || (f->grant_id && !grant_is_active(ctx, f->grant_id))) {
        save_temp_discard(f);
        return SLIME_IO_ERR_PERMISSION_DENIED;
    }
    *out_written = 0u;
    if (f->save_failed) return f->save_error ? f->save_error : SLIME_IO_ERR_IO;
    if (f->path && f->special_kind == FILE_KIND_NORMAL) {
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
    if (f->special_kind == FILE_KIND_GRANT_REVOKE) {
        result = f->save_failed ? (f->save_error ? f->save_error : SLIME_IO_ERR_IO)
               : grant_revoke_spec(ctx, f->pending, f->pending_len);
    } else if (f->special_kind == FILE_KIND_RECOVERY) {
        if (f->save_failed) result = f->save_error ? f->save_error : SLIME_IO_ERR_IO;
        else if (f->pending_len == 0u) recovery_clear(ctx);
        else result = recovery_save(ctx, f->name, f->pending, f->pending_len);
    } else if (f->is_save && f->save_started) {
        if (f->save_failed || f->revoked || (f->grant_id && !grant_is_active(ctx, f->grant_id))) {
            result = f->save_failed && f->save_error ? f->save_error : SLIME_IO_ERR_PERMISSION_DENIED;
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
    uint32_t slot = 0;
    file_slot_t *f = file_slot_alloc(ctx, is_save, &slot);
    if (!f) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    f->path = dup_cstr(path);
    f->name = dup_cstr(path_basename(path));
    if (!f->path || !f->name) { file_slot_reset(f); return SLIME_IO_ERR_NO_SPACE; }
    slime_io_err_t gerr = grant_record(ctx, f->path, f->name, is_save ? GRANT_WRITE : GRANT_READ, &f->grant_id);
    if (gerr != SLIME_IO_OK) { file_slot_reset(f); return gerr; }
    file_finish_grant(f, slot, out_file, name_buf, name_cap, out_name_len);
    return SLIME_IO_OK;
}
#endif
