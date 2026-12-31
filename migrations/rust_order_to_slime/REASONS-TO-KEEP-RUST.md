# Remaining Reasons to Keep Rust (Honest Comparison from Z05 Migration)

All measurements below come from the same macOS ARM64 host (`Darwin 27.3.0 arm64`, `Apple M5 Max`, `rustc 1.100.1`, LLVM/Clang `23.1.8`, concurrent swarm load average `33.97–36.38`). Zero paid services or synthetic wins.

## Side-by-Side Measurements (`rust_order` vs `rust_order_hybrid` vs `slime_order`)

| Metric | Stage 0: `rust_order` | Stage 1: `hybrid` v1 (`Z05_POLICY=slime`) | Stage 3: `slime_order` (pure Slime) |
| --- | ---: | ---: | ---: |
| Binary raw (B) | `540,680` | `541,360` (`+680 B`) | **`308,040` (`-43.0%`)** |
| Binary gzip-9 (B) | `230,152` | `232,766` (`+1.14%`) | **`140,898` (`-38.8%`)** |
| Release build time | `~0–1 s` | `~1 s` | `~2 s` |
| Cold startup (`c=1`) | `78.51 ms` | — | **`13.72 ms` (`5.7x` faster)** |
| Peak RSS (`c=1` / `c=4`) | `4.969` / `10.578 MiB` | — | **`4.469` / `5.500 MiB` (`-10.1%` / `-48.0%`)** |
| W5 `c=1` goodput (req/s) | `4,148.40` | — | **`1,950.28` (`0.470x`)** |
| W5 `c=1` `p99` / CPU per req | `0.680 ms` / `0.0904 ms` | — | `1.093 ms` / `0.4374 ms` (`4.84x`) |
| W5 `c=4` goodput (req/s) | `14,479.94` | — | **`2,980.65` (`0.206x`)** |
| W5 `c=4` `p99` / CPU per req | `1.160 ms` / `0.0632 ms` | — | `4.155 ms` / `0.4830 ms` (`7.64x`) |
| Unexpected errors / lost commits | `0` / `0` | `0` / `0` | `0` / `0` |
| Capability sandbox at runtime | None (full ambient OS access) | None (ambient host) | Fail-closed (`SLIME_GRANT_DB`, `SLIME_GRANT_NET`) |
| Policy `slime audit` trusted deps | N/A | `0` trusted pkgs, `0` raw ptrs (`libz05_policy.a` `4,536 B`) | Pure Slime |

> Note: Single quick paired run (`n=1` trial per cell, busy host `load1=33.97–36.38`, no 95% CI claimed).

## Where Slime Already Wins

1. **Shipped size:** pure `slime_order` is **43.0% smaller raw** (`308 KB` vs `541 KB`) and **38.8% smaller gzip-9**.
2. **Memory & cold start:** lower peak RSS at both `c=1` (`-10.1%`) and `c=4` (`-48.0%`), and `5.7x` faster startup (`13.72 ms` vs `78.51 ms`).
3. **Incremental migration & auditability:** `libz05_policy.a` adds only **`680 B`** to `rust_order`, carries **`0` raw pointers / `0` trusted packages**, emits C11 `_Static_assert`s and a safe Cargo wrapper (`--lib --target rust`), and runs cleanly inside `#![forbid(unsafe_code)]` Rust callers.
4. **Least privilege:** `slime_order` fails closed at startup without explicit `SLIME_GRANT_DB` / `SLIME_GRANT_NET`, whereas Rust requires OS-level sandboxing.

## Concrete Reasons to Keep Rust Today

1. **Durable-service throughput & CPU per request (A07 parity gap):** `slime_order` achieves `0.470x` Rust goodput (`4.84x` CPU/req) at `c=1` and `0.206x` (`7.64x` CPU/req) at `c=4` on this quick run. High-throughput single-host services bound by CPU/req should stay on Rust (or keep I/O + SQLite in Rust while moving policy/validation to Slime) until `S06`/runtime scheduling closes the gap.
2. **Semantic upgrade checking gap in `upgrade-diff`:** `slime upgrade-diff --baseline z05_policy.wasm` checks ABI compatibility and size deltas, so it reported `compatible: true` on `policy_slime_bad` (which accepts negative cents). Teams migrating from Rust still need `shadow` mode comparison, `slime test`, and downstream contract suites.
3. **Ecosystem & library breadth:** Mature Rust crates (`hyper`, `axum`, `tokio`, `tower`, `sqlx`, `rustls`, OpenTelemetry exporters, cloud SDKs) have no drop-in equivalent in Slime's compact package set yet.
4. **Production observability & debugger ecosystem:** Perf/flamegraphs, `lldb`/`gdb` source-level ergonomics, `cargo audit`/`deny`/`miri`/`loom`, and IDE/editor plugins across JetBrains/Neovim/Zed are significantly more mature in Rust than Slime today.
5. **External/real-user proof:** This migration used an open-source reference service (`bench/v007/rust_order`). Moving a third-party production Rust service with real users, TLS, external traffic, and owner sign-off remains open (`OWNER-LIST.md`).
6. **Build-flag and grant caveat for fault injection:** `slime_order` omits fault-injection hooks in default `--release` builds (`SLIME_ORDER_FAULT_INJECT=1` enables them, and `SLIME_GRANT_FS_ROOT=<db_dir>` is required so the harness fault marker file can be written).
