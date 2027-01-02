# `std/crypto` default VM step-budget fix

At `63495054` (see [sha-context.md](sha-context.md)), `cargo test --locked --offline -p slime-stdlib --test stdlib_check execute_all_bundled_tests` failed because the embedded `std/crypto` package's X25519 and Ed25519 tests exceeded the unchanged `VmConfig::default().max_steps = 10_000_000` (`crates/slime-vm/src/vm.rs:55`) due to TweetNaCl-style nested loops over 16-limb `[i64; 16]` field elements, naive 254S+251M inversion / 251S+249M `pow2523`, full multiply by `121665`, and two separate Ed25519 scalar multiplies inside `ed25519_verify`.

Implementation commit `a5b6d944` (`std/crypto/src/lib.slime`, `std/crypto/AUDIT.md`) replaces only the internal Curve25519 / Edwards25519 field arithmetic and scalar multiplication:

- `struct Fe` with 10 unrolled `i64` limbs in alternating 26/25-bit radix-$2^{25.5}$ representation, zero loops, zero array indexing, zero lookup tables, and inlined 11-step floor-carry reduction (`max |h_k| < 2^62`, leaving headroom under `i64::MAX` even on `4x * 2x` / `3x * 3x` inputs).
- Dedicated `gf_sq` (55 muls vs 100), scalar `gf_mul121665`, and 4-word `load_le64`/`store_le64` `gf_unpack`/`gf_pack` with two floor-carry passes plus branchless canonical `q` reduction mod $2^{255}-19$.
- Shared optimal addition chain `gf_pow250_1_and_11` (`gf_inv`: 254S+11M; `gf_pow2523`: 252S+10M).
- Branchless constant-time 2-bit windowed `ed_scalarmult` using 4 local `EdCached` points (`c0..c3`), 3 masked `ed_cached_cselect` calls (zero arrays, zero secret-dependent branches/indices/shifts), `ed_double_xyz` (4S+3M), `ed_double_from_xyz` (4S+4M), and `ed_add_cached` (7M).
- Public-input-only Shamir double scalar multiplication `ed_scalarmult_double_public` in `ed25519_verify` (matching `std/crypto/AUDIT.md` §4.5).
- Removed `@max_steps(0)` from `test "ed25519 matches RFC 8032 TV1 and rejects malleability"` so `slime test` also enforces the default step limit.
- Zero changes to `VmConfig::default().max_steps`, `crates/slime-vm/`, `crates/slime-stdlib/`, public APIs, `@no_alloc`, `Secret<T>` taint handling, or the 3 audited `Secret.declassify_*` sites.

## Machine and tools

- macOS 27.3.1 (26C91) arm64
- Rust `1.100.1` (`20ddd0171 2026-11-25`)
- LLVM/Clang/LLD `23.1.8`
- Node `v26.15.1`
- Python `3.15.3`

## Before (`63495054`) and after (`a5b6d944`)

Baseline `stdlib_check` control (`all_std_modules_parse_format_roundtrip_and_type_check`) passed in 0.64 s, while `execute_all_bundled_tests` failed:

- `crypto __test_4_x25519_matches_rfc_7748_and_rejects_low_order_point: Trap { code: Panic, message: "VM step limit exceeded", span: Span { file: 4294967295, start: 0, end: 0 } }`
- `crypto __test_5_ed25519_matches_rfc_8032_tv1_and_rejects_malleability: Trap { code: Panic, message: "VM step limit exceeded", span: Span { file: 4294967295, start: 0, end: 0 } }`

Exact interpreter step counts measured via `vm_steps()` under `slime run --backend vm --no-record --json`:

| Workload | Before (`63495054`) | After (`a5b6d944`) | Reduction | Headroom vs 10M |
| --- | ---: | ---: | ---: | ---: |
| `x25519` test body (5 scalar mults) | `87,840,799` (16.33 s) | `4,292,569` (4.17 s)* | **20.46x** | 2.33x |
| `ed25519` test body (pk + sign + verify + rejects) | `208,676,419` (39.82 s) | `5,993,025` (1.74 s) | **34.82x** | 1.67x |
| `d05_kat_parity_mask()` (all 8 primitives) | `202,040,196` (39.89 s) | `7,579,241` (2.14 s) | **26.66x** | 1.32x |

\*`x25519` wall-clock run overlapped with parallel host load; `slime test std/crypto/src/lib.slime --backend vm` ran `x25519` in `1075.740 ms` and `ed25519` in `1538.006 ms`.

Sizes:

- `std/crypto/src/lib.slime`: `78,219` -> `91,453` bytes
- Debug `slime` CLI binary: `179,617,872` (from [sha-context.md](sha-context.md) at `63495054`) -> `179,627,440` bytes (`+9,568` bytes, `+0.0053%`)

## Commands run

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked --offline -p slime-stdlib --test stdlib_check all_std_modules_parse_format_roundtrip_and_type_check
cargo test --locked --offline -p slime-stdlib --test stdlib_check execute_all_bundled_tests
cargo test --locked --offline --no-fail-fast -p slime-stdlib --test stdlib_check --test source_no_tests --test stdlib_dedup_review --test module_editions
cargo clippy --locked --offline --no-deps -p slime-stdlib --lib -- -D warnings
cargo build --locked --offline -p slime-cli
export SLIME_BIN="$CARGO_TARGET_DIR/debug/slime"
"$SLIME_BIN" audit std/crypto/src/lib.slime --trusted --json
"$SLIME_BIN" test std/crypto/src/lib.slime --backend vm --no-record --json
"$SLIME_BIN" test std/crypto/src/lib.slime --backend jit --jobs 2 --no-record --json
cargo test --locked --offline -p slime-pkg --test sha_context
cargo test --locked --offline -p slime-cli --test c06_security_hardening
python3 -B tools/spec_facts.py --check
```

## Results

- `slime-stdlib`: `stdlib_check` **5/5 passed** in `4.73 s` (including `all_std_modules_parse_format_roundtrip_and_type_check` and `execute_all_bundled_tests` with zero heap allocations on freestanding/text-data modules), `source_no_tests` **2/2 passed**, `stdlib_dedup_review` **3/3 passed**, `module_editions` **2/2 passed**.
- `cargo clippy --locked --offline --no-deps -p slime-stdlib --lib -- -D warnings`: **pass** (0 warnings).
- `slime test std/crypto/src/lib.slime --backend vm --no-record --json`: **7/7 passed** (`2881.222 ms`; `x25519` `1075.740 ms`, `ed25519` `1538.006 ms`).
- `slime test std/crypto/src/lib.slime --backend jit --jobs 2 --no-record --json`: **7/7 passed** (`compile_ms: 2806.574`, `run_ms: 4.709`; `x25519` `2.787 ms`, `ed25519` `3.797 ms`).
- `slime audit std/crypto/src/lib.slime --trusted --json`: `unregistered_externs: []`, exact 3 `Secret.declassify_*` sites preserved (lines 760, 1109, 1140) and 8 `.expose_secret` sites.
- `slime-pkg --test sha_context`: **1/1 passed** (`0.24 s`).
- `slime-cli --test c06_security_hardening`: **3/3 passed** (`3.29 s`).
- Four-engine parity (`vm`, `jit`, `native`, `wasm` via Node):
  - `d05_kat_parity_mask` (real embedded `std.crypto` on Wasm32): VM `255` (`2.30 s`), JIT `255` (`3.78 s`), native `255` (`2.05 s`), Wasm32 `255` (trap `0`).
  - `extra_rfc_vectors` (full-byte RFC 7748 `a_pk`/`b_pk`, §5.2 vector 2, bit-255 flip invariance, non-canonical `u = p + 9` and `u = p` reject, OpenSSL-verified Ed25519 1-byte message and RFC 8032 TV3, wrong message reject, non-canonical `R = p` reject): VM `1023` (`4.36 s`), JIT `1023` (`3.68 s`), native `1023` (`1.74 s`), Wasm32 `1023` (trap `0`).
  - `std/crypto/tests/context.slime`: VM `0` (`10.072 ms`), JIT `0` (`220.118 ms`), native `0` (`775.721 ms`), Wasm32 `0` (trap `0`).
  - `std/crypto/tests/review_interleaved_sha.slime`: VM `0` (`53.438 ms`), JIT `0` (`293.610 ms`), native `0` (`676.582 ms`).

## What is still open

- `python3 -B tools/spec_facts.py --check` fails identically to base `63495054`: `skills/slime/SKILL.md:296` and generated spec files still report `57` embedded stdlib modules instead of `58` (pre-existing from embedding `std/crypto`; out of scope for this `std/crypto/`-only change).
- Release binary size, non-macOS hosts (Linux/Windows), constant-time hardware dudect on the new 10-limb implementation, and the external cryptography audit listed in `std/crypto/AUDIT.md` remain open.
