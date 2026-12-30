#ifndef SLIME_CRYPTO_H
#define SLIME_CRYPTO_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Status codes returned by all slime_crypto_* operations. */
#define SLIME_CRYPTO_OK 0
#define SLIME_CRYPTO_ERR_INVAL -1
#define SLIME_CRYPTO_ERR_BAD_TAG -2
#define SLIME_CRYPTO_ERR_LENGTH -3
#define SLIME_CRYPTO_ERR_LOW_ORDER -4
#define SLIME_CRYPTO_ERR_BAD_SIG -5
#define SLIME_CRYPTO_ERR_NONCE_EXHAUSTED -6
#define SLIME_CRYPTO_ERR_RNG -7
#define SLIME_CRYPTO_ERR_INTERNAL -8

/* Fixed cryptographic widths (no weak or caller-chosen sizes). */
#define SLIME_CRYPTO_KEY_LEN 32U
#define SLIME_CRYPTO_NONCE_LEN 12U
#define SLIME_CRYPTO_TAG_LEN 16U
#define SLIME_CRYPTO_SHA256_LEN 32U
#define SLIME_CRYPTO_SHA512_LEN 64U
#define SLIME_CRYPTO_X25519_LEN 32U
#define SLIME_CRYPTO_ED25519_SEED_LEN 32U
#define SLIME_CRYPTO_ED25519_PK_LEN 32U
#define SLIME_CRYPTO_ED25519_SIG_LEN 64U
#define SLIME_CRYPTO_HKDF_MAX_LEN (255U * 32U)

/* Monotone 96-bit AEAD nonce generator (32-bit domain prefix || 64-bit counter). */
typedef struct slime_crypto_nonce_gen_t {
    uint32_t prefix;
    uint64_t counter;
    int exhausted;
} slime_crypto_nonce_gen_t;

/* Backend provenance reported at runtime for audits and evidence. */
const char *slime_crypto_backend_name(void);
const char *slime_crypto_provider_version(void);

/* Constant-time equality (returns 1 if equal, 0 otherwise) and zeroization. */
int slime_crypto_ct_eq(const uint8_t *a, const uint8_t *b, size_t len);
void slime_crypto_zero(void *buf, size_t len);

/* OS/OpenSSL CSPRNG. Returns SLIME_CRYPTO_OK or SLIME_CRYPTO_ERR_RNG. */
int slime_crypto_random_bytes(uint8_t *out, size_t len);

/* Misuse-resistant monotone nonce generator: never wraps or reuses a nonce. */
int slime_crypto_nonce_gen_init(slime_crypto_nonce_gen_t *gen, uint32_t prefix);
int slime_crypto_nonce_gen_init_random(slime_crypto_nonce_gen_t *gen);
int slime_crypto_nonce_gen_next(
    slime_crypto_nonce_gen_t *gen,
    uint8_t out_nonce[SLIME_CRYPTO_NONCE_LEN]);

/* FIPS 180-4 SHA-256 and SHA-512. */
int slime_crypto_sha256(
    const uint8_t *msg,
    size_t msg_len,
    uint8_t out[SLIME_CRYPTO_SHA256_LEN]);
int slime_crypto_sha512(
    const uint8_t *msg,
    size_t msg_len,
    uint8_t out[SLIME_CRYPTO_SHA512_LEN]);

/* RFC 2104 HMAC-SHA256 with constant-time verification. */
int slime_crypto_hmac_sha256(
    const uint8_t key[SLIME_CRYPTO_KEY_LEN],
    const uint8_t *msg,
    size_t msg_len,
    uint8_t out_tag[SLIME_CRYPTO_SHA256_LEN]);
int slime_crypto_hmac_sha256_verify(
    const uint8_t key[SLIME_CRYPTO_KEY_LEN],
    const uint8_t *msg,
    size_t msg_len,
    const uint8_t expected_tag[SLIME_CRYPTO_SHA256_LEN]);

/* RFC 5869 HKDF-SHA256 (max output 255 * 32 = 8160 bytes). */
int slime_crypto_hkdf_extract(
    const uint8_t *salt,
    size_t salt_len,
    const uint8_t *ikm,
    size_t ikm_len,
    uint8_t out_prk[SLIME_CRYPTO_SHA256_LEN]);
int slime_crypto_hkdf_expand(
    const uint8_t prk[SLIME_CRYPTO_SHA256_LEN],
    const uint8_t *info,
    size_t info_len,
    uint8_t *out,
    size_t out_len);
int slime_crypto_hkdf_sha256(
    const uint8_t *ikm,
    size_t ikm_len,
    const uint8_t *salt,
    size_t salt_len,
    const uint8_t *info,
    size_t info_len,
    uint8_t *out,
    size_t out_len);

/* RFC 8439 ChaCha20-Poly1305 AEAD (disjoint input/output buffers).
 * Sealed format is ciphertext || 16-byte Poly1305 tag.
 * On authentication failure, out_pt is cleansed before returning ERR_BAD_TAG. */
int slime_crypto_aead_seal(
    const uint8_t key[SLIME_CRYPTO_KEY_LEN],
    const uint8_t nonce[SLIME_CRYPTO_NONCE_LEN],
    const uint8_t *aad,
    size_t aad_len,
    const uint8_t *pt,
    size_t pt_len,
    uint8_t *out_sealed,
    size_t out_cap,
    size_t *out_len);
int slime_crypto_aead_open(
    const uint8_t key[SLIME_CRYPTO_KEY_LEN],
    const uint8_t nonce[SLIME_CRYPTO_NONCE_LEN],
    const uint8_t *aad,
    size_t aad_len,
    const uint8_t *sealed,
    size_t sealed_len,
    uint8_t *out_pt,
    size_t out_cap,
    size_t *out_len);

/* RFC 7748 X25519 key agreement (rejects all-zero low-order shared secrets). */
int slime_crypto_x25519_public_key(
    const uint8_t sk[SLIME_CRYPTO_X25519_LEN],
    uint8_t out_pk[SLIME_CRYPTO_X25519_LEN]);
int slime_crypto_x25519_agree(
    const uint8_t sk[SLIME_CRYPTO_X25519_LEN],
    const uint8_t peer_pk[SLIME_CRYPTO_X25519_LEN],
    uint8_t out_shared[SLIME_CRYPTO_KEY_LEN]);

/* RFC 8032 Ed25519 signatures (strict canonical S < L and small-order checks). */
int slime_crypto_ed25519_public_key(
    const uint8_t seed[SLIME_CRYPTO_ED25519_SEED_LEN],
    uint8_t out_pk[SLIME_CRYPTO_ED25519_PK_LEN]);
int slime_crypto_ed25519_sign(
    const uint8_t seed[SLIME_CRYPTO_ED25519_SEED_LEN],
    const uint8_t *msg,
    size_t msg_len,
    uint8_t out_sig[SLIME_CRYPTO_ED25519_SIG_LEN]);
int slime_crypto_ed25519_verify(
    const uint8_t pk[SLIME_CRYPTO_ED25519_PK_LEN],
    const uint8_t *msg,
    size_t msg_len,
    const uint8_t sig[SLIME_CRYPTO_ED25519_SIG_LEN]);

#ifdef __cplusplus
}
#endif

#endif /* SLIME_CRYPTO_H */
