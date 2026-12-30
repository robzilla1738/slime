
static uint32_t crc32_update(uint32_t crc, const uint8_t *data, size_t len) {
    for (size_t i = 0; i < len; i++) {
        crc ^= (uint32_t)data[i];
        for (int b = 0; b < 8; b++) {
            uint32_t mask = -(crc & 1u);
            crc = (crc >> 1) ^ (0xEDB88320u & mask);
        }
    }
    return crc;
}

static void adler32_update(uint32_t *s1, uint32_t *s2, const uint8_t *data, size_t len) {
    uint32_t a = *s1;
    uint32_t b = *s2;
    for (size_t i = 0; i < len; i++) {
        a = (a + data[i]) % 65521u;
        b = (b + a) % 65521u;
    }
    *s1 = a;
    *s2 = b;
}

static int png_write_chunk(FILE *fp, const char type[4], const uint8_t *data, uint32_t len) {
    uint8_t len_be[4];
    uint8_t crc_be[4];
    write_be32(len_be, len);
    uint32_t crc = 0xFFFFFFFFu;
    crc = crc32_update(crc, (const uint8_t *)type, 4);
    if (len > 0 && data) {
        crc = crc32_update(crc, data, len);
    }
    write_be32(crc_be, ~crc);
    if (fwrite(len_be, 1, 4, fp) != 4) {
        return -1;
    }
    if (fwrite(type, 1, 4, fp) != 4) {
        return -1;
    }
    if (len > 0 && data && fwrite(data, 1, len, fp) != len) {
        return -1;
    }
    if (fwrite(crc_be, 1, 4, fp) != 4) {
        return -1;
    }
    return 0;
}

int slime_fb_write_png(const SlimeFrameBuffer *fb, const char *path) {
    if (!fb || !fb->pixels || !path || fb->width == 0 || fb->height == 0) {
        return -1;
    }
    /* Filtered scanline size: 1 filter byte + width * 4 RGBA bytes. */
    if (fb->width > 0x3FFFFFFFu) {
        return -1;
    }
    size_t row_bytes = (size_t)fb->width * 4u;
    size_t scan_bytes = 1u + row_bytes;
    if (scan_bytes > (size_t)-1 / (size_t)fb->height) {
        return -1;
    }
    size_t raw_len = scan_bytes * (size_t)fb->height;
    /* Cap raw_len well below 2 GiB so num_blocks and idat_len cannot wrap on 32-bit or 64-bit targets. */
    if (raw_len > 0x7F000000u) {
        return -1;
    }
    /* Stored DEFLATE stream: 2B zlib hdr + blocks (5B hdr + up to 65535B data) + 4B adler32. */
    size_t num_blocks = (raw_len + 65534u) / 65535u;
    if (num_blocks == 0) {
        num_blocks = 1;
    }
    size_t idat_len = 2u + num_blocks * 5u + raw_len + 4u;
    if (idat_len > 0x7FFFFFFFu) {
        return -1;
    }

    uint8_t *raw = (uint8_t *)slime_alloc(raw_len, 8);
    uint8_t *idat = (uint8_t *)slime_alloc(idat_len, 8);
    if (!raw || !idat) {
        slime_free(raw, raw_len);
        slime_free(idat, idat_len);
        return -1;
    }

    for (uint32_t y = 0; y < fb->height; y++) {
        uint8_t *dst = raw + (size_t)y * scan_bytes;
        dst[0] = 0; /* Filter type: None */
        memcpy(dst + 1, fb->pixels + (size_t)y * row_bytes, row_bytes);
    }

    size_t pos = 0;
    idat[pos++] = 0x78u; /* Zlib CMF: deflate, 32K window */
    idat[pos++] = 0x01u; /* Zlib FLG: FCHECK valid, no dict, fastest */
    uint32_t s1 = 1u;
    uint32_t s2 = 0u;
    size_t off = 0;
    while (off < raw_len) {
        size_t chunk = raw_len - off;
        if (chunk > 65535u) {
            chunk = 65535u;
        }
        uint8_t is_final = (off + chunk == raw_len) ? 1u : 0u;
        uint16_t len16 = (uint16_t)chunk;
        uint16_t nlen16 = (uint16_t)~len16;
        idat[pos++] = is_final;
        write_le16(idat + pos, len16);
        pos += 2;
        write_le16(idat + pos, nlen16);
        pos += 2;
        memcpy(idat + pos, raw + off, chunk);
        pos += chunk;
        adler32_update(&s1, &s2, raw + off, chunk);
        off += chunk;
    }
    uint32_t adler = (s2 << 16) | s1;
    write_be32(idat + pos, adler);
    pos += 4;

    FILE *fp = fopen(path, "wb");
    if (!fp) {
        slime_free(raw, raw_len);
        slime_free(idat, idat_len);
        return -1;
    }

    static const uint8_t png_sig[8] = { 137, 80, 78, 71, 13, 10, 26, 10 };
    uint8_t ihdr[13];
    write_be32(ihdr + 0, fb->width);
    write_be32(ihdr + 4, fb->height);
    ihdr[8] = 8;  /* bit depth */
    ihdr[9] = 6;  /* color type: RGBA */
    ihdr[10] = 0; /* compression */
    ihdr[11] = 0; /* filter */
    ihdr[12] = 0; /* interlace */

    int ok = 1;
    if (fwrite(png_sig, 1, 8, fp) != 8) {
        ok = 0;
    }
    if (ok && png_write_chunk(fp, "IHDR", ihdr, 13) != 0) {
        ok = 0;
    }
    if (ok && png_write_chunk(fp, "IDAT", idat, (uint32_t)pos) != 0) {
        ok = 0;
    }
    if (ok && png_write_chunk(fp, "IEND", 0, 0) != 0) {
        ok = 0;
    }
    if (fclose(fp) != 0) {
        ok = 0;
    }

    slime_free(raw, raw_len);
    slime_free(idat, idat_len);
    return ok ? 0 : -1;
}
