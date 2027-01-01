# HTTP/3 from Slime

4e487617 required a missing session provider. The original three
grant controls passed. 3a6b941d implemented it. daef1d9e reproduced
E0310 for a Slime call without a grant. b5b1e7f2 adds a typed API in
std.http and the Net operations on VM and JIT. An ungranted call
now returns PermissionDenied before parsing an untrusted certificate.
Only real OS providers create a reactor. The memory backend never
opens sockets.

On arm64 macOS 27.3, Rust 1.100.1, Python 3.15.3, OpenSSL 4.1.1 and
LLVM 23.1.8, 12 transport, grant and provider checks passed, including
two streams on one connection. Raw and typed exchanges worked with
both combinations of VM and JIT in 3.315 s including certificate
generation. The server bound a loopback port allocated by the OS.
The client had only read access to the trust directory and permission
for the assigned address. No private fixture is checked in.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo test --offline --locked -q -p slime-net --test s05_h3_provider --test s05_granted_h3 --test s05_secure_h3
cargo build --offline --locked -q -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
"$SLIME_BIN" check std/http.slime --offline
time python3 -B crates/slime-cli/tests/h3/loopback.py
cargo clippy --offline --locked -q -p slime-net -p slime-cli --no-deps -- -D warnings
cargo test --offline --locked -q -p slime-cli --test contracts_v007_sync contract_ids_handles_matrix_and_compiler_signatures_are_synced
python3 -B tools/gen_v007_api_docs.py --check
wc -c "$SLIME_BIN"
"$SLIME_BIN" run crates/slime-cli/tests/h3/denied.slime --no-record --backend native
```

The debug CLI was 179,383,328 bytes versus 167,435,504 on 1c9dd188.
This is not a qualified release-size comparison. The final native
probe still traps with MissingCapability. Native linking, host limits
shared with TCP, configurable stream deadlines, certificate chains and
nonblocking worker integration remain open. The bridge uses one DER
certificate, one trust anchor, 30-second deadlines, 64 KiB fields,
16 MiB bodies and a registry capped at 1,024 live resources per host.
Use no-record mode for real secrets. Recording a filesystem read can
include the file contents. Other platforms, interoperable protocol
suites, fuzz campaigns and performance remain unqualified.
