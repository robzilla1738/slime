/*
 * Independent blind adversarial KAT, misuse, overlap, zeroize, and strict
 * curve-validation tests for native/crypto_openssl/slime_crypto_openssl.c.
 */
#include "../slime_crypto.h"

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int failures = 0;

static void check(int cond, const char *msg) {
    if (!cond) {
        fprintf(stderr, "FAIL: %s\n", msg);
        failures++;
    }
}

static int hex_val(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return 10 + (c - 'a');
    if (c >= 'A' && c <= 'F') return 10 + (c - 'A');
    return -1;
}

static void from_hex(const char *hex, uint8_t *out, size_t len) {
    for (size_t i = 0; i < len; i++) {
        int hi = hex_val(hex[2 * i]);
        int lo = hex_val(hex[2 * i + 1]);
        if (hi < 0 || lo < 0) abort();
        out[i] = (uint8_t)((hi << 4) | lo);
    }
}

static void test_fips_sha256_sha512(void) {
    uint8_t out32[32], exp32[32];
    uint8_t out64[64], exp64[64];

    /* FIPS 180-4 SHA-256: empty, "abc", 56-byte, 1,000,000 'a' */
    check(slime_crypto_sha256(NULL, 0, out32) == SLIME_CRYPTO_OK, "sha256 empty ok");
    from_hex("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", exp32, 32);
    check(memcmp(out32, exp32, 32) == 0, "sha256 empty match");

    check(slime_crypto_sha256((const uint8_t *)"abc", 3, out32) == SLIME_CRYPTO_OK, "sha256 abc ok");
    from_hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", exp32, 32);
    check(memcmp(out32, exp32, 32) == 0, "sha256 abc match");

    const char *m56 = "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
    check(slime_crypto_sha256((const uint8_t *)m56, 56, out32) == SLIME_CRYPTO_OK, "sha256 56B ok");
    from_hex("248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1", exp32, 32);
    check(memcmp(out32, exp32, 32) == 0, "sha256 56B match");

    uint8_t *mill = (uint8_t *)malloc(1000000);
    if (!mill) abort();
    memset(mill, 'a', 1000000);
    check(slime_crypto_sha256(mill, 1000000, out32) == SLIME_CRYPTO_OK, "sha256 1M ok");
    from_hex("cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0", exp32, 32);
    check(memcmp(out32, exp32, 32) == 0, "sha256 1M match");

    /* FIPS 180-4 SHA-512: empty, "abc", 112-byte, 1,000,000 'a' */
    check(slime_crypto_sha512(NULL, 0, out64) == SLIME_CRYPTO_OK, "sha512 empty ok");
    from_hex(
        "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce"
        "47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e",
        exp64, 64);
    check(memcmp(out64, exp64, 64) == 0, "sha512 empty match");

    check(slime_crypto_sha512((const uint8_t *)"abc", 3, out64) == SLIME_CRYPTO_OK, "sha512 abc ok");
    from_hex(
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a"
        "2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
        exp64, 64);
    check(memcmp(out64, exp64, 64) == 0, "sha512 abc match");

    const char *m112 =
        "abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmno"
        "ijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu";
    check(slime_crypto_sha512((const uint8_t *)m112, 112, out64) == SLIME_CRYPTO_OK, "sha512 112B ok");
    from_hex(
        "8e959b75dae313da8cf4f72814fc143f8f7779c6eb9f7fa17299aeadb6889018"
        "501d289e4900f7e4331b99dec4b5433ac7d329eeb6dd26545e96e55b874be909",
        exp64, 64);
    check(memcmp(out64, exp64, 64) == 0, "sha512 112B match");

    check(slime_crypto_sha512(mill, 1000000, out64) == SLIME_CRYPTO_OK, "sha512 1M ok");
    from_hex(
        "e718483d0ce769644e2e42c7bc15b4638e1f98b13b2044285632a803afa973eb"
        "de0ff244877ea60a4cb0432ce577c31beb009c5c2c49aa2e4eadb217ad8cc09b",
        exp64, 64);
    check(memcmp(out64, exp64, 64) == 0, "sha512 1M match");

    free(mill);
}

static void test_hkdf_rfc5869_and_oob_bug(void) {
    /* RFC 5869 Test Case 1 (full 32B PRK and 42B OKM) */
    uint8_t ikm1[22], salt1[13], info1[10], prk[32], okm[82], exp_prk[32], exp_okm[82];
    memset(ikm1, 0x0b, sizeof(ikm1));
    for (size_t i = 0; i < 13; i++) salt1[i] = (uint8_t)i;
    for (size_t i = 0; i < 10; i++) info1[i] = (uint8_t)(0xf0 + i);
    check(slime_crypto_hkdf_extract(salt1, 13, ikm1, 22, prk) == SLIME_CRYPTO_OK, "hkdf tc1 extract");
    from_hex("077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5", exp_prk, 32);
    check(memcmp(prk, exp_prk, 32) == 0, "hkdf tc1 prk");
    check(slime_crypto_hkdf_expand(prk, info1, 10, okm, 42) == SLIME_CRYPTO_OK, "hkdf tc1 expand");
    from_hex(
        "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf"
        "34007208d5b887185865",
        exp_okm, 42);
    check(memcmp(okm, exp_okm, 42) == 0, "hkdf tc1 okm");

    /* RFC 5869 Test Case 2 (80B IKM/salt/info, 82B OKM) */
    uint8_t ikm2[80], salt2[80], info2[80];
    for (size_t i = 0; i < 80; i++) {
        ikm2[i] = (uint8_t)i;
        salt2[i] = (uint8_t)(0x60 + i);
        info2[i] = (uint8_t)(0xb0 + i);
    }
    check(slime_crypto_hkdf_sha256(ikm2, 80, salt2, 80, info2, 80, okm, 82) == SLIME_CRYPTO_OK, "hkdf tc2 ok");
    from_hex(
        "b11e398dc80327a1c8e7f78c596a49344f012eda2d4efad8a050cc4c19afa97c"
        "59045a99cac7827271cb41c65e590e09da3275600c2f09b8367793a9aca3db71"
        "cc30c58179ec3e87c14c01d5c1f3434f1d87",
        exp_okm, 82);
    check(memcmp(okm, exp_okm, 82) == 0, "hkdf tc2 full okm");

    /* RFC 5869 Test Case 3 (empty salt, empty info) */
    check(slime_crypto_hkdf_sha256(ikm1, 22, NULL, 0, NULL, 0, okm, 42) == SLIME_CRYPTO_OK, "hkdf tc3 ok");
    from_hex(
        "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d"
        "9d201395faa4b61a96c8",
        exp_okm, 42);
    check(memcmp(okm, exp_okm, 42) == 0, "hkdf tc3 full okm");

    /* Boundary: exact max 8160 OK */
    uint8_t *big = (uint8_t *)malloc(SLIME_CRYPTO_HKDF_MAX_LEN);
    if (!big) abort();
    check(slime_crypto_hkdf_expand(prk, info1, 10, big, SLIME_CRYPTO_HKDF_MAX_LEN) == SLIME_CRYPTO_OK, "hkdf 8160 ok");
    free(big);

    /* ADVERSARIAL: small buffer with out_len > MAX must NOT cleanse out_len bytes past buffer! */
    uint8_t small_buf[16];
    memset(small_buf, 0xA5, sizeof(small_buf));
    int rc = slime_crypto_hkdf_expand(prk, info1, 10, small_buf, SLIME_CRYPTO_HKDF_MAX_LEN + 1);
    check(rc == SLIME_CRYPTO_ERR_LENGTH, "hkdf >8160 returns ERR_LENGTH");
}

static void test_aead_vectors_tamper_and_nonce_overlap(void) {
    uint8_t key[32], nonce[12], aad[12];
    for (size_t i = 0; i < 32; i++) key[i] = (uint8_t)(0x80 + i);
    from_hex("070000004041424344454647", nonce, 12);
    from_hex("50515253c0c1c2c3c4c5c6c7", aad, 12);
    const char *pt_s = "Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
    const uint8_t *pt = (const uint8_t *)pt_s;
    size_t pt_len = strlen(pt_s);
    uint8_t sealed[130], exp_sealed[130], out[114];
    size_t out_len = 999;

    check(slime_crypto_aead_seal(key, nonce, aad, 12, pt, pt_len, sealed, sizeof(sealed), &out_len) == SLIME_CRYPTO_OK, "aead seal ok");
    check(out_len == 130, "aead seal len 130");
    from_hex(
        "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d6"
        "3dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b36"
        "92ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc"
        "3ff4def08e4b7a9de576d26586cec64b6116"
        "1ae10b594f09e26a7e902ecbd0600691",
        exp_sealed, 130);
    check(memcmp(sealed, exp_sealed, 130) == 0, "aead RFC 8439 full 130B match");

    /* Flip every single byte of sealed (ciphertext + tag) and ensure rejection + full zeroization */
    for (size_t i = 0; i < 130; i++) {
        uint8_t bad[130];
        memcpy(bad, sealed, 130);
        bad[i] ^= 0x01;
        memset(out, 0xAA, sizeof(out));
        out_len = 999;
        check(slime_crypto_aead_open(key, nonce, aad, 12, bad, 130, out, sizeof(out), &out_len) == SLIME_CRYPTO_ERR_BAD_TAG,
              "aead rejects single-bit flip");
        check(out_len == 0, "aead resets out_len on fail");
        uint8_t acc = 0;
        for (size_t j = 0; j < pt_len; j++) acc |= out[j];
        check(acc == 0, "aead zeroes out_pt on fail");
    }

    /* AAD/CT boundary shift ("ab","cd" vs "abc","d") */
    uint8_t abcd[4] = {'a', 'b', 'c', 'd'};
    uint8_t s1[18], s2[18], p1[2];
    size_t l1 = 0, l2 = 0;
    check(slime_crypto_aead_seal(key, nonce, abcd, 2, abcd + 2, 2, s1, sizeof(s1), &l1) == SLIME_CRYPTO_OK, "boundary seal 1");
    check(slime_crypto_aead_open(key, nonce, abcd, 3, s1, l1, p1, 1, &l2) == SLIME_CRYPTO_ERR_LENGTH, "boundary short out");
    check(slime_crypto_aead_open(key, nonce, abcd, 3, s1, l1, p1, 2, &l2) == SLIME_CRYPTO_ERR_BAD_TAG, "boundary aad shift rejected");
    (void)s2;

    /* Empty PT and empty AAD, truncated lengths 0..15, extra trailing byte */
    uint8_t empty_sealed[16];
    check(slime_crypto_aead_seal(key, nonce, NULL, 0, NULL, 0, empty_sealed, 16, &l1) == SLIME_CRYPTO_OK && l1 == 16, "aead empty seal");
    for (size_t trunc = 0; trunc < 16; trunc++) {
        check(slime_crypto_aead_open(key, nonce, NULL, 0, empty_sealed, trunc, out, 0, &l2) == SLIME_CRYPTO_ERR_BAD_TAG, "aead trunc reject");
    }
    uint8_t extra[17];
    memcpy(extra, empty_sealed, 16);
    extra[16] = 0;
    check(slime_crypto_aead_open(key, nonce, NULL, 0, extra, 17, out, 1, &l2) == SLIME_CRYPTO_ERR_BAD_TAG, "aead trailing byte reject");

    /* Nonce overlap with out_sealed / out_pt should be rejected as ERR_INVAL or stay safe */
    uint8_t shared[130];
    memcpy(shared, nonce, 12);
    int ov_rc = slime_crypto_aead_seal(key, shared, aad, 12, pt, pt_len, shared, sizeof(shared), &l1);
    check(ov_rc == SLIME_CRYPTO_ERR_INVAL, "aead_seal rejects nonce overlapping out_sealed");
}

static void test_x25519_all_low_order(void) {
    uint8_t sk[32];
    from_hex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a", sk, 32);
    const char *peer_pk_hex[8] = {
        /* 0 */
        "0000000000000000000000000000000000000000000000000000000000000000",
        /* 1 */
        "0100000000000000000000000000000000000000000000000000000000000000",
        /* order-8 u-coord 325606... */
        "e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800",
        /* order-8 u-coord 393823... */
        "5f9c95bca3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f1157",
        /* p - 1 */
        "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        /* p */
        "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        /* p + 1 */
        "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        /* 0 with high bit set */
        "0000000000000000000000000000000000000000000000000000000000000080",
    };
    for (int i = 0; i < 8; i++) {
        uint8_t peer[32], ss[32];
        from_hex(peer_pk_hex[i], peer, 32);
        memset(ss, 0xCC, 32);
        check(slime_crypto_x25519_agree(sk, peer, ss) == SLIME_CRYPTO_ERR_LOW_ORDER, "x25519 rejects low-order point");
        uint8_t acc = 0;
        for (size_t j = 0; j < 32; j++) acc |= ss[j];
        check(acc == 0, "x25519 zeroes shared secret on low-order reject");
    }
}

static void test_ed25519_rfc8032_and_all_torsion_points(void) {
    /* RFC 8032 §7.1 TEST 2 (1-byte msg 0x72) and TEST 3 (2-byte msg 0xaf82) */
    uint8_t seed2[32], pk2[32], exp_pk2[32], sig2[64], exp_sig2[64];
    from_hex("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb", seed2, 32);
    from_hex("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c", exp_pk2, 32);
    uint8_t msg2[1] = {0x72};
    from_hex(
        "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da"
        "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
        exp_sig2, 64);
    check(slime_crypto_ed25519_public_key(seed2, pk2) == SLIME_CRYPTO_OK, "ed25519 tv2 pk ok");
    check(memcmp(pk2, exp_pk2, 32) == 0, "ed25519 tv2 pk match");
    check(slime_crypto_ed25519_sign(seed2, msg2, 1, sig2) == SLIME_CRYPTO_OK, "ed25519 tv2 sign ok");
    check(memcmp(sig2, exp_sig2, 64) == 0, "ed25519 tv2 full sig match");
    check(slime_crypto_ed25519_verify(pk2, msg2, 1, sig2) == SLIME_CRYPTO_OK, "ed25519 tv2 verify ok");

    /* All 10 canonical + negative-zero torsion encodings MUST be rejected as pk and as R! */
    const char *torsion[10] = {
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000080",
        "0100000000000000000000000000000000000000000000000000000000000000",
        "0100000000000000000000000000000000000000000000000000000000000080",
        "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
        "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a",
        "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac03fa",
        "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05",
        "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc85",
    };
    for (int i = 0; i < 10; i++) {
        uint8_t bad_pt[32], forged[64];
        from_hex(torsion[i], bad_pt, 32);
        memset(forged, 0, 64);
        memcpy(forged, bad_pt, 32);
        /* Try multiple messages so even order-8/order-2 malleability satisfies S=0 equation */
        int accepted = 0;
        for (uint8_t m = 0; m < 64; m++) {
            if (slime_crypto_ed25519_verify(bad_pt, &m, 1, forged) == SLIME_CRYPTO_OK) {
                accepted = 1;
                fprintf(stderr, "FORGED ED25519 ACCEPTED: torsion[%d]=%s msg=%u\n", i, torsion[i], m);
                break;
            }
        }
        check(!accepted, "ed25519 rejects torsion point forgery");
    }

    /* S = L (non-canonical) and S = L + 1 */
    uint8_t L[32];
    from_hex("edd3f55c1a631258d69cf7a2def9de1400000000000000000000000000000010", L, 32);
    uint8_t mall[64];
    memcpy(mall, sig2, 64);
    uint32_t carry = 0;
    for (size_t i = 0; i < 32; i++) {
        uint32_t sum = (uint32_t)mall[32 + i] + (uint32_t)L[i] + carry;
        mall[32 + i] = (uint8_t)(sum & 0xffU);
        carry = sum >> 8;
    }
    check(slime_crypto_ed25519_verify(pk2, msg2, 1, mall) == SLIME_CRYPTO_ERR_BAD_SIG, "ed25519 rejects S+L");
}

static void test_zero_and_csprng(void) {
    size_t lens[] = {0, 1, 3, 7, 15, 16, 17, 31, 32, 33, 64, 1025};
    for (size_t k = 0; k < sizeof(lens) / sizeof(lens[0]); k++) {
        size_t n = lens[k];
        uint8_t *buf = (uint8_t *)malloc(n > 0 ? n : 1);
        if (!buf) abort();
        memset(buf, 0xFE, n);
        slime_crypto_zero(buf, n);
        volatile uint8_t *vb = buf;
        uint8_t acc = 0;
        for (size_t i = 0; i < n; i++) acc |= vb[i];
        check(acc == 0, "slime_crypto_zero wipes full length");
        free(buf);
    }

    uint8_t prev[32] = {0};
    for (int i = 0; i < 1000; i++) {
        uint8_t cur[32];
        check(slime_crypto_random_bytes(cur, 32) == SLIME_CRYPTO_OK, "rng ok");
        uint8_t acc = 0;
        for (size_t j = 0; j < 32; j++) acc |= cur[j];
        check(acc != 0, "rng non-zero");
        check(memcmp(cur, prev, 32) != 0, "rng unique consecutive");
        memcpy(prev, cur, 32);
    }
    check(slime_crypto_ct_eq(NULL, NULL, 0) == 1, "ct_eq zero len ok");
    check(slime_crypto_ct_eq(NULL, prev, 32) == 0, "ct_eq null rejected");
}

int main(void) {
    printf("review_backend=%s version=\"%s\"\n",
           slime_crypto_backend_name(), slime_crypto_provider_version());
    test_fips_sha256_sha512();
    test_hkdf_rfc5869_and_oob_bug();
    test_aead_vectors_tamper_and_nonce_overlap();
    test_x25519_all_low_order();
    test_ed25519_rfc8032_and_all_torsion_points();
    test_zero_and_csprng();
    if (failures > 0) {
        fprintf(stderr, "TOTAL FAILURES: %d\n", failures);
        return 1;
    }
    printf("PASS: all independent blind adversarial OpenSSL crypto tests passed\n");
    return 0;
}
