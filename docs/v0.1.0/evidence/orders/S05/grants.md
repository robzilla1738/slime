# HTTP/3 endpoint permissions

The proof at e296f2ca could not import a scoped provider. The existing raw transport already passed the loopback control. At 148fb1d5 the provider takes a NetGrant, handles address selection internally and applies one connection budget to cloned providers, listeners, handshakes and live sessions. Stream halves retain the session reservation. An unfinished system resolver retains its slot even after the caller times out.

Darwin 27.3 arm64, Rust 1.100.1. The local workspace dependency on slime-io is active only for native secure-h3 builds. No extra third-party packages were added.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo test --offline --locked -p slime-net --test s05_granted_h3 --test s05_secure_h3 &&
cargo clippy --locked --offline -p slime-net --no-deps --lib --test s05_granted_h3 -- -D warnings &&
cargo build --locked --offline -p slime-net --example h3_echo &&
wc -c target/debug/examples/h3_echo &&
cargo check --locked --offline --manifest-path crates/slime-net/ffi/Cargo.toml
```

Three grant tests passed in 0.04 seconds and seven raw endpoint tests passed in 0.38 seconds. Scoped strict Clippy and the separate C ABI crate check passed. The development echo example increased from 11,255,440 to 11,309,632 bytes. No qualification measurement.

The authority chooses the port, defaulting to 443. IP literals require direct IP permission. Names require explicit DNS and hostname permission and follow the OS provider's rejection of private DNS answers. This is the native HTTP/3 provider only. The Slime capability bridge, cross-protocol admission accounting, recorded execution, broader interoperability, target coverage and all original qualification requirements remain open.
