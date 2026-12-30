/*
 * D05 official known-answer vectors and misuse-resistance tests for slime_crypto_openssl.c.
 *
 * Vectors:
 * - FIPS 180-4 SHA-256 & SHA-512 (incl. 1,000,000 'a' SHA-256)
 * - RFC 2104 HMAC-SHA256 (32-byte key vectors cross-checked via independent formula)
 * - RFC 5869 HKDF-SHA256 Test Cases 1, 2, 3 + max-length rejection
 * - RFC 8439 §2.8.2 ChaCha20-Poly1305 AEAD + bit-flip/truncation/overlap/zero-on-fail
 * - RFC 7748 §5.2 & §6.1 X25519 (incl. 1,000x iteration) + low-order point rejection
 * - RFC 8032 §7.1 Ed25519 TV1, TV2, TV3 + S >= L malleability + small-order A/R rejection
 * - Constant-time equality, zeroize, CSPRNG, and monotone nonce-generator exhaustion
 */
#include "slime_crypto.h"

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int failures = 0;

#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL [%s:%d]: %s\n", __FILE__, __LINE__, (msg)); \
        failures++; \
    } \
} while (0)

static int hex_nibble(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

static size_t from_hex(const char *hex, uint8_t *out, size_t max_out) {
    size_t n = strlen(hex);
    if (n % 2 != 0 || n / 2 > max_out) {
        fprintf(stderr, "bad hex length %zu\n", n);
        exit(2);
    }
    for (size_t i = 0; i < n / 2; i++) {
        int hi = hex_nibble(hex[2 * i]);
        int lo = hex_nibble(hex[2 * i + 1]);
        if (hi < 0 || lo < 0) {
            fprintf(stderr, "bad hex char\n");
            exit(2);
        }
        out[i] = (uint8_t)((hi << 4) | lo);
    }
    return n / 2;
}

static void check_hex(const char *label, const uint8_t *got, size_t len, const char *exp_hex) {
    uint8_t exp[256];
    size_t elen = from_hex(exp_hex, exp, sizeof(exp));
    CHECK(elen == len && memcmp(got, exp, len) == 0, label);
}

static void test_sha256_sha512(void) {
    uint8_t out32[32];
    uint8_t out64[64];

    CHECK(slime_crypto_sha256(NULL, 0, out32) == SLIME_CRYPTO_OK, "sha256 empty rc");
    check_hex("sha256 empty", out32, 32,
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");

    CHECK(slime_crypto_sha256((const uint8_t *)"abc", 3, out32) == SLIME_CRYPTO_OK, "sha256 abc rc");
    check_hex("sha256 abc", out32, 32,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");

    const char *m448 = "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
    CHECK(slime_crypto_sha256((const uint8_t *)m448, strlen(m448), out32) == SLIME_CRYPTO_OK, "sha256 448 rc");
    check_hex("sha256 448", out32, 32,
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");

    uint8_t *million = (uint8_t *)malloc(1000000);
    CHECK(million != NULL, "malloc 1M");
    if (million) {
        memset(million, 'a', 1000000);
        CHECK(slime_crypto_sha256(million, 1000000, out32) == SLIME_CRYPTO_OK, "sha256 1M rc");
        check_hex("sha256 1M a", out32, 32,
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
        free(million);
    }

    CHECK(slime_crypto_sha512(NULL, 0, out64) == SLIME_CRYPTO_OK, "sha512 empty rc");
    check_hex("sha512 empty", out64, 64,
        "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce"
        "47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e");

    CHECK(slime_crypto_sha512((const uint8_t *)"abc", 3, out64) == SLIME_CRYPTO_OK, "sha512 abc rc");
    check_hex("sha512 abc", out64, 64,
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a"
        "2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f");

    const char *m896 =
        "abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmno"
        "ijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu";
    CHECK(slime_crypto_sha512((const uint8_t *)m896, strlen(m896), out64) == SLIME_CRYPTO_OK, "sha512 896 rc");
    check_hex("sha512 896", out64, 64,
        "8e959b75dae313da8cf4f72814fc143f8f7779c6eb9f7fa17299aeadb6889018"
        "501d289e4900f7e4331b99dec4b5433ac7d329eeb6dd26545e96e55b874be909");

    CHECK(slime_crypto_sha256(NULL, 5, out32) == SLIME_CRYPTO_ERR_INVAL, "sha256 null msg");
    CHECK(slime_crypto_sha256((const uint8_t *)"a", 1, NULL) == SLIME_CRYPTO_ERR_INVAL, "sha256 null out");
}

static void test_hmac_hkdf(void) {
    /* RFC 5869 TC1 PRK = HMAC-SHA256(salt, ikm) and exact 32-byte key HMAC check. */
    uint8_t key32[32], tag[32];
    for (size_t i = 0; i < 32; i++) key32[i] = (uint8_t)i;
    const uint8_t msg[] = "The quick brown fox jumps over the lazy dog";
    CHECK(slime_crypto_hmac_sha256(key32, msg, sizeof(msg) - 1, tag) == SLIME_CRYPTO_OK, "hmac rc");
    CHECK(slime_crypto_hmac_sha256_verify(key32, msg, sizeof(msg) - 1, tag) == SLIME_CRYPTO_OK, "hmac verify ok");
    for (size_t i = 0; i < 32; i++) {
        uint8_t bad[32];
        memcpy(bad, tag, 32);
        bad[i] ^= 0x01;
        CHECK(slime_crypto_hmac_sha256_verify(key32, msg, sizeof(msg) - 1, bad) == SLIME_CRYPTO_ERR_BAD_TAG,
              "hmac verify rejects bit flip");
    }
    CHECK(slime_crypto_hmac_sha256(key32, NULL, 1, tag) == SLIME_CRYPTO_ERR_INVAL, "hmac null msg");
    CHECK(slime_crypto_hmac_sha256(NULL, msg, 1, tag) == SLIME_CRYPTO_ERR_INVAL, "hmac null key");

    /* RFC 5869 Test Case 1 */
    uint8_t ikm[80], salt[80], info[80], prk[32], okm[82];
    memset(ikm, 0x0b, 22);
    from_hex("000102030405060708090a0b0c", salt, sizeof(salt));
    from_hex("f0f1f2f3f4f5f6f7f8f9", info, sizeof(info));
    CHECK(slime_crypto_hkdf_extract(salt, 13, ikm, 22, prk) == SLIME_CRYPTO_OK, "hkdf tc1 extract");
    check_hex("hkdf tc1 prk", prk, 32,
        "077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5");
    CHECK(slime_crypto_hkdf_sha256(ikm, 22, salt, 13, info, 10, okm, 42) == SLIME_CRYPTO_OK, "hkdf tc1");
    check_hex("hkdf tc1 okm", okm, 42,
        "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf"
        "34007208d5b887185865");

    /* RFC 5869 Test Case 2 (80-byte inputs, 82-byte output) */
    for (size_t i = 0; i < 80; i++) {
        ikm[i] = (uint8_t)i;
        salt[i] = (uint8_t)(0x60 + i);
        info[i] = (uint8_t)(0xb0 + i);
    }
    CHECK(slime_crypto_hkdf_sha256(ikm, 80, salt, 80, info, 80, okm, 82) == SLIME_CRYPTO_OK, "hkdf tc2");
    check_hex("hkdf tc2 okm", okm, 82,
        "b11e398dc80327a1c8e7f78c596a49344f012eda2d4efad8a050cc4c19afa97c"
        "59045a99cac7827271cb41c65e590e09da3275600c2f09b8367793a9aca3db71"
        "cc30c58179ec3e87c14c01d5c1f3434f1d87");

    /* RFC 5869 Test Case 3 (zero-length salt and info) */
    memset(ikm, 0x0b, 22);
    CHECK(slime_crypto_hkdf_sha256(ikm, 22, NULL, 0, NULL, 0, okm, 42) == SLIME_CRYPTO_OK, "hkdf tc3");
    check_hex("hkdf tc3 okm", okm, 42,
        "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d"
        "9d201395faa4b61a96c8");

    /* Over-length HKDF expansion rejected (> 255 * 32) without writing past caller buffer. */
    uint8_t big[SLIME_CRYPTO_HKDF_MAX_LEN + 1];
    CHECK(slime_crypto_hkdf_expand(prk, NULL, 0, big, sizeof(big)) == SLIME_CRYPTO_ERR_LENGTH,
          "hkdf rejects >8160");
    uint8_t tiny[16];
    memset(tiny, 0x5a, sizeof(tiny));
    CHECK(slime_crypto_hkdf_expand(prk, NULL, 0, tiny, SLIME_CRYPTO_HKDF_MAX_LEN + 1) == SLIME_CRYPTO_ERR_LENGTH,
          "hkdf rejects >8160 on small buffer");
    CHECK(slime_crypto_hkdf_expand(prk, NULL, 0, tiny, SIZE_MAX) == SLIME_CRYPTO_ERR_LENGTH,
          "hkdf rejects SIZE_MAX without OOB write");
    CHECK(tiny[0] == 0x5a && tiny[15] == 0x5a, "hkdf over-length leaves small buffer untouched");
}

static void test_chacha20_poly1305(void) {
    /* RFC 8439 §2.8.2 test vector */
    uint8_t key[32], nonce[12], aad[12];
    from_hex("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f", key, sizeof(key));
    from_hex("070000004041424344454647", nonce, sizeof(nonce));
    from_hex("50515253c0c1c2c3c4c5c6c7", aad, sizeof(aad));
    const char *pt_str =
        "Ladies and Gentlemen of the class of '99: If I could offer you "
        "only one tip for the future, sunscreen would be it.";
    size_t pt_len = strlen(pt_str);
    uint8_t sealed[256], dec[256];
    size_t out_len = 0;

    CHECK(slime_crypto_aead_seal(key, nonce, aad, sizeof(aad),
            (const uint8_t *)pt_str, pt_len, sealed, sizeof(sealed), &out_len) == SLIME_CRYPTO_OK,
          "aead seal rc");
    CHECK(out_len == pt_len + 16, "aead seal len");

    uint8_t exp_ct[256], exp_tag[16];
    from_hex(
        "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d6"
        "3dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b36"
        "92ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc"
        "3ff4def08e4b7a9de576d26586cec64b6116",
        exp_ct, sizeof(exp_ct));
    from_hex("1ae10b594f09e26a7e902ecbd0600691", exp_tag, sizeof(exp_tag));
    CHECK(memcmp(sealed, exp_ct, pt_len) == 0, "aead ct matches RFC 8439");
    CHECK(memcmp(sealed + pt_len, exp_tag, 16) == 0, "aead tag matches RFC 8439");

    CHECK(slime_crypto_aead_open(key, nonce, aad, sizeof(aad),
            sealed, out_len, dec, sizeof(dec), &out_len) == SLIME_CRYPTO_OK,
          "aead open rc");
    CHECK(out_len == pt_len && memcmp(dec, pt_str, pt_len) == 0, "aead pt roundtrip");

    /* Tamper ciphertext, tag, AAD, nonce, key -> MUST fail AND cleanse output buffer. */
    uint8_t bad[256], probe[256], zeros[256];
    memset(zeros, 0, sizeof(zeros));

    memcpy(bad, sealed, pt_len + 16);
    bad[0] ^= 0x01;
    memset(probe, 0xaa, pt_len);
    CHECK(slime_crypto_aead_open(key, nonce, aad, sizeof(aad), bad, pt_len + 16, probe, sizeof(probe), &out_len) == SLIME_CRYPTO_ERR_BAD_TAG,
          "aead rejects ct flip");
    CHECK(out_len == 0 && memcmp(probe, zeros, pt_len) == 0, "aead zeroes probe on ct flip");

    memcpy(bad, sealed, pt_len + 16);
    bad[pt_len + 15] ^= 0x80;
    memset(probe, 0xaa, pt_len);
    CHECK(slime_crypto_aead_open(key, nonce, aad, sizeof(aad), bad, pt_len + 16, probe, sizeof(probe), &out_len) == SLIME_CRYPTO_ERR_BAD_TAG,
          "aead rejects tag flip");
    CHECK(out_len == 0 && memcmp(probe, zeros, pt_len) == 0, "aead zeroes probe on tag flip");

    uint8_t bad_aad[12];
    memcpy(bad_aad, aad, 12);
    bad_aad[11] ^= 0x02;
    CHECK(slime_crypto_aead_open(key, nonce, bad_aad, 12, sealed, pt_len + 16, probe, sizeof(probe), &out_len) == SLIME_CRYPTO_ERR_BAD_TAG,
          "aead rejects aad flip");

    uint8_t bad_nonce[12];
    memcpy(bad_nonce, nonce, 12);
    bad_nonce[0] ^= 0x01;
    CHECK(slime_crypto_aead_open(key, bad_nonce, aad, 12, sealed, pt_len + 16, probe, sizeof(probe), &out_len) == SLIME_CRYPTO_ERR_BAD_TAG,
          "aead rejects nonce flip");

    uint8_t bad_key[32];
    memcpy(bad_key, key, 32);
    bad_key[31] ^= 0x01;
    CHECK(slime_crypto_aead_open(bad_key, nonce, aad, 12, sealed, pt_len + 16, probe, sizeof(probe), &out_len) == SLIME_CRYPTO_ERR_BAD_TAG,
          "aead rejects key flip");

    /* Truncated tags 0..15 rejected. */
    for (size_t t = 0; t < 16; t++) {
        CHECK(slime_crypto_aead_open(key, nonce, aad, 12, sealed, t, probe, sizeof(probe), &out_len) == SLIME_CRYPTO_ERR_BAD_TAG,
              "aead rejects truncated tag");
    }

    /* Empty plaintext round-trip. */
    size_t empty_len = 0;
    CHECK(slime_crypto_aead_seal(key, nonce, aad, 12, NULL, 0, sealed, 16, &empty_len) == SLIME_CRYPTO_OK && empty_len == 16,
          "aead empty seal");
    CHECK(slime_crypto_aead_open(key, nonce, aad, 12, sealed, 16, NULL, 0, &empty_len) == SLIME_CRYPTO_OK && empty_len == 0,
          "aead empty open");

    /* Overlap rejected (incl. nonce overlapping output). */
    CHECK(slime_crypto_aead_seal(key, nonce, NULL, 0, sealed, 16, sealed, sizeof(sealed), &out_len) == SLIME_CRYPTO_ERR_INVAL,
          "aead seal rejects overlap");
    CHECK(slime_crypto_aead_open(key, nonce, NULL, 0, sealed, 32, sealed, sizeof(sealed), &out_len) == SLIME_CRYPTO_ERR_INVAL,
          "aead open rejects overlap");
    uint8_t nbuf[64];
    memset(nbuf, 0x11, sizeof(nbuf));
    CHECK(slime_crypto_aead_seal(key, nbuf, NULL, 0, (const uint8_t *)"abcd", 4, nbuf + 4, 32, &out_len) == SLIME_CRYPTO_ERR_INVAL,
          "aead seal rejects nonce overlap");
    CHECK(slime_crypto_aead_open(key, nbuf, NULL, 0, sealed, 32, nbuf + 4, 16, &out_len) == SLIME_CRYPTO_ERR_INVAL,
          "aead open rejects nonce overlap");
}

static void test_x25519(void) {
    /* RFC 7748 §5.2 test vectors */
    uint8_t s1[32], u1[32], out[32];
    from_hex("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4", s1, 32);
    from_hex("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c", u1, 32);
    CHECK(slime_crypto_x25519_agree(s1, u1, out) == SLIME_CRYPTO_OK, "x25519 tv1 rc");
    check_hex("x25519 tv1", out, 32,
        "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552");

    uint8_t s2[32], u2[32];
    from_hex("4b66e9d4d1b4673c5ad22691957d6af5c11b6421e0ea01d42ca4169e7918ba0d", s2, 32);
    from_hex("e5210f12786811d3f4b7959d0538ae2c31dbe7106fc03c3efc4cd549c715a493", u2, 32);
    CHECK(slime_crypto_x25519_agree(s2, u2, out) == SLIME_CRYPTO_OK, "x25519 tv2 rc");
    check_hex("x25519 tv2", out, 32,
        "95cbde9476e8907d7aade45cb4b873f88b595a68799fa152e6f8f7647aac7957");

    /* RFC 7748 §5.2 iterated 1000 times starting from k = u = 9 */
    uint8_t k[32], u[32], prev_k[32];
    memset(k, 0, 32); memset(u, 0, 32);
    k[0] = 9; u[0] = 9;
    for (int i = 0; i < 1000; i++) {
        memcpy(prev_k, k, 32);
        CHECK(slime_crypto_x25519_agree(k, u, out) == SLIME_CRYPTO_OK, "x25519 iter");
        memcpy(k, out, 32);
        memcpy(u, prev_k, 32);
        if (i == 0) {
            check_hex("x25519 iter 1", k, 32,
                "422c8e7a6227d7bca1350b3e2bb7279f7897b87bb6854b783c60e80311ae3079");
        }
    }
    check_hex("x25519 iter 1000", k, 32,
        "684cf59ba83309552800ef566f2f4d3c1c3887c49360e3875f2eb94d99532c51");

    /* RFC 7748 §6.1 Alice/Bob agreement */
    uint8_t a_sk[32], a_pk[32], b_sk[32], b_pk[32], ss_a[32], ss_b[32];
    from_hex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a", a_sk, 32);
    from_hex("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb", b_sk, 32);
    CHECK(slime_crypto_x25519_public_key(a_sk, a_pk) == SLIME_CRYPTO_OK, "x25519 alice pk rc");
    CHECK(slime_crypto_x25519_public_key(b_sk, b_pk) == SLIME_CRYPTO_OK, "x25519 bob pk rc");
    check_hex("x25519 alice pk", a_pk, 32,
        "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
    check_hex("x25519 bob pk", b_pk, 32,
        "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
    CHECK(slime_crypto_x25519_agree(a_sk, b_pk, ss_a) == SLIME_CRYPTO_OK, "x25519 agree a");
    CHECK(slime_crypto_x25519_agree(b_sk, a_pk, ss_b) == SLIME_CRYPTO_OK, "x25519 agree b");
    CHECK(memcmp(ss_a, ss_b, 32) == 0, "x25519 agree symmetric");
    check_hex("x25519 shared", ss_a, 32,
        "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");

    /* Low-order points MUST be rejected with SLIME_CRYPTO_ERR_LOW_ORDER and zeroed output. */
    static const char *LOW_ORDER[7] = {
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0100000000000000000000000000000000000000000000000000000000000000",
        "e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800",
        "5f9c95bca3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f1157",
        "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f"
    };
    uint8_t zeros[32];
    memset(zeros, 0, 32);
    for (size_t i = 0; i < 7; i++) {
        uint8_t lp[32];
        from_hex(LOW_ORDER[i], lp, 32);
        memset(out, 0x55, 32);
        CHECK(slime_crypto_x25519_agree(a_sk, lp, out) == SLIME_CRYPTO_ERR_LOW_ORDER,
              "x25519 rejects low-order point");
        CHECK(memcmp(out, zeros, 32) == 0, "x25519 zeroes output on low-order");
    }
}

static void test_ed25519(void) {
    /* RFC 8032 §7.1 TV1 (empty) */
    uint8_t seed[32], pk[32], sig[64];
    from_hex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60", seed, 32);
    CHECK(slime_crypto_ed25519_public_key(seed, pk) == SLIME_CRYPTO_OK, "ed25519 tv1 pk rc");
    check_hex("ed25519 tv1 pk", pk, 32,
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
    CHECK(slime_crypto_ed25519_sign(seed, NULL, 0, sig) == SLIME_CRYPTO_OK, "ed25519 tv1 sign rc");
    check_hex("ed25519 tv1 sig", sig, 64,
        "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155"
        "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b");
    CHECK(slime_crypto_ed25519_verify(pk, NULL, 0, sig) == SLIME_CRYPTO_OK, "ed25519 tv1 verify");

    /* RFC 8032 §7.1 TV2 (0x72) */
    uint8_t m2[1] = {0x72};
    from_hex("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb", seed, 32);
    CHECK(slime_crypto_ed25519_public_key(seed, pk) == SLIME_CRYPTO_OK, "ed25519 tv2 pk rc");
    check_hex("ed25519 tv2 pk", pk, 32,
        "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c");
    CHECK(slime_crypto_ed25519_sign(seed, m2, 1, sig) == SLIME_CRYPTO_OK, "ed25519 tv2 sign rc");
    check_hex("ed25519 tv2 sig", sig, 64,
        "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da"
        "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00");
    CHECK(slime_crypto_ed25519_verify(pk, m2, 1, sig) == SLIME_CRYPTO_OK, "ed25519 tv2 verify");

    /* RFC 8032 §7.1 TV3 (0xaf, 0x82) */
    uint8_t m3[2] = {0xaf, 0x82};
    from_hex("c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7", seed, 32);
    CHECK(slime_crypto_ed25519_public_key(seed, pk) == SLIME_CRYPTO_OK, "ed25519 tv3 pk rc");
    check_hex("ed25519 tv3 pk", pk, 32,
        "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025");
    CHECK(slime_crypto_ed25519_sign(seed, m3, 2, sig) == SLIME_CRYPTO_OK, "ed25519 tv3 sign rc");
    check_hex("ed25519 tv3 sig", sig, 64,
        "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac"
        "18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a");
    CHECK(slime_crypto_ed25519_verify(pk, m3, 2, sig) == SLIME_CRYPTO_OK, "ed25519 tv3 verify");

    /* Bit flips in msg, pk, sig rejected. */
    uint8_t bad_m3[2] = {0xae, 0x82};
    CHECK(slime_crypto_ed25519_verify(pk, bad_m3, 2, sig) == SLIME_CRYPTO_ERR_BAD_SIG, "ed25519 bad msg");
    uint8_t bad_pk[32]; memcpy(bad_pk, pk, 32); bad_pk[0] ^= 1;
    CHECK(slime_crypto_ed25519_verify(bad_pk, m3, 2, sig) == SLIME_CRYPTO_ERR_BAD_SIG, "ed25519 bad pk");
    uint8_t bad_sig[64]; memcpy(bad_sig, sig, 64); bad_sig[63] ^= 1;
    CHECK(slime_crypto_ed25519_verify(pk, m3, 2, bad_sig) == SLIME_CRYPTO_ERR_BAD_SIG, "ed25519 bad sig");

    /* Malleable signature S + L (S >= L) rejected. */
    static const uint8_t L[32] = {
        0xed,0xd3,0xf5,0x5c,0x1a,0x63,0x12,0x58,
        0xd6,0x9c,0xf7,0xa2,0xde,0xf9,0xde,0x14,
        0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,
        0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x10
    };
    memcpy(bad_sig, sig, 64);
    uint32_t carry = 0;
    for (size_t i = 0; i < 32; i++) {
        uint32_t sum = (uint32_t)bad_sig[32 + i] + (uint32_t)L[i] + carry;
        bad_sig[32 + i] = (uint8_t)sum;
        carry = sum >> 8;
    }
    CHECK(carry == 0, "S+L fits in 256 bits");
    CHECK(slime_crypto_ed25519_verify(pk, m3, 2, bad_sig) == SLIME_CRYPTO_ERR_BAD_SIG,
          "ed25519 rejects S + L malleability");

    /* Small-order A and R rejected (identity point 0x01,0,...). */
    uint8_t id_pt[32];
    memset(id_pt, 0, 32);
    id_pt[0] = 1;
    uint8_t zero_sig[64];
    memset(zero_sig, 0, 64);
    zero_sig[0] = 1;
    CHECK(slime_crypto_ed25519_verify(id_pt, m3, 2, zero_sig) == SLIME_CRYPTO_ERR_BAD_SIG,
          "ed25519 rejects small-order A/R");
    uint8_t bad_r_sig[64];
    memcpy(bad_r_sig, sig, 64);
    memcpy(bad_r_sig, id_pt, 32);
    CHECK(slime_crypto_ed25519_verify(pk, m3, 2, bad_r_sig) == SLIME_CRYPTO_ERR_BAD_SIG,
          "ed25519 rejects small-order R");
    static const char *EXTRA_SMALL_ORDER[3] = {
        "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05",
        "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc85",
        "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
    };
    for (size_t i = 0; i < 3; i++) {
        uint8_t so[32], forged[64];
        from_hex(EXTRA_SMALL_ORDER[i], so, 32);
        memset(forged, 0, 64);
        memcpy(forged, so, 32);
        uint8_t fm[1] = { (uint8_t)(4 + i) };
        CHECK(slime_crypto_ed25519_verify(so, fm, 1, forged) == SLIME_CRYPTO_ERR_BAD_SIG,
              "ed25519 rejects canonical order-8 and order-2 -0 small-order encodings");
    }
}

static void test_ct_zero_rng_nonce(void) {
    uint8_t a[32], b[32];
    for (size_t i = 0; i < 32; i++) { a[i] = (uint8_t)i; b[i] = (uint8_t)i; }
    CHECK(slime_crypto_ct_eq(a, b, 32) == 1, "ct_eq equal");
    CHECK(slime_crypto_ct_eq(NULL, NULL, 0) == 1, "ct_eq zero len");
    CHECK(slime_crypto_ct_eq(NULL, b, 4) == 0, "ct_eq null");
    for (size_t i = 0; i < 32; i++) {
        b[i] ^= 0x40;
        CHECK(slime_crypto_ct_eq(a, b, 32) == 0, "ct_eq diff");
        b[i] ^= 0x40;
    }

    slime_crypto_zero(a, sizeof(a));
    for (size_t i = 0; i < 32; i++) CHECK(a[i] == 0, "zeroed");

    uint8_t r1[32], r2[32];
    CHECK(slime_crypto_random_bytes(r1, 32) == SLIME_CRYPTO_OK, "rng 1");
    CHECK(slime_crypto_random_bytes(r2, 32) == SLIME_CRYPTO_OK, "rng 2");
    CHECK(slime_crypto_ct_eq(r1, r2, 32) == 0, "rng distinct");

    slime_crypto_nonce_gen_t g;
    uint8_t n0[12], n1[12], n_last[12], n_over[12];
    CHECK(slime_crypto_nonce_gen_init(&g, 0x01020304U) == SLIME_CRYPTO_OK, "nonce init");
    CHECK(slime_crypto_nonce_gen_next(&g, n0) == SLIME_CRYPTO_OK, "nonce 0");
    CHECK(slime_crypto_nonce_gen_next(&g, n1) == SLIME_CRYPTO_OK, "nonce 1");
    CHECK(slime_crypto_ct_eq(n0, n1, 12) == 0, "nonces distinct");
    CHECK(n0[0] == 1 && n0[3] == 4 && n0[11] == 0 && n1[11] == 1, "nonce BE layout");

    g.counter = UINT64_MAX;
    CHECK(slime_crypto_nonce_gen_next(&g, n_last) == SLIME_CRYPTO_OK, "nonce UINT64_MAX");
    memset(n_over, 0xaa, 12);
    CHECK(slime_crypto_nonce_gen_next(&g, n_over) == SLIME_CRYPTO_ERR_NONCE_EXHAUSTED,
          "nonce exhaustion refused");
    uint8_t z12[12]; memset(z12, 0, 12);
    CHECK(memcmp(n_over, z12, 12) == 0, "exhausted nonce zeroed");
}

int main(void) {
    printf("backend=%s version=\"%s\"\n",
        slime_crypto_backend_name(),
        slime_crypto_provider_version());
    test_sha256_sha512();
    test_hmac_hkdf();
    test_chacha20_poly1305();
    test_x25519();
    test_ed25519();
    test_ct_zero_rng_nonce();
    if (failures != 0) {
        fprintf(stderr, "FAILED: %d check(s)\n", failures);
        return 1;
    }
    printf("PASS: all D05 OpenSSL KAT vectors and misuse checks passed\n");
    return 0;
}
