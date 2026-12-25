# Slime specification — 04 · Capabilities, worlds and programmable history

An edit can change an implicit `Replay` requirement without changing the
source signature. The [incremental checker and MIR reuse rules](../v0.3-incremental.md)
explain when callers must be checked against the new contract.

Slime keeps side effects explicit through statically specialized capabilities (`needs` / `provide`) and provides **opt-in programmable history** (`@world`, `@step`, `@render`, `@params`, `Tape<I>`, `Run<W, I>`) with **zero release-build overhead** for programs that do not use it.

---

## 1. Explicit Capabilities (`needs` / `provide`)

Ordinary Slime functions have no ambient access to the clock, filesystem, network, GPU, audio hardware, input devices, or OS randomness. Any function performing external I/O declares its required capabilities in its signature:

```slime
fn read_controls() -> Controls needs { Input } {
    Controls { braking: Input.held(.Space) }
}
```

### 1.1 Standard Capabilities (v0.1)

| Capability | Purpose | Typical Headless/Test Provider |
| :--- | :--- | :--- |
| `Gpu` | Pipelines, buffer uploads, draw/compute dispatch | `Gpu.Null` (no-op) or `Gpu.Headless` (offscreen capture) |
| `Window` | Surface size, DPI scale, quit events | `Window.Virtual(width, height)` |
| `Input` | Keyboard, mouse, gamepad, touch state | `Input.Scripted([(tick, event), ...])` |
| `Audio` | Real-time audio device output | `Audio.Capture` (offline buffer recording) |
| `Clock` | Monotonic frame/wall clock deltas | `Clock.Fixed(dt: 1.0 / 60.0)` |
| `Fs` | Explicit scoped file I/O | `Fs.Memory(files)` |
| `Net` | Explicit sockets/HTTP | `Net.Mock(responses)` |
| `Random` | Seeded or OS entropy | `Random.Seeded(seed: u64)` |

Custom capabilities are declared with `capability`:

```slime
capability Storage {
    fn load(key: str) -> Result<Vec<u8>, StorageError>
    fn save(key: str, data: [u8]) -> Result<(), StorageError>
}
```

### 1.2 Static Specialization (`provide`)
Composition boundaries bind concrete providers using `provide { ... } { ... }`:

```slime
test "particles expire deterministically" {
    provide {
        Clock.Fixed(dt: 1.0 / 60.0),
        Input.Scripted([(0, .Space)]),
        Gpu.Null,
    } {
        let mut world = World.new()
        for _ in 0..120 {
            tick(mut world)
        }
        assert world.particles.len() == 0
    }
}
```

Compile-time guarantees:
- **Zero runtime overhead:** Capability calls are statically monomorphized against the active `provide` set. No vtables or mock code survive into release builds.
- **No hidden ambient errors:** Error-returning capability calls return `Result<T, E>` (single error channel; no `fails` keyword).
- **Speculative safety in previews:** In `slime dev` preview branches, external write capabilities are intercepted and logged as *proposed effects* rather than executed against live disks or networks.

---

## 2. Opt-In Worlds (`@world`, `@step`, `@render`, `@params`)

Plain math libraries, CLI tools, audio synthesizers, and physics kernels **never** need `@world`. Programs that opt into deterministic simulation, live time-scrubbing, or rollback annotate their state boundary explicitly:

- **`@world struct W { ... }`**: Declares a closed, pointer-free, canonically serializable state graph.
  - Allowed: primitives, math types, `@copy` structs/enums, owned `String`/`Vec`/`Map`/`Set`/`table<T>`/`Id<T>` containing valid world types.
  - Rejected (at the exact offending field path): raw pointers, live OS/file/socket handles, GPU device buffers, borrowed views, closures, and opaque foreign objects. Asset references use stable typed keys (e.g., `AssetId`).
- **`@params struct P { ... }`**: Declares explicit, typed, tunable simulation parameters (gravity, friction, braking multiplier, gain). **Replaces arbitrary symbol patching:** experiments and live tuning can only swap typed `@params` values—never rewrite arbitrary variables or memory.
- **`@step fn advance(mut world: W, input: I)`** (or **`(mut world: W, input: I, params: P)`**): Pure logical transition function (no `Gpu`/`Window`/`Fs`/`Net` capabilities). Advances state by one logical tick.
- **`@render fn draw(world: W)`** (or **`(world: W, alpha: f32)`**): Reads completed state with `needs { Gpu }`. May execute zero, one, or multiple times per tick (interpolation) and is skipped automatically during headless replay unless visual capture is requested.

---

## 3. Canonical 0-Based Tick Indexing

**All Slime APIs, specs, tools, and tests use strict 0-based tick indexing:**

- **State index `0`** (`run.at(0)`) is the **initial world state** produced by the constructor before any inputs run.
- **`inputs: Tape<I>`** of length `N` is indexed **`0..N`**: **`inputs[t]` transitions `state[t]` → `state[t + 1]`**.
- After running `N` steps, `Run<W, I>` contains **`N + 1` states** (`0..=N`). `run.final_state()` equals `run.at(N)`.
- **`run.branch(after: t)`** forks a private mutable branch initialized at `state[t]`:
  - States `0..=t` are inherited untouched from the parent run.
  - The **first input executed** on the branch is **`inputs[t]`**, producing `state[t + 1]`.
  - Editing code or `@params` on a branch created with `after: t` **cannot** alter states `0..=t`.

Example trace (nominal flight starting at `h = 240, v = 4`, brake engaged starting at input index `12`):
- `state[0] = (h = 240, v = 4)`
- `inputs[0]` (`braking: false`) transitions `state[0]` → `state[1] = (h = 235, v = 5)`
- ...
- `state[12] = (h = 114, v = 16)`
- `inputs[12]` (`braking: true`) transitions `state[12]` → `state[13]` (`v = 16` under `×1`, `v = 15` under `×2`, `v = 14` under `max(4, v + 1 - b*3)`).

---

## 4. Programmable History API (`Tape<I>`, `Run<W, I>`, `Branch<W, I, P>`)

Recorded histories are ordinary typed values in the standard library (linked only when referenced):

| Type / Operation | Signature Summary | Semantics |
| :--- | :--- | :--- |
| `Tape<I>` | Immutable sequence of typed inputs | Indexed `0..N`; construct with `Tape.from(items)` or `Tape.generate(len, \|tick\| ...)` |
| `tape.len()` | `-> usize` | Number of input transitions `N` |
| `tape.get(t)` | `-> Option<I>` | Input at tick transition `t -> t + 1` |
| `tape.shift(pred, delta)` | `-> Result<Tape<I>, TapeError>` | Shifts matching gesture events by signed offset `delta` (errors if out of bounds or reordered) |
| `simulate(init, tape, ticks:, using:, params:)` | `-> Run<W, I>` | Executes `tape` from `init` for `ticks` transitions (default step or explicit `using:` fn) |
| `Run<W, I>` | Initial state + `Tape<I>` + checkpoints + build/profile/schema metadata | Immutable recorded run |
| `run.at(t)` | `-> Result<W, HistoryError>` | Reconstructs read-only state at tick `t` (`0 <= t <= N`) |
| `run.final_state()` | `-> W` | State at final tick `N` |
| `run.branch(after: t)` | `-> Result<Branch<W, I, P>, HistoryError>` | Forks private experiment starting at `state[t]` (next input is `inputs[t]`) |
| `branch.set_params(p)` | `-> Result<(), HistoryError>` | Replaces typed `@params` value `P` cleanly |
| `branch.set_step(step_fn)` | `-> Result<(), HistoryError>` | Selects an alternative `@step` implementation |
| `branch.run(count)` | `-> Result<Run<W, I>, HistoryError>` | Advances `count` transitions from the branch point using recorded inputs (or error if unavailable) |
| `run.first(pred)` | `-> Option<(u32, W)>` | Earliest `(tick, state)` satisfying `pred` |
| `run.contains(pred)` | `-> bool` | Whether any tick satisfies `pred` |
| `a.diff(b, observe)` | `-> Result<Option<DiffWitness<O>>, HistoryError>` | Compares `observe(state)` at every aligned tick `0..=min(len_a, len_b)` and returns the earliest differing tick (plus unpaired suffix length separately) |
| `run.minimize(pred)` | `-> Result<MinimizeReport<I>, HistoryError>` | Searches for a smaller valid `Tape<I>` that still triggers the exact failure predicate within an explicit step budget |

Notes:
- Missing history, incompatible schemas, or unavailable inputs always return typed `Result<_, HistoryError>`—never silently synthesize bogus states.
- Cross-schema comparisons require projecting both runs into a shared comparison struct via `observe`.
- Canonical snapshots exclude allocator addresses and struct padding bytes.

---

## 5. Determinism Profiles

Every simulation and `.tape` header declares one of three explicit execution profiles:

| Profile | Guarantee | Rules |
| :--- | :--- | :--- |
| **`Local`** | Bit-identical replay on the same pinned build, target architecture, and environment | Allows IEEE `f32`/`f64`, math intrinsics, seeded state, captured inputs |
| **`Portable`** | Bit-identical state at every tick across **native x86-64/ARM64 and `wasm32`** | Checked integer or explicit fixed-point math, canonical insertion-ordered `Map`/`Set`, deterministic reductions, no platform-divergent libm or unrecorded GPU readbacks |
| **`Presentation`** | Perceptual / tolerance-based comparison | Render shaders (`@gpu`), audio playback, and device-dependent effects compared against declared tolerances separately from gameplay state |

Parallel simulation passes (post-v0.1 or explicit jobs) must write disjoint slices/columns and merge in canonical deterministic order against a sequential reference path.

---

## 6. Multi-Rate Loops: Fixed Simulation, Presentation & Audio/DSP

Interactive applications routinely run at three distinct rates simultaneously:

1. **Logical Simulation Rate** (e.g., 60 Hz or 120 Hz): Fixed `dt`, driven by accumulator outside `@step`, recorded as 0-based ticks on `Tape<I>`.
2. **Presentation Frame Rate** (e.g., 60 / 120 / 144 / variable Hz): Calls `@render(world, alpha)` where `alpha: f32` is in `[0.0, 1.0)` for smooth interpolation between previous and current states without mutating `@world`.
3. **Sub-Tick & Real-Time Audio / DSP Rate** (e.g., 44.1 kHz / 48 kHz in fixed blocks of 64, 128, or 256 samples):
   - Audio callbacks are strictly **`@no_alloc`**, panic/trap-free via checked bounds and explicit `.saturating_*` / clamping, and **never** lock a mutex held by the simulation or UI thread.
   - Simulation ticks emit compact, `@copy` audio command structs (e.g., `NoteOn`, `SetCutoff`) into a bounded lock-free single-producer/single-consumer (SPSC) queue stamped with sample offset (`0..block_size`).
   - Under `provide { Audio.Capture }`, the exact same `@no_alloc` DSP kernel renders deterministically offline into a sample buffer for regression tests and golden waveform checks.
   - In `slime-cranelift`, `LiveSession::prepare_callback` returns a `session_id`-guarded `PreparedCallback` so warmed real-time audio callbacks execute across compatible epoch-pinned hot-swaps with zero Rust or Slime allocations (see [v0.3-dsp-review.md](../v0.3-dsp-review.md); sustained 10-minute × 3 CoreAudio trial remains pending on the final candidate).
