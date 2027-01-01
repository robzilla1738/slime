# S05 · Authenticated HTTP/3 transport

The existing six QUIC and HTTP/3 tests passed at 4f54cd4f, while the new endpoint test failed to import the missing module. The standalone packet model still deliberately uses cleartext for protocol simulations. The new native secure_h3 API uses a separate authenticated transport. There is no negotiation down to that model. The project owner approved the QUIC and TLS dependencies.

At d80585e2 the two native endpoints used caller-supplied sockets, explicit DER trust roots, hostname verification, h3 ALPN, TLS 1.3 and the locked Quinn, Rustls and AWS-LC providers. HTTP field sections and application bodies have separate limits. Subsequent streaming APIs allow concurrent request upload and response download with shared absolute deadlines. Stale writers and short bodies report errors. The standalone C ABI build keeps default features disabled.

## Reproduce

Darwin 27.3 arm64, Rust 1.100.1, Python 3.15, curl 8.24.0 with ngtcp2 1.27 and nghttp3 1.20. Set CURL_H3 to a curl build with HTTP3. No external connections, configured accounts or user credentials are needed. The server creates a fresh identity per run and passes only its public certificate to the test client.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo test --locked --offline -p slime-net --test s05_secure_h3 --test s05_http3_quic
cargo clippy --locked --offline -p slime-net --no-deps --lib --test s05_secure_h3 --example h3_echo -- -D warnings
cargo build --locked --offline -p slime-net --example h3_echo
CURL_H3="$CURL_H3" python3 -B crates/slime-net/tests/h3_interop.py target/debug/examples/h3_echo
wc -c target/debug/examples/h3_echo
cargo check --locked --offline --manifest-path crates/slime-net/ffi/Cargo.toml
```

Seven endpoint tests passed in 0.39 seconds. Six prior simulation and framing tests, scoped strict Clippy and the standalone FFI check passed. Controls include two simultaneous streams, binary POST, HEAD, trailers, wrong name, untrusted issuer, deadline expiry, cumulative overflow and short content length. An independent curl client connected using HTTP/3 only and echoed 15,728,640 bytes exactly in each direction. The debug echo executable is 11,255,440 bytes, up from 11,128,720 before the streaming API. Neither size is a release measurement.

This is native Rust library functionality. Safe Slime adapters and Net grants on all engines, production endpoint lifecycle, independent client-side interoperability, full protocol conformance and parser proofs, full fault injection, cross-platform builds, and original fuzz, throughput and size targets are still open. No acceptance or release decision.
