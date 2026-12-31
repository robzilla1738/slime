# 9. Deployment, debugging, recovery drills, and measured limits

## Build, size, and package

```sh
slime check my_app --locked --offline
slime build my_app --target native --release --out dist/native
slime build my_app/src/gpu.slime --lib --target web --emit-shaders --emit-compute --out dist/web
slime size dist/native/my_app --ledger
slime package my_app --format app
```

Use `slime explain <CODE>` for offline error guidance and `slime guide --section <TOPIC>` for the embedded agent guide (`skills/slime/SKILL.md`).

## Debugging and device replay (`SLMDEVR1`)

1. **Deterministic CPU/service bugs:** record with `--record all --record-policy record.toml --record-out case.slimerun`, then inspect offline with `slime rewind case.slimerun` and `slime prove case.slimerun --candidate my_app --expect order.contract`.
2. **GPU/device mismatches:** inspect `.slimecase` `SLMDEVR1` envelopes offline without executing kernels:

```sh
slime open case.slimecase --json
node apps/dispatch/compute/device-replay-check.mjs case.slimecase
```

Check `is_real_gpu`, `can_certify_device_timing`, `can_certify_driver_fault`, `odd_tile_tail`, and `no_readback_restored`. Tampering with a single byte or unauthenticated key fails closed.

## Tested recovery drills

Every recovery step below is verified automatically by `python3 -B tools/q05/verify_q05.py`:

| Failure signature | Cause | Verified fix |
| --- | --- | --- |
| `E0008` | Rust-style `::` path separator | Replace `::` with `.` |
| `E0315` | Public caller omits required capability | Add `uses { ... }` or wrap in `with { ... } { ... }` |
| `E0406` | Missing call-site `mut` | Prefix argument with `mut` (`f(mut x)`) |
| `E_ALLOC_IN_NO_ALLOC` | Heap allocation reached inside `@no_alloc` | Switch to fixed array or `try_push` on pre-sized buffer |
| `invalid SLMDEVR1` / SHA mismatch | Corrupted or tampered `.slimecase` | Re-export clean envelope; never bypass digest check |

Compiler-verified refusals:

```slime,compile_fail(E0008)
pub fn main() -> i32 {
    std::math::abs(-1)
}
```

```slime,compile_fail(E0406)
fn bump(mut x: i32) -> i32 { x + 1 }
pub fn run() -> i32 {
    let mut n = 0
    bump(n)
}
```

## Measured overhead and honest current limitations

These numbers come straight from merged order evidence on Apple M5 Max (`macOS arm64`) — see each linked evidence file for exact commit and commands:

| Area | Measured result | Honest limitation / open item | Source |
| --- | --- | --- | --- |
| Native parked async tasks (S04) | `418 B/task` at 100k parked (`41.8 MB` vs `84 GB` reserved OS fibers at 10k) | `ChanSelectWait` and `race` discard tasks still fall back to OS fibers on native | PR #531 |
| Portable `@cpu_gpu` Wasm (X09) | `gpu.wasm` `782 B` raw (`446 B` gzip), `21.4 KB` WGSL | `powermetrics` energy needs root; compiled native Slime `b=32` timing parity vs C++/NEON remains open | [X09 evidence](../v0.1.0/evidence/orders/X09/README.md) |
| MPS CNN convolution (X09) | `32/32` acc, `0.241 ms` resident `b=32` (`0 B` 50-cycle reclaim delta) | `max_abs = 1.036e-02` due to Apple Silicon MPS internal FP16 operand path; use `gpu_metal` / `vendor_accelerate` for `< 3e-6` parity | [X09 evidence](../v0.1.0/evidence/orders/X09/README.md) |
| Cross-chip ML training (M03) | C++20 `0.079 ms` vs Metal 4 `12.91 ms`, both `loss 1.447 -> 0.0029` | Raw Metal `exp`/`log`/`pow` diverges from C++20 SHA-256 until software math is wired | [M03 evidence](../v0.1.0/evidence/orders/M03/README.md) |
| Release DWARF debug info (T07) | `0` `__slime_` leaks | Release `-O2` composite-type DWARF recovery currently below 90% target (`16.7%`–`28.6%` on tested fixtures) | `swarm.py status` (`T07`) |

## Exercise

Run `slime explain E0406`, fix a local copy of the broken `bump(n)` snippet above, and confirm `slime check` passes with zero errors.
