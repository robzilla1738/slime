# Slime Specification — 04 · Capabilities, Verification, and Worlds (v0.4)

Slime keeps side effects explicit through statically specialized capabilities (`uses` / `with`), bakes seeded property shrinking (`forall`) and bounded model checking (`std.verify`) into `slime test`, and retains opt-in programmable history (`@world`, `Tape<I>`, `Run<W, I>`) with **zero bytes** linked into `--release` builds that omit them.

---

## 1. Explicit Capabilities (`uses` / `with`)

Ordinary functions have no ambient access to hardware, clocks, files, sockets, or OS entropy. Side effects declare `uses { ... }` and bind concrete providers at composition boundaries via `with { ... } { ... }`:

| Capability | Checked Built-in Operations | Provider Syntax | Runtime Status (`v0.5-dev`) |
| :--- | :--- | :--- | :--- |
| `Gpu` | `draw_instanced`, `dispatch`, `workgroup_barrier`, `storage_barrier` | `Gpu.Null`, `Gpu.Headless` | Active today (`Gpu.Null` in `slime test`/`slime-vm`; barriers in `@gpu(compute)` and `--gpu-oracle`) |
| `Clock` | `delta_secs() -> f32` | `Clock.Fixed(dt: ...)` | Type-checked in library `uses { Clock }` functions; rejected in `main`/`test` (`E0315`) until T11 host/deterministic providers land |
| `Input` | `pressed(key)`, `held(key)`, `released(key) -> bool` | `Input.Scripted([(tick, ev), ...])` | Type-checked in library `uses { Input }` functions; rejected in `main`/`test` (`E0315`) until T11 host/deterministic providers land |
| `Window` | *(none yet — T11)* | `Window.Virtual(w, h)` | Provider syntax reserved; operation calls fail with `E0310` until T11 |
| `Audio` | *(none yet — T11)* | `Audio.Capture` | Provider syntax reserved; operation calls fail with `E0310` until T11 |
| `Fs` | *(none yet — T11)* | `Fs.Memory` | Provider syntax reserved; operation calls fail with `E0310` until T11 |
| `Net` | *(none yet — T11)* | `Net.Mock` | Provider syntax reserved; operation calls fail with `E0310` until T11 |
| `Random` | *(none yet — T11)* | `Random.Seeded(seed: u64)` | Provider syntax reserved; operation calls fail with `E0310` until T11 |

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

## 4. Determinism Profiles & Multi-Rate Real-Time Audio

| Profile | Guarantee |
| :--- | :--- |
| **`Local`** | Bit-identical replay on the same pinned build, arch, and environment |
| **`Portable`** | Bit-identical across native x86-64/ARM64 and `wasm32` (checked integer/fixed-point, canonical `Map`/`Set`, no unrecorded GPU readbacks) |
| **`Presentation`** | Tolerance-based visual/audio comparison (`@gpu`, DSP playback) |

Interactive apps separate three rates:
1. **Logical simulation** (e.g., 60/120 Hz): fixed `dt`, recorded on `Tape<I>`.
2. **Presentation** (e.g., 60/120/144 Hz): `@render(world, alpha)` with `alpha` in `[0.0, 1.0)`.
3. **Real-time audio/DSP** (44.1/48 kHz, blocks of 64/128/256 samples): strictly `@no_alloc`, lock-free SPSC command rings (`@copy` structs), offline reproducible under `Audio.Capture`, and epoch-pinned `PreparedCallback` live hot-swaps in `slime-cranelift`.
