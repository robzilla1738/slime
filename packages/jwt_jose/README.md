# jwt_jose

RFC 7519 JWT / JWS `HS256` encoder, decoder, and constant-time verifier using pure-Slime FIPS 180-4 SHA-256, RFC 2104 HMAC-SHA256, and Base64url (`@no_alloc`, zero grants, no `trusted`).

- **Capabilities / grants:** none (grant-free, no `trusted`, no `extern "c"`).
- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`

## Security Properties

- Rejects `alg: "none"` and any algorithm other than exact `HS256`.
- Constant-time 32-byte HMAC-SHA256 tag comparison (`ct_eq_32`).
- Explicit `exp` and `nbf` timestamp validation against caller-supplied `now_unix`.
- Rejects empty signing secrets; `hmac_sha256` message buffer is bounded to `448` bytes (`@no_alloc`).

## API

- `JwtError`, `sha256`, `hmac_sha256`, `ct_eq_32`
- `b64url_encode`, `b64url_decode`
- `sign_jwt_hs256`, `verify_jwt_hs256`, `validate_time_claims`
