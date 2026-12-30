
void slime_set_trap_table_json(const char *json) {
#ifndef SLIME_FREESTANDING
    if (g_trap_json_owned && g_trap_json) {
        free(g_trap_json);
    }
    g_trap_json = (char *)json;
    g_trap_json_owned = 0;
#else
    (void)json;
#endif
}

int slime_load_trap_table(const char *path) {
#ifndef SLIME_FREESTANDING
    if (!path || !path[0]) return 0;
    FILE *fp = fopen(path, "rb");
    if (!fp) return 0;
    if (fseek(fp, 0, SEEK_END) != 0) { fclose(fp); return 0; }
    long sz = ftell(fp);
    if (sz < 0 || fseek(fp, 0, SEEK_SET) != 0) { fclose(fp); return 0; }
    char *buf = (char *)malloc((size_t)sz + 1);
    if (!buf) { fclose(fp); return 0; }
    size_t got = fread(buf, 1, (size_t)sz, fp);
    fclose(fp);
    if (got != (size_t)sz) { free(buf); return 0; }
    buf[sz] = '\0';
    if (g_trap_json_owned && g_trap_json) free(g_trap_json);
    g_trap_json = buf;
    g_trap_json_owned = 1;
    return 1;
#else
    (void)path;
    return 0;
#endif
}

uint32_t slime_frame_push(uint32_t func_id) {
    uint32_t saved = g_frame_depth;
    if (saved < SLIME_MAX_FRAMES) {
        g_frame_funcs[saved] = func_id;
        g_frame_sites[saved] = SLIME_TRAP_SITE_NONE;
    }
    if (g_frame_depth < 0xffffffffu) g_frame_depth++;
    return saved;
}

void slime_frame_set_site(uint32_t depth, uint32_t site_id) {
    if (depth < SLIME_MAX_FRAMES) {
        g_frame_sites[depth] = site_id;
    }
}

void slime_frame_restore(uint32_t depth) {
    g_frame_depth = depth;
}

void slime_set_trap_site_id(uint32_t site_id) {
    g_last_site_id = site_id;
}

SLIME_NORETURN void slime_trap_site(int32_t code, uint32_t site_id, uint64_t val0, uint64_t val1) {
    int32_t exit_code = (code > 0 && code < 126) ? code : SLIME_TRAP_PANIC;
    if (site_id == SLIME_TRAP_SITE_NONE) {
        site_id = g_last_site_id;
    }
#ifndef SLIME_FREESTANDING
    if (!g_trap_json) {
        const char *env_path = getenv("SLIME_TRAPS_PATH");
        if (env_path && env_path[0]) {
            (void)slime_load_trap_table(env_path);
        }
    }
    SlimeSiteInfo site;
    memset(&site, 0, sizeof(site));
    int has_site = json_find_site(g_trap_json, site_id, &site);
    const char *kind = (has_site && site.code == exit_code) ? site.operand_kind : default_operand_kind(exit_code);
    const char *sdetail = (has_site && site.code == exit_code) ? site.detail : "";
    char detail[512];
    format_trap_detail_c(kind, val0, val1, exit_code, sdetail, detail, sizeof(detail));
    if (g_trap_handler) {
        g_trap_handler(exit_code, detail, has_site ? site.file : 0, has_site ? site.line : 0);
    }
    fprintf(stderr, "trap [%d] %s: %s", (int)exit_code, slime_trap_name(exit_code), detail);
    if (has_site && (site.file[0] || site.function[0] || site.expr[0])) {
        fprintf(stderr, "\n  at ");
        if (site.file[0]) {
            fprintf(stderr, "%s", site.file);
            if (site.line > 0) fprintf(stderr, ":%u:%u", (unsigned)site.line, (unsigned)site.col);
        } else {
            fprintf(stderr, "<unknown>");
        }
        if (site.function[0]) fprintf(stderr, " in %s", site.function);
        if (site.expr[0]) fprintf(stderr, " (%s)", site.expr);
    }
    uint32_t count = g_frame_depth < SLIME_MAX_FRAMES ? g_frame_depth : SLIME_MAX_FRAMES;
    if (count > 0) {
        fprintf(stderr, "\n  stack:");
        for (uint32_t idx = 0; idx < count; idx++) {
            uint32_t slot = count - 1 - idx;
            SlimeFuncInfo fi;
            memset(&fi, 0, sizeof(fi));
            int has_fn = json_find_func(g_trap_json, g_frame_funcs[slot], &fi);
            const char *fname = (has_fn && fi.name[0]) ? fi.name : ((idx == 0 && has_site && site.function[0]) ? site.function : "<unknown>");
            fprintf(stderr, "\n    %u: %s", (unsigned)idx, fname);
            if (idx == 0 && has_site && site.file[0]) {
                if (site.line > 0) fprintf(stderr, " (%s:%u:%u)", site.file, (unsigned)site.line, (unsigned)site.col);
                else fprintf(stderr, " (%s)", site.file);
            } else if (g_frame_sites[slot] != SLIME_TRAP_SITE_NONE) {
                SlimeSiteInfo cs;
                memset(&cs, 0, sizeof(cs));
                if (json_find_site(g_trap_json, g_frame_sites[slot], &cs) && cs.file[0]) {
                    if (cs.line > 0) fprintf(stderr, " (%s:%u:%u)", cs.file, (unsigned)cs.line, (unsigned)cs.col);
                    else fprintf(stderr, " (%s)", cs.file);
                } else if (has_fn && fi.file[0]) {
                    if (fi.line > 0) fprintf(stderr, " (%s:%u:%u)", fi.file, (unsigned)fi.line, (unsigned)fi.col);
                    else fprintf(stderr, " (%s)", fi.file);
                }
            } else if (has_fn && fi.file[0]) {
                if (fi.line > 0) fprintf(stderr, " (%s:%u:%u)", fi.file, (unsigned)fi.line, (unsigned)fi.col);
                else fprintf(stderr, " (%s)", fi.file);
            }
        }
    }
    fputc('\n', stderr);
    fflush(stderr);
    exit((int)exit_code);
#else
    if (g_trap_handler) {
        g_trap_handler(exit_code, 0, 0, 0);
    }
    (void)val0;
    (void)val1;
#if defined(__GNUC__) || defined(__clang__)
    __builtin_trap();
#else
    for (;;) {}
#endif
#endif
}
