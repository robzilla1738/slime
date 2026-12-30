
/* ============================================================================
 * Strict RFC 8259 canonical JSON serializer (duplicate key check + key sort)
 * ============================================================================ */

typedef struct {
    const char *src;
    size_t len;
    size_t pos;
    uint32_t depth;
} jparser_t;

typedef struct {
    char *key;
    size_t key_len;
    char *raw_canon;
    size_t raw_len;
} jmember_t;

static void jskip_ws(jparser_t *p) {
    while (p->pos < p->len) {
        char c = p->src[p->pos];
        if (c == ' ' || c == '\t' || c == '\r' || c == '\n') p->pos++;
        else break;
    }
}

static bool append_utf8_cp(byte_buf_t *out, uint32_t cp) {
    uint8_t b[4];
    if (cp <= 0x7fu) {
        b[0] = (uint8_t)cp;
        return buf_push(out, b, 1u);
    }
    if (cp <= 0x7ffu) {
        b[0] = (uint8_t)(0xc0u | (cp >> 6));
        b[1] = (uint8_t)(0x80u | (cp & 0x3fu));
        return buf_push(out, b, 2u);
    }
    if (cp <= 0xffffu) {
        b[0] = (uint8_t)(0xe0u | (cp >> 12));
        b[1] = (uint8_t)(0x80u | ((cp >> 6) & 0x3fu));
        b[2] = (uint8_t)(0x80u | (cp & 0x3fu));
        return buf_push(out, b, 3u);
    }
    if (cp <= 0x10ffffu) {
        b[0] = (uint8_t)(0xf0u | (cp >> 18));
        b[1] = (uint8_t)(0x80u | ((cp >> 12) & 0x3fu));
        b[2] = (uint8_t)(0x80u | ((cp >> 6) & 0x3fu));
        b[3] = (uint8_t)(0x80u | (cp & 0x3fu));
        return buf_push(out, b, 4u);
    }
    return false;
}

static int parse_hex4(jparser_t *p, uint32_t *out_val) {
    if (p->pos + 4u > p->len) return -1;
    uint32_t v = 0u;
    for (int i = 0; i < 4; ++i) {
        char c = p->src[p->pos++];
        v <<= 4;
        if (c >= '0' && c <= '9') v |= (uint32_t)(c - '0');
        else if (c >= 'a' && c <= 'f') v |= (uint32_t)(c - 'a' + 10);
        else if (c >= 'A' && c <= 'F') v |= (uint32_t)(c - 'A' + 10);
        else return -1;
    }
    *out_val = v;
    return 0;
}

static bool write_canon_str(byte_buf_t *out, const uint8_t *s, size_t len) {
    if (!buf_push_u8(out, '"')) return false;
    static const char hex[] = "0123456789abcdef";
    for (size_t i = 0u; i < len; ++i) {
        uint8_t c = s[i];
        if (c == '"') { if (!buf_push(out, "\\\"", 2u)) return false; }
        else if (c == '\\') { if (!buf_push(out, "\\\\", 2u)) return false; }
        else if (c == '\b') { if (!buf_push(out, "\\b", 2u)) return false; }
        else if (c == '\f') { if (!buf_push(out, "\\f", 2u)) return false; }
        else if (c == '\n') { if (!buf_push(out, "\\n", 2u)) return false; }
        else if (c == '\r') { if (!buf_push(out, "\\r", 2u)) return false; }
        else if (c == '\t') { if (!buf_push(out, "\\t", 2u)) return false; }
        else if (c < 0x20u) {
            char esc[6] = { '\\', 'u', '0', '0', hex[(c >> 4) & 0xf], hex[c & 0xf] };
            if (!buf_push(out, esc, 6u)) return false;
        } else {
            if (!buf_push_u8(out, c)) return false;
        }
    }
    return buf_push_u8(out, '"');
}

static int jparse_string_decoded(jparser_t *p, byte_buf_t *decoded) {
    if (p->pos >= p->len || p->src[p->pos] != '"') return SLIME_DB_ERR_INVALID_SQL;
    p->pos++;
    while (p->pos < p->len) {
        uint8_t c = (uint8_t)p->src[p->pos++];
        if (c == '"') return SLIME_DB_OK;
        if (c < 0x20u) return SLIME_DB_ERR_INVALID_SQL;
        if (c == '\\') {
            if (p->pos >= p->len) return SLIME_DB_ERR_INVALID_SQL;
            char e = p->src[p->pos++];
            uint8_t ch;
            if (e == '"' || e == '\\' || e == '/') ch = (uint8_t)e;
            else if (e == 'b') ch = '\b';
            else if (e == 'f') ch = '\f';
            else if (e == 'n') ch = '\n';
            else if (e == 'r') ch = '\r';
            else if (e == 't') ch = '\t';
            else if (e == 'u') {
                uint32_t hi = 0u;
                if (parse_hex4(p, &hi) != 0) return SLIME_DB_ERR_INVALID_SQL;
                if (hi >= 0xd800u && hi <= 0xdbffu) {
                    if (p->pos + 2u > p->len || p->src[p->pos] != '\\' || p->src[p->pos + 1u] != 'u') {
                        return SLIME_DB_ERR_INVALID_SQL;
                    }
                    p->pos += 2u;
                    uint32_t lo = 0u;
                    if (parse_hex4(p, &lo) != 0 || lo < 0xdc00u || lo > 0xdfffu) {
                        return SLIME_DB_ERR_INVALID_SQL;
                    }
                    hi = 0x10000u + (((hi - 0xd800u) << 10) | (lo - 0xdc00u));
                } else if (hi >= 0xdc00u && hi <= 0xdfffu) {
                    return SLIME_DB_ERR_INVALID_SQL;
                }
                if (!append_utf8_cp(decoded, hi)) return SLIME_DB_ERR_OTHER;
                continue;
            } else {
                return SLIME_DB_ERR_INVALID_SQL;
            }
            if (!buf_push_u8(decoded, ch)) return SLIME_DB_ERR_OTHER;
        } else {
            if (!buf_push_u8(decoded, c)) return SLIME_DB_ERR_OTHER;
        }
    }
    return SLIME_DB_ERR_INVALID_SQL;
}

static int jmember_cmp(const void *a, const void *b) {
    const jmember_t *ma = (const jmember_t *)a;
    const jmember_t *mb = (const jmember_t *)b;
    size_t n = ma->key_len < mb->key_len ? ma->key_len : mb->key_len;
    int c = n > 0u ? memcmp(ma->key, mb->key, n) : 0;
    if (c != 0) return c;
    if (ma->key_len < mb->key_len) return -1;
    if (ma->key_len > mb->key_len) return 1;
    return 0;
}

static int jparse_value(jparser_t *p, byte_buf_t *out) {
    jskip_ws(p);
    if (p->pos >= p->len) return SLIME_DB_ERR_INVALID_SQL;
    char c = p->src[p->pos];

    if (c == '"') {
        byte_buf_t dec = {0};
        int rc = jparse_string_decoded(p, &dec);
        if (rc == SLIME_DB_OK && !write_canon_str(out, dec.data, dec.len)) rc = SLIME_DB_ERR_OTHER;
        free(dec.data);
        return rc;
    }
    if (c == '{') {
        if (++p->depth > SLIME_JSON_MAX_DEPTH) return SLIME_DB_ERR_RANGE;
        p->pos++;
        jskip_ws(p);
        jmember_t *members = NULL;
        size_t count = 0u, cap = 0u;
        int rc = SLIME_DB_OK;
        if (p->pos < p->len && p->src[p->pos] == '}') {
            p->pos++;
        } else {
            while (true) {
                jskip_ws(p);
                byte_buf_t key = {0};
                rc = jparse_string_decoded(p, &key);
                if (rc != SLIME_DB_OK) { free(key.data); break; }
                jskip_ws(p);
                if (p->pos >= p->len || p->src[p->pos] != ':') {
                    free(key.data);
                    rc = SLIME_DB_ERR_INVALID_SQL;
                    break;
                }
                p->pos++;
                byte_buf_t val = {0};
                rc = jparse_value(p, &val);
                if (rc != SLIME_DB_OK) { free(key.data); free(val.data); break; }
                if (count == cap) {
                    size_t next = cap == 0u ? 8u : cap * 2u;
                    jmember_t *grown = (jmember_t *)slime_store_realloc(members, next * sizeof(jmember_t));
                    if (!grown) { free(key.data); free(val.data); rc = SLIME_DB_ERR_OTHER; break; }
                    members = grown;
                    cap = next;
                }
                members[count].key = (char *)key.data;
                members[count].key_len = key.len;
                members[count].raw_canon = (char *)val.data;
                members[count].raw_len = val.len;
                count++;
                jskip_ws(p);
                if (p->pos >= p->len) { rc = SLIME_DB_ERR_INVALID_SQL; break; }
                if (p->src[p->pos] == '}') { p->pos++; break; }
                if (p->src[p->pos] != ',') { rc = SLIME_DB_ERR_INVALID_SQL; break; }
                p->pos++;
            }
        }
        if (rc == SLIME_DB_OK && count > 1u) {
            qsort(members, count, sizeof(jmember_t), jmember_cmp);
            for (size_t i = 1u; i < count; ++i) {
                if (jmember_cmp(&members[i - 1u], &members[i]) == 0) {
                    rc = SLIME_DB_ERR_UNIQUE_CONFLICT;
                    break;
                }
            }
        }
        if (rc == SLIME_DB_OK) {
            bool ok = buf_push_u8(out, '{');
            for (size_t i = 0u; ok && i < count; ++i) {
                if (i > 0u) ok = buf_push_u8(out, ',');
                ok = ok && write_canon_str(out, (const uint8_t *)members[i].key, members[i].key_len);
                ok = ok && buf_push_u8(out, ':');
                ok = ok && buf_push(out, members[i].raw_canon, members[i].raw_len);
            }
            ok = ok && buf_push_u8(out, '}');
            if (!ok) rc = SLIME_DB_ERR_OTHER;
        }
        for (size_t i = 0u; i < count; ++i) {
            free(members[i].key);
            free(members[i].raw_canon);
        }
        free(members);
        p->depth--;
        return rc;
    }
    if (c == '[') {
        if (++p->depth > SLIME_JSON_MAX_DEPTH) return SLIME_DB_ERR_RANGE;
        p->pos++;
        jskip_ws(p);
        if (!buf_push_u8(out, '[')) return SLIME_DB_ERR_OTHER;
        if (p->pos < p->len && p->src[p->pos] == ']') {
            p->pos++;
            p->depth--;
            return buf_push_u8(out, ']') ? SLIME_DB_OK : SLIME_DB_ERR_OTHER;
        }
        size_t idx = 0u;
        while (true) {
            if (idx++ > 0u && !buf_push_u8(out, ',')) return SLIME_DB_ERR_OTHER;
            int rc = jparse_value(p, out);
            if (rc != SLIME_DB_OK) return rc;
            jskip_ws(p);
            if (p->pos >= p->len) return SLIME_DB_ERR_INVALID_SQL;
            if (p->src[p->pos] == ']') { p->pos++; break; }
            if (p->src[p->pos] != ',') return SLIME_DB_ERR_INVALID_SQL;
            p->pos++;
        }
        p->depth--;
        return buf_push_u8(out, ']') ? SLIME_DB_OK : SLIME_DB_ERR_OTHER;
    }
    if (c == 't' && p->pos + 4u <= p->len && memcmp(p->src + p->pos, "true", 4u) == 0) {
        p->pos += 4u;
        return buf_push(out, "true", 4u) ? SLIME_DB_OK : SLIME_DB_ERR_OTHER;
    }
    if (c == 'f' && p->pos + 5u <= p->len && memcmp(p->src + p->pos, "false", 5u) == 0) {
        p->pos += 5u;
        return buf_push(out, "false", 5u) ? SLIME_DB_OK : SLIME_DB_ERR_OTHER;
    }
    if (c == 'n' && p->pos + 4u <= p->len && memcmp(p->src + p->pos, "null", 4u) == 0) {
        p->pos += 4u;
        return buf_push(out, "null", 4u) ? SLIME_DB_OK : SLIME_DB_ERR_OTHER;
    }
    if (c == '-' || (c >= '0' && c <= '9')) {
        size_t start = p->pos;
        if (p->src[p->pos] == '-') p->pos++;
        if (p->pos >= p->len) return SLIME_DB_ERR_INVALID_SQL;
        if (p->src[p->pos] == '0') {
            p->pos++;
            if (p->pos < p->len && p->src[p->pos] >= '0' && p->src[p->pos] <= '9') {
                return SLIME_DB_ERR_INVALID_SQL; /* leading zero */
            }
        } else if (p->src[p->pos] >= '1' && p->src[p->pos] <= '9') {
            while (p->pos < p->len && p->src[p->pos] >= '0' && p->src[p->pos] <= '9') p->pos++;
        } else {
            return SLIME_DB_ERR_INVALID_SQL;
        }
        if (p->pos < p->len && p->src[p->pos] == '.') {
            p->pos++;
            if (p->pos >= p->len || p->src[p->pos] < '0' || p->src[p->pos] > '9') {
                return SLIME_DB_ERR_INVALID_SQL;
            }
            while (p->pos < p->len && p->src[p->pos] >= '0' && p->src[p->pos] <= '9') p->pos++;
        }
        if (p->pos < p->len && (p->src[p->pos] == 'e' || p->src[p->pos] == 'E')) {
            p->pos++;
            if (p->pos < p->len && (p->src[p->pos] == '+' || p->src[p->pos] == '-')) p->pos++;
            if (p->pos >= p->len || p->src[p->pos] < '0' || p->src[p->pos] > '9') {
                return SLIME_DB_ERR_INVALID_SQL;
            }
            while (p->pos < p->len && p->src[p->pos] >= '0' && p->src[p->pos] <= '9') p->pos++;
        }
        return buf_push(out, p->src + start, p->pos - start) ? SLIME_DB_OK : SLIME_DB_ERR_OTHER;
    }
    return SLIME_DB_ERR_INVALID_SQL;
}

int slime_store_v1_canon_json(
    const char *input,
    size_t input_len,
    char *out_buf,
    size_t out_cap,
    size_t *out_len
) {
    if ((!input && input_len > 0u) || !out_len) return SLIME_DB_ERR_RANGE;
    if (input_len == 0u || !valid_utf8((const uint8_t *)input, input_len)) {
        return SLIME_DB_ERR_INVALID_SQL;
    }
    jparser_t p = { input, input_len, 0u, 0u };
    byte_buf_t out = {0};
    int rc = jparse_value(&p, &out);
    if (rc == SLIME_DB_OK) {
        jskip_ws(&p);
        if (p.pos != p.len) rc = SLIME_DB_ERR_INVALID_SQL;
    }
    if (rc != SLIME_DB_OK) {
        free(out.data);
        return rc;
    }
    *out_len = out.len;
    if (!out_buf || out.len > out_cap) {
        free(out.data);
        return SLIME_DB_ERR_RANGE;
    }
    if (out.len > 0u) memcpy(out_buf, out.data, out.len);
    free(out.data);
    return SLIME_DB_OK;
}
