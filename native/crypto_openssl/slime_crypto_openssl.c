/*
 * Slime D05 native cryptography provider backed by OpenSSL libcrypto (EVP API).
 *
 * All cryptographic primitives delegate to OpenSSL's long-audited EVP/RAND/CRYPTO
 * implementations. No legacy algorithms (MD5, SHA-1, DES, RC4, ECB, CBC, raw RSA)
 * are exposed. Buffers holding key material or failed plaintext are wiped with
 * OPENSSL_cleanse().
 */
#include "slime_crypto.h"

#include <limits.h>
#include <stdint.h>
#include <string.h>

#include <openssl/core_names.h>
#include <openssl/crypto.h>
#include <openssl/evp.h>
#include <openssl/kdf.h>
#include <openssl/params.h>
#include <openssl/rand.h>

static int ranges_overlap(const uint8_t *a, size_t a_len, const uint8_t *b, size_t b_len) {
    if (a_len == 0 || b_len == 0 || !a || !b) {
        return 0;
    }
    uintptr_t a0 = (uintptr_t)a;
    uintptr_t b0 = (uintptr_t)b;
    if (a0 < b0) {
        return (b0 - a0) < a_len;
    }
    return (a0 - b0) < b_len;
}

static int is_all_zero_ct(const uint8_t *buf, size_t len) {
    uint8_t acc = 0;
    for (size_t i = 0; i < len; i++) {
        acc |= buf[i];
    }
    return acc == 0;
}

/* Constant-time check that 32-byte little-endian scalar S satisfies S < L,
 * where L = 2^252 + 27742317777372353535851937790883648493 (RFC 8032 §5.1). */
static int ed25519_scalar_is_canonical(const uint8_t s[32]) {
    static const uint8_t L[32] = {
        0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58,
        0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde, 0x14,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10
    };
    uint32_t borrow = 0;
    for (size_t i = 0; i < 32; i++) {
        uint32_t diff = (uint32_t)s[i] - (uint32_t)L[i] - borrow;
        borrow = (diff >> 31) & 1U;
    }
    return (int)borrow; /* borrow == 1 iff s < L */
}

/* Reject all 8 canonical small-order Edwards25519 points plus non-canonical
 * sign encodings of x=0 (10 encodings with y < p), and reject all y >= p. */
static int ed25519_is_small_order(const uint8_t pt[32]) {
    static const uint8_t SMALL_ORDER[10][32] = {
        /* (sqrt(-1), 0) and (-sqrt(-1), 0), order 4 */
        {0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,
         0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00},
        {0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,
         0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x80},
        /* (0, 1) identity, sign=0 and non-canonical sign=1 */
        {0x01,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,
         0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00},
        {0x01,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,
         0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x80},
        /* (0, -1) order 2, sign=0 and non-canonical sign=1 */
        {0xec,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,
         0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0x7f},
        {0xec,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,
         0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff},
        /* (±x_8, y_8), canonical order 8 */
        {0xc7,0x17,0x6a,0x70,0x3d,0x4d,0xd8,0x4f,0xba,0x3c,0x0b,0x76,0x0d,0x10,0x67,0x0f,
         0x2a,0x20,0x53,0xfa,0x2c,0x39,0xcc,0xc6,0x4e,0xc7,0xfd,0x77,0x92,0xac,0x03,0x7a},
        {0xc7,0x17,0x6a,0x70,0x3d,0x4d,0xd8,0x4f,0xba,0x3c,0x0b,0x76,0x0d,0x10,0x67,0x0f,
         0x2a,0x20,0x53,0xfa,0x2c,0x39,0xcc,0xc6,0x4e,0xc7,0xfd,0x77,0x92,0xac,0x03,0xfa},
        /* (±x_8, -y_8) where -y_8 = p - y_8 < p, canonical order 8 */
        {0x26,0xe8,0x95,0x8f,0xc2,0xb2,0x27,0xb0,0x45,0xc3,0xf4,0x89,0xf2,0xef,0x98,0xf0,
         0xd5,0xdf,0xac,0x05,0xd3,0xc6,0x33,0x39,0xb1,0x38,0x02,0x88,0x6d,0x53,0xfc,0x05},
        {0x26,0xe8,0x95,0x8f,0xc2,0xb2,0x27,0xb0,0x45,0xc3,0xf4,0x89,0xf2,0xef,0x98,0xf0,
         0xd5,0xdf,0xac,0x05,0xd3,0xc6,0x33,0x39,0xb1,0x38,0x02,0x88,0x6d,0x53,0xfc,0x85},
    };
    /* Also reject non-canonical y >= p (p = 2^255 - 19). */
    static const uint8_t P[32] = {
        0xed, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f
    };
    uint8_t y[32];
    memcpy(y, pt, 32);
    y[31] &= 0x7f;
    uint32_t borrow = 0;
    for (size_t i = 0; i < 32; i++) {
        uint32_t diff = (uint32_t)y[i] - (uint32_t)P[i] - borrow;
        borrow = (diff >> 31) & 1U;
    }
    int non_canonical = (borrow == 0);
    int hit = non_canonical;
    for (size_t k = 0; k < 10; k++) {
        hit |= (CRYPTO_memcmp(pt, SMALL_ORDER[k], 32) == 0);
    }
    return hit;
}

const char *slime_crypto_backend_name(void) {
    return "openssl";
}

const char *slime_crypto_provider_version(void) {
    return OpenSSL_version(OPENSSL_VERSION);
}

int slime_crypto_ct_eq(const uint8_t *a, const uint8_t *b, size_t len) {
    if (len == 0) {
        return 1;
    }
    if (!a || !b) {
        return 0;
    }
    return CRYPTO_memcmp(a, b, len) == 0 ? 1 : 0;
}

void slime_crypto_zero(void *buf, size_t len) {
    if (buf && len > 0) {
        OPENSSL_cleanse(buf, len);
    }
}

int slime_crypto_random_bytes(uint8_t *out, size_t len) {
    if (len == 0) {
        return SLIME_CRYPTO_OK;
    }
    if (!out || len > (size_t)INT_MAX) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    if (RAND_bytes(out, (int)len) != 1) {
        OPENSSL_cleanse(out, len);
        return SLIME_CRYPTO_ERR_RNG;
    }
    return SLIME_CRYPTO_OK;
}

int slime_crypto_nonce_gen_init(slime_crypto_nonce_gen_t *gen, uint32_t prefix) {
    if (!gen) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    gen->prefix = prefix;
    gen->counter = 0;
    gen->exhausted = 0;
    return SLIME_CRYPTO_OK;
}

int slime_crypto_nonce_gen_init_random(slime_crypto_nonce_gen_t *gen) {
    if (!gen) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    uint8_t buf[4];
    int rc = slime_crypto_random_bytes(buf, sizeof(buf));
    if (rc != SLIME_CRYPTO_OK) {
        return rc;
    }
    uint32_t prefix = ((uint32_t)buf[0] << 24)
        | ((uint32_t)buf[1] << 16)
        | ((uint32_t)buf[2] << 8)
        | (uint32_t)buf[3];
    OPENSSL_cleanse(buf, sizeof(buf));
    return slime_crypto_nonce_gen_init(gen, prefix);
}

int slime_crypto_nonce_gen_next(
    slime_crypto_nonce_gen_t *gen,
    uint8_t out_nonce[SLIME_CRYPTO_NONCE_LEN]) {
    if (!gen || !out_nonce) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    if (gen->exhausted) {
        OPENSSL_cleanse(out_nonce, SLIME_CRYPTO_NONCE_LEN);
        return SLIME_CRYPTO_ERR_NONCE_EXHAUSTED;
    }
    uint32_t p = gen->prefix;
    uint64_t c = gen->counter;
    out_nonce[0] = (uint8_t)(p >> 24);
    out_nonce[1] = (uint8_t)(p >> 16);
    out_nonce[2] = (uint8_t)(p >> 8);
    out_nonce[3] = (uint8_t)p;
    out_nonce[4] = (uint8_t)(c >> 56);
    out_nonce[5] = (uint8_t)(c >> 48);
    out_nonce[6] = (uint8_t)(c >> 40);
    out_nonce[7] = (uint8_t)(c >> 32);
    out_nonce[8] = (uint8_t)(c >> 24);
    out_nonce[9] = (uint8_t)(c >> 16);
    out_nonce[10] = (uint8_t)(c >> 8);
    out_nonce[11] = (uint8_t)c;
    if (c == UINT64_MAX) {
        gen->exhausted = 1;
    } else {
        gen->counter = c + 1U;
    }
    return SLIME_CRYPTO_OK;
}

static int digest_oneshot(const EVP_MD *md, const uint8_t *msg, size_t msg_len, uint8_t *out, unsigned int expected) {
    if (!out || (msg_len > 0 && !msg)) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    unsigned int out_len = 0;
    uint8_t empty = 0;
    const uint8_t *src = msg_len > 0 ? msg : &empty;
    if (EVP_Digest(src, msg_len, out, &out_len, md, NULL) != 1 || out_len != expected) {
        OPENSSL_cleanse(out, expected);
        return SLIME_CRYPTO_ERR_INTERNAL;
    }
    return SLIME_CRYPTO_OK;
}

int slime_crypto_sha256(const uint8_t *msg, size_t msg_len, uint8_t out[SLIME_CRYPTO_SHA256_LEN]) {
    return digest_oneshot(EVP_sha256(), msg, msg_len, out, SLIME_CRYPTO_SHA256_LEN);
}

int slime_crypto_sha512(const uint8_t *msg, size_t msg_len, uint8_t out[SLIME_CRYPTO_SHA512_LEN]) {
    return digest_oneshot(EVP_sha512(), msg, msg_len, out, SLIME_CRYPTO_SHA512_LEN);
}

static int hmac_sha256_var(
    const uint8_t *key,
    size_t key_len,
    const uint8_t *msg,
    size_t msg_len,
    uint8_t out_tag[SLIME_CRYPTO_SHA256_LEN]) {
    if (!out_tag || (key_len > 0 && !key) || (msg_len > 0 && !msg)) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    int rc = SLIME_CRYPTO_ERR_INTERNAL;
    EVP_MAC *mac = EVP_MAC_fetch(NULL, "HMAC", NULL);
    EVP_MAC_CTX *ctx = NULL;
    if (!mac) {
        goto done;
    }
    ctx = EVP_MAC_CTX_new(mac);
    if (!ctx) {
        goto done;
    }
    char digest_name[] = "SHA256";
    OSSL_PARAM params[2] = {
        OSSL_PARAM_construct_utf8_string(OSSL_MAC_PARAM_DIGEST, digest_name, 0),
        OSSL_PARAM_construct_end()
    };
    uint8_t empty = 0;
    const uint8_t *k = key_len > 0 ? key : &empty;
    const uint8_t *m = msg_len > 0 ? msg : &empty;
    size_t out_len = 0;
    if (EVP_MAC_init(ctx, k, key_len, params) != 1
        || EVP_MAC_update(ctx, m, msg_len) != 1
        || EVP_MAC_final(ctx, out_tag, &out_len, SLIME_CRYPTO_SHA256_LEN) != 1
        || out_len != SLIME_CRYPTO_SHA256_LEN) {
        OPENSSL_cleanse(out_tag, SLIME_CRYPTO_SHA256_LEN);
        goto done;
    }
    rc = SLIME_CRYPTO_OK;
done:
    EVP_MAC_CTX_free(ctx);
    EVP_MAC_free(mac);
    return rc;
}

int slime_crypto_hmac_sha256(
    const uint8_t key[SLIME_CRYPTO_KEY_LEN],
    const uint8_t *msg,
    size_t msg_len,
    uint8_t out_tag[SLIME_CRYPTO_SHA256_LEN]) {
    if (!key) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    return hmac_sha256_var(key, SLIME_CRYPTO_KEY_LEN, msg, msg_len, out_tag);
}

int slime_crypto_hmac_sha256_verify(
    const uint8_t key[SLIME_CRYPTO_KEY_LEN],
    const uint8_t *msg,
    size_t msg_len,
    const uint8_t expected_tag[SLIME_CRYPTO_SHA256_LEN]) {
    if (!key || !expected_tag) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    uint8_t actual[SLIME_CRYPTO_SHA256_LEN];
    int rc = slime_crypto_hmac_sha256(key, msg, msg_len, actual);
    if (rc != SLIME_CRYPTO_OK) {
        OPENSSL_cleanse(actual, sizeof(actual));
        return rc;
    }
    int ok = CRYPTO_memcmp(actual, expected_tag, SLIME_CRYPTO_SHA256_LEN) == 0;
    OPENSSL_cleanse(actual, sizeof(actual));
    return ok ? SLIME_CRYPTO_OK : SLIME_CRYPTO_ERR_BAD_TAG;
}

int slime_crypto_hkdf_extract(
    const uint8_t *salt,
    size_t salt_len,
    const uint8_t *ikm,
    size_t ikm_len,
    uint8_t out_prk[SLIME_CRYPTO_SHA256_LEN]) {
    if (!out_prk || (salt_len > 0 && !salt) || (ikm_len > 0 && !ikm)) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    uint8_t zero_salt[SLIME_CRYPTO_SHA256_LEN];
    memset(zero_salt, 0, sizeof(zero_salt));
    const uint8_t *s = salt_len > 0 ? salt : zero_salt;
    size_t slen = salt_len > 0 ? salt_len : sizeof(zero_salt);
    return hmac_sha256_var(s, slen, ikm, ikm_len, out_prk);
}

int slime_crypto_hkdf_expand(
    const uint8_t prk[SLIME_CRYPTO_SHA256_LEN],
    const uint8_t *info,
    size_t info_len,
    uint8_t *out,
    size_t out_len) {
    if (!prk || !out || (info_len > 0 && !info)) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    if (out_len > SLIME_CRYPTO_HKDF_MAX_LEN) {
        return SLIME_CRYPTO_ERR_LENGTH;
    }
    if (out_len == 0) {
        return SLIME_CRYPTO_OK;
    }
    int rc = SLIME_CRYPTO_ERR_INTERNAL;
    EVP_KDF *kdf = EVP_KDF_fetch(NULL, "HKDF", NULL);
    EVP_KDF_CTX *ctx = NULL;
    if (!kdf) {
        goto done;
    }
    ctx = EVP_KDF_CTX_new(kdf);
    if (!ctx) {
        goto done;
    }
    char digest_name[] = "SHA256";
    int mode = EVP_KDF_HKDF_MODE_EXPAND_ONLY;
    uint8_t empty = 0;
    const uint8_t *inf = info_len > 0 ? info : &empty;
    OSSL_PARAM params[5] = {
        OSSL_PARAM_construct_int(OSSL_KDF_PARAM_MODE, &mode),
        OSSL_PARAM_construct_utf8_string(OSSL_KDF_PARAM_DIGEST, digest_name, 0),
        OSSL_PARAM_construct_octet_string(OSSL_KDF_PARAM_KEY, (void *)prk, SLIME_CRYPTO_SHA256_LEN),
        OSSL_PARAM_construct_octet_string(OSSL_KDF_PARAM_INFO, (void *)inf, info_len),
        OSSL_PARAM_construct_end()
    };
    if (EVP_KDF_derive(ctx, out, out_len, params) != 1) {
        OPENSSL_cleanse(out, out_len);
        goto done;
    }
    rc = SLIME_CRYPTO_OK;
done:
    EVP_KDF_CTX_free(ctx);
    EVP_KDF_free(kdf);
    return rc;
}

int slime_crypto_hkdf_sha256(
    const uint8_t *ikm,
    size_t ikm_len,
    const uint8_t *salt,
    size_t salt_len,
    const uint8_t *info,
    size_t info_len,
    uint8_t *out,
    size_t out_len) {
    if ((ikm_len > 0 && !ikm) || (salt_len > 0 && !salt) || (info_len > 0 && !info) || !out) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    if (out_len > SLIME_CRYPTO_HKDF_MAX_LEN) {
        return SLIME_CRYPTO_ERR_LENGTH;
    }
    uint8_t prk[SLIME_CRYPTO_SHA256_LEN];
    int rc = slime_crypto_hkdf_extract(salt, salt_len, ikm, ikm_len, prk);
    if (rc == SLIME_CRYPTO_OK) {
        rc = slime_crypto_hkdf_expand(prk, info, info_len, out, out_len);
    }
    OPENSSL_cleanse(prk, sizeof(prk));
    return rc;
}

int slime_crypto_aead_seal(
    const uint8_t key[SLIME_CRYPTO_KEY_LEN],
    const uint8_t nonce[SLIME_CRYPTO_NONCE_LEN],
    const uint8_t *aad,
    size_t aad_len,
    const uint8_t *pt,
    size_t pt_len,
    uint8_t *out_sealed,
    size_t out_cap,
    size_t *out_len) {
    if (!key || !nonce || !out_sealed || !out_len || (aad_len > 0 && !aad) || (pt_len > 0 && !pt)) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    if (pt_len > (size_t)INT_MAX || aad_len > (size_t)INT_MAX || pt_len > SIZE_MAX - SLIME_CRYPTO_TAG_LEN) {
        return SLIME_CRYPTO_ERR_LENGTH;
    }
    size_t need = pt_len + SLIME_CRYPTO_TAG_LEN;
    if (out_cap < need) {
        return SLIME_CRYPTO_ERR_LENGTH;
    }
    if (ranges_overlap(pt, pt_len, out_sealed, need)
        || ranges_overlap(aad, aad_len, out_sealed, need)
        || ranges_overlap(key, SLIME_CRYPTO_KEY_LEN, out_sealed, need)
        || ranges_overlap(nonce, SLIME_CRYPTO_NONCE_LEN, out_sealed, need)) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    *out_len = 0;
    int rc = SLIME_CRYPTO_ERR_INTERNAL;
    EVP_CIPHER_CTX *ctx = EVP_CIPHER_CTX_new();
    if (!ctx) {
        return rc;
    }
    int len = 0;
    int total = 0;
    uint8_t empty = 0;
    if (EVP_EncryptInit_ex(ctx, EVP_chacha20_poly1305(), NULL, NULL, NULL) != 1) {
        goto done;
    }
    if (EVP_CIPHER_CTX_ctrl(ctx, EVP_CTRL_AEAD_SET_IVLEN, SLIME_CRYPTO_NONCE_LEN, NULL) != 1) {
        goto done;
    }
    if (EVP_EncryptInit_ex(ctx, NULL, NULL, key, nonce) != 1) {
        goto done;
    }
    if (aad_len > 0) {
        if (EVP_EncryptUpdate(ctx, NULL, &len, aad, (int)aad_len) != 1) {
            goto done;
        }
    }
    if (pt_len > 0) {
        if (EVP_EncryptUpdate(ctx, out_sealed, &len, pt, (int)pt_len) != 1) {
            goto done;
        }
        total += len;
    }
    if (EVP_EncryptFinal_ex(ctx, out_sealed + total, &len) != 1) {
        goto done;
    }
    total += len;
    if ((size_t)total != pt_len) {
        goto done;
    }
    if (EVP_CIPHER_CTX_ctrl(ctx, EVP_CTRL_AEAD_GET_TAG, SLIME_CRYPTO_TAG_LEN, out_sealed + pt_len) != 1) {
        goto done;
    }
    (void)empty;
    *out_len = need;
    rc = SLIME_CRYPTO_OK;
done:
    if (rc != SLIME_CRYPTO_OK) {
        OPENSSL_cleanse(out_sealed, need);
        *out_len = 0;
    }
    EVP_CIPHER_CTX_free(ctx);
    return rc;
}

int slime_crypto_aead_open(
    const uint8_t key[SLIME_CRYPTO_KEY_LEN],
    const uint8_t nonce[SLIME_CRYPTO_NONCE_LEN],
    const uint8_t *aad,
    size_t aad_len,
    const uint8_t *sealed,
    size_t sealed_len,
    uint8_t *out_pt,
    size_t out_cap,
    size_t *out_len) {
    if (!key || !nonce || !sealed || !out_len || (aad_len > 0 && !aad)) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    *out_len = 0;
    if (sealed_len < SLIME_CRYPTO_TAG_LEN) {
        return SLIME_CRYPTO_ERR_BAD_TAG;
    }
    size_t pt_len = sealed_len - SLIME_CRYPTO_TAG_LEN;
    if (pt_len > (size_t)INT_MAX || aad_len > (size_t)INT_MAX) {
        return SLIME_CRYPTO_ERR_LENGTH;
    }
    if (pt_len > 0 && !out_pt) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    if (out_cap < pt_len) {
        return SLIME_CRYPTO_ERR_LENGTH;
    }
    if (ranges_overlap(sealed, sealed_len, out_pt, pt_len)
        || ranges_overlap(aad, aad_len, out_pt, pt_len)
        || ranges_overlap(key, SLIME_CRYPTO_KEY_LEN, out_pt, pt_len)
        || ranges_overlap(nonce, SLIME_CRYPTO_NONCE_LEN, out_pt, pt_len)) {
        return SLIME_CRYPTO_ERR_INVAL;
    }

    /* Compute Poly1305 one-time key (RFC 8439 §2.6), authenticate ciphertext via
     * OpenSSL EVP_MAC("POLY1305"), verify with CRYPTO_memcmp(), and mask output
     * unconditionally. This avoids EVP_DecryptFinal_ex() tag-failure error-queue
     * timing differences observed in OpenSSL 4.1.1 (~66 ns). */
    int rc = SLIME_CRYPTO_ERR_INTERNAL;
    uint8_t iv16[16];
    uint8_t zeros32[32];
    uint8_t otk[32];
    uint8_t actual_tag[SLIME_CRYPTO_TAG_LEN];
    uint8_t pad16[16];
    uint8_t lens16[16];
    memset(iv16, 0, sizeof(iv16));
    memset(zeros32, 0, sizeof(zeros32));
    memset(otk, 0, sizeof(otk));
    memset(actual_tag, 0, sizeof(actual_tag));
    memset(pad16, 0, sizeof(pad16));
    /* OpenSSL EVP_chacha20 IV is 16 bytes: 32-bit LE counter || 12-byte nonce. */
    memcpy(iv16 + 4, nonce, SLIME_CRYPTO_NONCE_LEN);

    EVP_CIPHER_CTX *cctx = EVP_CIPHER_CTX_new();
    EVP_MAC *mac = EVP_MAC_fetch(NULL, "POLY1305", NULL);
    EVP_MAC_CTX *mctx = mac ? EVP_MAC_CTX_new(mac) : NULL;
    if (!cctx || !mac || !mctx) {
        goto done;
    }
    int len = 0;
    if (EVP_EncryptInit_ex(cctx, EVP_chacha20(), NULL, key, iv16) != 1
        || EVP_EncryptUpdate(cctx, otk, &len, zeros32, 32) != 1
        || len != 32) {
        goto done;
    }
    size_t mac_len = 0;
    if (EVP_MAC_init(mctx, otk, sizeof(otk), NULL) != 1) {
        goto done;
    }
    if (aad_len > 0 && EVP_MAC_update(mctx, aad, aad_len) != 1) {
        goto done;
    }
    size_t aad_pad = (16U - (aad_len & 15U)) & 15U;
    if (aad_pad > 0 && EVP_MAC_update(mctx, pad16, aad_pad) != 1) {
        goto done;
    }
    if (pt_len > 0 && EVP_MAC_update(mctx, sealed, pt_len) != 1) {
        goto done;
    }
    size_t ct_pad = (16U - (pt_len & 15U)) & 15U;
    if (ct_pad > 0 && EVP_MAC_update(mctx, pad16, ct_pad) != 1) {
        goto done;
    }
    uint64_t al = (uint64_t)aad_len;
    uint64_t cl = (uint64_t)pt_len;
    for (size_t i = 0; i < 8; i++) {
        lens16[i] = (uint8_t)(al >> (8U * i));
        lens16[8 + i] = (uint8_t)(cl >> (8U * i));
    }
    if (EVP_MAC_update(mctx, lens16, sizeof(lens16)) != 1
        || EVP_MAC_final(mctx, actual_tag, &mac_len, sizeof(actual_tag)) != 1
        || mac_len != SLIME_CRYPTO_TAG_LEN) {
        goto done;
    }

    /* Decrypt with block counter = 1 unconditionally (identical work for valid & invalid). */
    iv16[0] = 1;
    if (EVP_DecryptInit_ex(cctx, EVP_chacha20(), NULL, key, iv16) != 1) {
        goto done;
    }
    int total = 0;
    if (pt_len > 0) {
        if (EVP_DecryptUpdate(cctx, out_pt, &len, sealed, (int)pt_len) != 1) {
            goto done;
        }
        total = len;
    }
    int ok = (CRYPTO_memcmp(actual_tag, sealed + pt_len, SLIME_CRYPTO_TAG_LEN) == 0)
        & ((size_t)total == pt_len);
    uint8_t keep_mask = (uint8_t)(0U - (uint32_t)(ok & 1));
    volatile uint8_t *vout = out_pt;
    for (size_t i = 0; i < pt_len; i++) {
        vout[i] = (uint8_t)(vout[i] & keep_mask);
    }
    *out_len = ok ? pt_len : 0;
    rc = ok ? SLIME_CRYPTO_OK : SLIME_CRYPTO_ERR_BAD_TAG;
done:
    OPENSSL_cleanse(iv16, sizeof(iv16));
    OPENSSL_cleanse(otk, sizeof(otk));
    OPENSSL_cleanse(actual_tag, sizeof(actual_tag));
    if (rc != SLIME_CRYPTO_OK && rc != SLIME_CRYPTO_ERR_BAD_TAG && out_pt && pt_len > 0) {
        OPENSSL_cleanse(out_pt, pt_len);
        *out_len = 0;
    }
    EVP_MAC_CTX_free(mctx);
    EVP_MAC_free(mac);
    EVP_CIPHER_CTX_free(cctx);
    return rc;
}

int slime_crypto_x25519_public_key(
    const uint8_t sk[SLIME_CRYPTO_X25519_LEN],
    uint8_t out_pk[SLIME_CRYPTO_X25519_LEN]) {
    if (!sk || !out_pk) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    EVP_PKEY *pkey = EVP_PKEY_new_raw_private_key(EVP_PKEY_X25519, NULL, sk, SLIME_CRYPTO_X25519_LEN);
    if (!pkey) {
        OPENSSL_cleanse(out_pk, SLIME_CRYPTO_X25519_LEN);
        return SLIME_CRYPTO_ERR_INTERNAL;
    }
    size_t pk_len = SLIME_CRYPTO_X25519_LEN;
    int rc = SLIME_CRYPTO_ERR_INTERNAL;
    if (EVP_PKEY_get_raw_public_key(pkey, out_pk, &pk_len) == 1 && pk_len == SLIME_CRYPTO_X25519_LEN) {
        rc = SLIME_CRYPTO_OK;
    } else {
        OPENSSL_cleanse(out_pk, SLIME_CRYPTO_X25519_LEN);
    }
    EVP_PKEY_free(pkey);
    return rc;
}

int slime_crypto_x25519_agree(
    const uint8_t sk[SLIME_CRYPTO_X25519_LEN],
    const uint8_t peer_pk[SLIME_CRYPTO_X25519_LEN],
    uint8_t out_shared[SLIME_CRYPTO_KEY_LEN]) {
    if (!sk || !peer_pk || !out_shared) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    int rc = SLIME_CRYPTO_ERR_INTERNAL;
    EVP_PKEY *priv = EVP_PKEY_new_raw_private_key(EVP_PKEY_X25519, NULL, sk, SLIME_CRYPTO_X25519_LEN);
    EVP_PKEY *peer = EVP_PKEY_new_raw_public_key(EVP_PKEY_X25519, NULL, peer_pk, SLIME_CRYPTO_X25519_LEN);
    EVP_PKEY_CTX *ctx = NULL;
    if (!priv || !peer) {
        goto done;
    }
    ctx = EVP_PKEY_CTX_new(priv, NULL);
    if (!ctx) {
        goto done;
    }
    size_t secret_len = SLIME_CRYPTO_KEY_LEN;
    if (EVP_PKEY_derive_init(ctx) != 1 || EVP_PKEY_derive_set_peer(ctx, peer) != 1) {
        rc = SLIME_CRYPTO_ERR_LOW_ORDER;
        goto done;
    }
    if (EVP_PKEY_derive(ctx, out_shared, &secret_len) != 1 || secret_len != SLIME_CRYPTO_KEY_LEN) {
        rc = SLIME_CRYPTO_ERR_LOW_ORDER;
        goto done;
    }
    if (is_all_zero_ct(out_shared, SLIME_CRYPTO_KEY_LEN)) {
        rc = SLIME_CRYPTO_ERR_LOW_ORDER;
        goto done;
    }
    rc = SLIME_CRYPTO_OK;
done:
    if (rc != SLIME_CRYPTO_OK) {
        OPENSSL_cleanse(out_shared, SLIME_CRYPTO_KEY_LEN);
    }
    EVP_PKEY_CTX_free(ctx);
    EVP_PKEY_free(peer);
    EVP_PKEY_free(priv);
    return rc;
}

int slime_crypto_ed25519_public_key(
    const uint8_t seed[SLIME_CRYPTO_ED25519_SEED_LEN],
    uint8_t out_pk[SLIME_CRYPTO_ED25519_PK_LEN]) {
    if (!seed || !out_pk) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    EVP_PKEY *pkey = EVP_PKEY_new_raw_private_key(EVP_PKEY_ED25519, NULL, seed, SLIME_CRYPTO_ED25519_SEED_LEN);
    if (!pkey) {
        OPENSSL_cleanse(out_pk, SLIME_CRYPTO_ED25519_PK_LEN);
        return SLIME_CRYPTO_ERR_INTERNAL;
    }
    size_t pk_len = SLIME_CRYPTO_ED25519_PK_LEN;
    int rc = SLIME_CRYPTO_ERR_INTERNAL;
    if (EVP_PKEY_get_raw_public_key(pkey, out_pk, &pk_len) == 1 && pk_len == SLIME_CRYPTO_ED25519_PK_LEN) {
        rc = SLIME_CRYPTO_OK;
    } else {
        OPENSSL_cleanse(out_pk, SLIME_CRYPTO_ED25519_PK_LEN);
    }
    EVP_PKEY_free(pkey);
    return rc;
}

int slime_crypto_ed25519_sign(
    const uint8_t seed[SLIME_CRYPTO_ED25519_SEED_LEN],
    const uint8_t *msg,
    size_t msg_len,
    uint8_t out_sig[SLIME_CRYPTO_ED25519_SIG_LEN]) {
    if (!seed || !out_sig || (msg_len > 0 && !msg)) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    int rc = SLIME_CRYPTO_ERR_INTERNAL;
    EVP_PKEY *pkey = EVP_PKEY_new_raw_private_key(EVP_PKEY_ED25519, NULL, seed, SLIME_CRYPTO_ED25519_SEED_LEN);
    EVP_MD_CTX *ctx = EVP_MD_CTX_new();
    if (!pkey || !ctx) {
        goto done;
    }
    uint8_t empty = 0;
    const uint8_t *src = msg_len > 0 ? msg : &empty;
    size_t sig_len = SLIME_CRYPTO_ED25519_SIG_LEN;
    if (EVP_DigestSignInit(ctx, NULL, NULL, NULL, pkey) == 1
        && EVP_DigestSign(ctx, out_sig, &sig_len, src, msg_len) == 1
        && sig_len == SLIME_CRYPTO_ED25519_SIG_LEN) {
        rc = SLIME_CRYPTO_OK;
    }
done:
    if (rc != SLIME_CRYPTO_OK) {
        OPENSSL_cleanse(out_sig, SLIME_CRYPTO_ED25519_SIG_LEN);
    }
    EVP_MD_CTX_free(ctx);
    EVP_PKEY_free(pkey);
    return rc;
}

int slime_crypto_ed25519_verify(
    const uint8_t pk[SLIME_CRYPTO_ED25519_PK_LEN],
    const uint8_t *msg,
    size_t msg_len,
    const uint8_t sig[SLIME_CRYPTO_ED25519_SIG_LEN]) {
    if (!pk || !sig || (msg_len > 0 && !msg)) {
        return SLIME_CRYPTO_ERR_INVAL;
    }
    if (!ed25519_scalar_is_canonical(sig + 32)
        || ed25519_is_small_order(pk)
        || ed25519_is_small_order(sig)) {
        return SLIME_CRYPTO_ERR_BAD_SIG;
    }
    int rc = SLIME_CRYPTO_ERR_BAD_SIG;
    EVP_PKEY *pkey = EVP_PKEY_new_raw_public_key(EVP_PKEY_ED25519, NULL, pk, SLIME_CRYPTO_ED25519_PK_LEN);
    EVP_MD_CTX *ctx = EVP_MD_CTX_new();
    if (!pkey || !ctx) {
        rc = SLIME_CRYPTO_ERR_INTERNAL;
        goto done;
    }
    uint8_t empty = 0;
    const uint8_t *src = msg_len > 0 ? msg : &empty;
    if (EVP_DigestVerifyInit(ctx, NULL, NULL, NULL, pkey) == 1
        && EVP_DigestVerify(ctx, sig, SLIME_CRYPTO_ED25519_SIG_LEN, src, msg_len) == 1) {
        rc = SLIME_CRYPTO_OK;
    }
done:
    EVP_MD_CTX_free(ctx);
    EVP_PKEY_free(pkey);
    return rc;
}
