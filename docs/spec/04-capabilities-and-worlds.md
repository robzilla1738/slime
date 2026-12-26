# Slime Specification — 04 · Capabilities, `.slimerun`, Verification, and Worlds (v0.5)

Slime keeps side effects explicit through statically specialized capabilities (`uses` / `with`), separates real OS execution (`slime run`) from zero-syscall test sandboxing (`slime test`), records 3-tier **`.slimerun` (`SLMRUN01`)** flight traces for CoW time-travel debugging and differential **`slime prove`**, and ships seeded `forall`, `std.verify`, `std.sim`, and opt-in `@world` with **zero bytes** linked into default `--release` builds.

---

## 1. Explicit Capabilities (`uses` / `with`)

Ordinary functions have no ambient access to hardware, clocks, files, sockets, or OS entropy. Side effects declare `uses { ... }` and bind concrete providers at composition boundaries via `with { ... } { ... }`:

| Capability | Checked Built-in Operations | Provider Syntax | Runtime Status (`v0.5`) |
| :--- | :--- | :--- | :--- |
| `Gpu` | `draw_instanced`, `dispatch`, `workgroup_barrier`, `storage_barrier` | `Gpu.Null`, `Gpu.Headless` | Active (`Gpu.Null` in `slime test`/`slime-vm`; barriers in `@gpu(compute)` and `--gpu-oracle`) |
| `Clock` | `delta_secs() -> f32` (plus `slime-io` monotonic/epoch bridge) | `Clock.Fixed(...)` | **Active** (`runtime_active: true`; real OS in `slime run`, sandboxed in `slime test`) |
| `Fs` | `slime-io` file/dir operations | `Fs.Memory` | **Active** (`runtime_active: true`; real OS in `slime run`, sandboxed in `slime test`) |
| `Net` | `slime-io` TCP/DNS operations | `Net.Loopback`, `Net.Mock` | **Active** (`runtime_active: true`; real OS in `slime run`, sandboxed in `slime test`) |
| `Random` | `slime-io` CSPRNG / deterministic PRNG | `Random.Seeded(seed: u64)` | **Active** (`runtime_active: true`; real OS in `slime run`, sandboxed in `slime test`) |
| `Env` / `Args` | `slime-io` env/CLI access | `MemEnv` / `MemArgs` | **Active** (`runtime_active: true`; real OS in `slime run`, sandboxed in `slime test`) |
| `Input` | `pressed(key)`, `held(key)`, `released(key) -> bool` | `Input.Scripted([(tick, ev), ...])` | Type-checked in library `uses { Input }` functions; `E0315` in `main`/`test` until host input wiring |
| `Window` / `Audio` | *(reserved for window/audio host capabilities)* | `Window.Virtual(w, h)`, `Audio.Capture` | Provider syntax reserved; calls fail with `E0310` |

**OS vs zero-syscall test sandboxing (`T11`):** Private helpers infer `uses { ... }` automatically while `pub fn` package boundaries require explicit `uses { ... }` (`E0315` with machine-applicable fix hints). `slime run` receives real OS providers (`slime-io::os`, recording capability invocations into `host_caps.trace` and persisting them on `--save-run` or crash). `slime test` exposes **only `Console`** by default at runtime, rejecting ungranted OS calls with `TrapCode::MissingCapability` unless overridden with deterministic in-memory or user capability-trait providers (`with { Cap: [dyn] provider }`, `Fs.Memory`, `Net.Loopback`, `Clock.Fixed`, `Random.Seeded`).

Calling an unknown operation or provider name on any built-in or user-declared capability fails at compile time with **`E0310`**, listing valid operations/providers for that capability and suggesting the nearest match by edit distance. Under `edition = "0.4"` (including manifests without `edition` or with legacy `edition = "2026"`), string literals containing `{ident}` where `ident` resolves to an in-scope local, parameter, or `const` emit warning **`W0101`** ahead of `edition = "0.5"` interpolation.

```slime
@copy
struct Controls { braking: bool }

enum Key { Space }

fn read_controls() -> Controls uses { Input } {
    Controls { braking: Input.held(Key.Space) }
}
```

Capability calls are statically monomorphized—no vtables or mock code survive into release builds. Errors flow through `Result<T, E>` and `Option<T>`.

---

## 2. Seeded `forall` Property Tests & `std.verify`

### 2.1 `forall` Property Tests
Any module can declare property tests directly alongside unit tests:
- `test "name" (forall x: T, y: U) { ... }`
- Legal parameter types (`E0332` otherwise): `bool`, integers, `f32`/`f64`, `String`, `Vec<T>`, `[T; N]`, and non-linear structs/enums.
- `slime-vm` runs deterministic seeds (`0..64` default, `--fuzz-cases N`, `--seed S`), tracks MIR branch edges to prioritize novel paths, and shrinks failing counterexamples structurally within `< 500 ms` budget.
- Failures emit a self-contained `slime-replay-v1:<base64url>` token. **`slime keep --replay <token> [--file PATH] [--name NAME] [--out OUT.slime | --stdout]`** materializes a standalone zero-dependency regression `test "..."`.
- `--release` shakes out all `test` and `forall` items for byte-for-byte identical release artifacts.

```slime,run
test "wrapping add commutes" (forall a: i32, b: i32) {
    assert a.wrapping_add(b) == b.wrapping_add(a)
}
```

### 2.2 Bounded Model Checker (`std.verify`)
`std.verify` runs purely in `slime-vm` over `u64`-packed states with zero reflection or release-binary cost:
- `explore(initial, cfg, step, check) -> ExploreResult`: BFS with shortest-counterexample trace reconstruction.
- `explore_dfs(initial, cfg, step, check) -> ExploreResult`: DFS tracking minimum discovery depth per state.
- `invariant(initial, cfg, step, pred) -> ExploreResult`: BFS state-invariant verifier.
- `invariant_transition(initial, cfg, step, transition_ok) -> ExploreResult`: verifies `(state, action, next)` transitions including self-loops and revisits.
- `linearizable(initial_ref, ops, max_states, ref_step) -> LinearizeResult`: memoized Wing-Gong linearization checker for bounded concurrent histories (`ops.len() <= 64`). Check `truncated` to distinguish budget exhaustion from a proven counterexample.

Embedded `std.*` modules (including `std.verify`) resolve via standalone `use std.<mod>.*` or `use std.<mod>.{...}` across CLI, package, and `slime-wasm` builds with embedded `test` blocks stripped (unknown imports fail with `E0211`):

```text
let cfg = ExploreConfig { action_count: 1u32, max_depth: 8u32, max_states: 32u32 }
assert invariant(0u64, cfg, next_state, bounded).status == SearchStatus.Exhausted
```

---

## 3. Opt-In Worlds & 0-Based Replay (`@world`, `Tape<I>`, `Run<W, I>`)

Plain libraries and DSP kernels never require `@world`. Programs opting into rewind/branch/diff annotate:
- **`@world struct W`**: closed, pointer-free serializable state graph (`E0402` / `E_WORLD_INVALID` if it contains raw pointers, live OS/GPU handles, views, or closures).
- **`@params struct P`**: typed tunable parameters swapped cleanly without arbitrary symbol patching.
- **`@step fn advance(mut w: W, input: I [, params: P])`**: pure logical step (rejects `Gpu`/`Window`/`Fs`/`Net`, `E0315`).
- **`@render fn draw(w: W [, alpha: f32]) uses { Gpu }`**: read-only presentation.

**Strict 0-based tick indexing:** `run.at(0)` is the initial state before any inputs execute; `inputs[t]` (`0 <= t < N`) transitions `state[t]` → `state[t + 1]`; `run.branch(after: t)` inherits `0..=t` untouched and first executes `inputs[t]`.

| API | Semantics |
| :--- | :--- |
| `Tape<I>` (`len`, `get`, `shift`) | Immutable input sequence `0..N` |
| `simulate(init, tape, ticks:, using:, params:)` | Runs `tape` to produce `Run<W, I>` |
| `run.at(t)` / `run.final_state()` | Reconstruct state `0..=N` |
| `run.branch(after: t)` | Private fork (`set_params`, `set_step`, `run(count)`) |
| `run.first(pred)` / `run.contains(pred)` | Query earliest matching tick |
| `a.diff(b, observe)` | Earliest differing tick via shared projection |
| `run.minimize(pred)` | Shrinks failing `Tape<I>` within step budget |

Canonical snapshots exclude allocator addresses and struct padding; cross-schema diffs require `observe`.

---

## 4. `.slimerun` Flight Recording, Time-Travel, `slime prove` & `Sim`

### 4.1 3-Tier `.slimerun` (`SLMRUN01`) Recording & `Secret<T>` Scrubbing
- **Tier 1 (dev/test ON by default):** `slime run`, `slime test`, and `slime dev` capture `.slimerun` recordings on crash/failure (`--save-run [PATH]` / `--no-record`).
- **Tier 2 (default `--release` OFF):** adds **`0 B`** of recorder/checkpoint symbols (`nm` clean).
- **Tier 3 (opt-in `--release --record`):** `slime build --target native --release --record` links `slime_record.c` and `slime_checkpoint.c` (`compile_native_with_record(..., true)`).
- Lock-free power-of-two per-task rings record 16-byte compact sync tokens and file metadata tokens (avoiding synchronous warm-cache body hashing). `Secret<T>` values are zeroed before encoding (`slime_record_scrub_secret` / leak verification). Every archive records `ReplayFidelity`: `Exact` < `LocalFastMath` (`@fast_math`) < `BoundaryTainted` (`MutPtr<T>` FFI).

### 4.2 CoW Time-Travel, Provenance, `slime prove` & `slime keep`
- **`slime open <file.slimerun>`** inspects the timeline; **`slime query <file.slimerun> <events|tasks|value|last-write> [--at STEP|crash] [--target SPEC]`** walks 4 KiB CoW checkpoints + narrowed write-barrier logs (`p95 < 1 ms` on `256 MiB` state); **`slime dap [<file.slimerun>]`** speaks Content-Length stdio DAP (reverse-continue, step-back, watchpoints).
- **`slime prove <file.slimerun> [--source FILE] [--continue sim] [--sims N]`** replays recorded capability streams against edited code, returning **`fixed`** (exit 0), **`still_broken`** (exit 1), or **`diverged`** (exit 2 — e.g. unrecorded/skipped capability calls). Verified `90/100` genuine fixes and `0/100` false `fixed` verdicts.
- **`slime keep <file.slimerun> --name NAME [--out FILE]`** delta-minimizes and secret-scrubs a recording into a standalone `.slime` regression test.

### 4.3 Deterministic Simulation (`Sim` / `std.sim`) & SMT-LIB2 Export
- **`std.sim`** provides `SimClock`, `SimSeed`, `TickQueue16`, `FaultSchedule16`, and `ReplayDigest` for pure-Slime deterministic fault/race replay tests.
- **`slime-replay`** adds `Sim(seed)` cluster fault injection (10,000 runs, 20/20 planted bugs caught & shrunk) and opt-in SMT-LIB2 query export.

---

## 5. Determinism Profiles & Multi-Rate Real-Time Audio

| Profile | Guarantee |
| :--- | :--- |
| **`Local`** | Bit-identical replay on the same pinned build, arch, and environment |
| **`Portable`** | Bit-identical across native x86-64/ARM64 and `wasm32` (checked integer/fixed-point, canonical `Map`/`Set`, no unrecorded GPU readbacks) |
| **`Presentation`** | Tolerance-based visual/audio comparison (`@gpu`, DSP playback) |

Interactive apps separate three rates:
1. **Logical simulation** (e.g., 60/120 Hz): fixed `dt`, recorded on `Tape<I>`.
2. **Presentation** (e.g., 60/120/144 Hz): `@render(world, alpha)` with `alpha` in `[0.0, 1.0)`.
3. **Real-time audio/DSP** (44.1/48 kHz, blocks of 64/128/256 samples): strictly `@no_alloc`, lock-free SPSC command rings (`@copy` structs), offline reproducible under `Audio.Capture`, and epoch-pinned `PreparedCallback` live hot-swaps in `slime-cranelift`.
