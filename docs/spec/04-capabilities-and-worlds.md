# Slime Specification — 04 · Capabilities, `.slimerun`, Verification, and Worlds (compiler 0.0.10)

Slime keeps side effects explicit through statically specialized capabilities (`uses` / `with`), separates real OS execution (`slime run`) from zero-syscall test sandboxing (`slime test`), records 3-tier **`.slimerun` (`SLMRUN01`)** flight traces for CoW time-travel debugging and differential **`slime prove`**, and ships seeded `forall`, `std.verify`, `std.sim`, and opt-in `@world` with **zero bytes** linked into default `--release` builds.

---

## 1. Explicit Capabilities (`uses` / `with`)

Ordinary functions have no ambient access to hardware, clocks, files, sockets, or OS entropy. Side effects declare `uses { ... }` and bind concrete providers at composition boundaries via `with { ... } { ... }`:

| Capability | Checked Built-in Operations | Provider Syntax | Runtime status |
| :--- | :--- | :--- | :--- |
| `Gpu` | `draw_instanced`, `dispatch`, `workgroup_barrier`, `storage_barrier` | `Gpu.Null`, `Gpu.Headless` | Active (`Gpu.Null` in `slime test`/`slime-vm`; barriers in `@gpu(compute)` and `--gpu-oracle`) |
| `Clock` | `delta_secs() -> f32`, `now_ns()`, `unix_ms()`, `sleep_until_ns(u64)`, `poll_ready_timers()` (last four return `u64`) | `Clock.Fixed(...)` | **Active** (`runtime_active: true`; real OS in `slime run`, sandboxed in `slime test`) |
| `Fs` | `open`, `stat`, `rename`, `remove`, `sync_dir`, `mkdir_all`, `read_dir`, `read_bytes`, `write_atomic`, `exists`, `mkdir_p` | `--grant-fs DIR` or `--io-mode memory` | Rooted files. Binary convenience methods added in 0.0.8. |
| `Stdio` | `read_bytes`, `write_bytes`, `flush` | OS streams | Binary input and output in 0.0.8. |
| `Net` | `tcp_listen`, `tcp_connect` | `--grant-net ADDR` or `--io-mode memory` | Loopback TCP. DNS is a host API. |
| `Db` | `open`, prepared statements, transaction and row methods | `--grant-db PATH` or `--io-mode memory` | SQLite with explicit database access. |
| `Random` | None | `Random.Seeded(seed: u64)` | The host supplies randomness. No source methods are registered. |
| `Env` / `Args` | `slime-io` env/CLI access | `MemEnv` / `MemArgs` | **Active** (`runtime_active: true`; real OS in `slime run`, sandboxed in `slime test`) |
| `Input` | `pressed(key)`, `held(key)`, `released(key) -> bool` | `Input.Scripted([(tick, ev), ...])` | Type-checked in library `uses { Input }` functions; `E0315` in `main`/`test` until host input wiring |
| `Window` / `Audio` | *(reserved for window/audio host capabilities)* | `Window.Virtual(w, h)`, `Audio.Capture` | Provider syntax reserved; calls fail with `E0310` |

Private helpers infer `uses`. Public functions declare their required capabilities explicitly (`E0315`). Tests run in a sandbox with ambient host files, TCP and SQLite disabled. A missing provider can trap with `MissingCapability`.

### Runtime grants

A declaration such as `uses { Fs }` describes a function's effects. Each run starts without OS file, TCP or SQLite access. The OS provider returns `Err(IoError.PermissionDenied)` for ungranted file and TCP operations and `Err(DbError.PermissionDenied)` for an ungranted database. Handle the error, or use `println(e)` to see its name and the relevant grant options.

Use flags with `slime run`, including `slime run --backend native`. For a standalone executable built with `slime build`, set the corresponding environment variables when launching it. The CLI ignores inherited grant variables when choosing grants for `slime run`.

| Access | Example flags for `slime run app.slime` | Environment for a built executable |
|---|---|---|
| Files relative to an existing directory | `--grant-fs ./data` | `SLIME_GRANT_FS_ROOT=./data` |
| Read-only files | `--grant-fs ./data --grant-fs-ro` | `SLIME_GRANT_FS_ROOT=./data SLIME_GRANT_FS_RO=1` |
| One loopback TCP port | `--grant-net 127.0.0.1:8080` | `SLIME_GRANT_NET=127.0.0.1:8080` |
| Any loopback port, including ephemeral listeners | `--grant-net loopback` | `SLIME_GRANT_NET=loopback` |
| One SQLite database file | `--grant-db ./orders.db` | `SLIME_GRANT_DB=./orders.db` |
| In-memory SQLite | `--grant-db :memory:` | `SLIME_GRANT_DB=:memory:` |

A database grant ending in `/` allows database paths under that directory. Prefer an exact file for a single database. File grants and database grants are independent. See the [two-directory tutorial](../v0.0.7-tutorial.md#write-a-file-with-slime-008).

`--io-mode os` is the default. For VM and JIT runs, `--io-mode memory` provides isolated in-memory files, simulated loopback TCP and in-memory SQLite. Save provider responses with `--record-io calls.tsv` and supply them offline with `--io-mode recorded --replay-io calls.tsv`. Transcripts can contain file contents and database values. Keep them private. The native backend supports OS mode only.

### Rooted files in 0.0.8

```slime
pub fn has_config() -> Result<bool, IoError> uses { Fs } {
    Fs.exists("config.txt")
}
```

`Fs.exists` returns `Ok(false)` only for a missing entry. `Fs.mkdir_p` creates missing parents. `Fs.read_bytes` returns the complete file as `Vec<u8>` up to 16 MiB, then reports `IoError.LimitExceeded`. For larger inputs use `Fs.open` and stream chunks. `Fs.write_atomic` writes a complete replacement up to the grant limit (16 MiB by default). On Unix, Slime flushes a temporary sibling, renames it into place, then syncs the directory. An error before rename leaves the existing file intact. A directory sync error after rename can leave the replacement visible with durability uncertain. See the [binary file example](../../contracts/examples/pos_fs_bytes.slime).

The source checker rejects operations outside the [capability catalog](../v0.0.7-api-reference.md), including direct DNS resolution.

```slime,compile_fail(E0310)
pub fn resolve_name() uses { Net } {
    let _ = Net.dns_resolve("localhost")
}
```

### Fixed frame deltas in callbacks

For a simulation that reads `Clock.delta_secs()`, bind `Clock.Fixed(dt: seconds)` around the step. The provider evaluates its one `f32` argument at scope entry. A positional argument also works, including the legacy spelling `Clock.Fixed(0)`. Inner providers temporarily replace the outer value. The value follows calls through private helpers, generic callbacks and scoped tasks. This lexical provider supplies only the frame delta. Calls to wall time, monotonic time and timer methods inside it are rejected during lowering. Use [recorded clock fixtures](#clock-fixtures) to replay those observations.

```slime,run
fn frame<T>(x: T) -> f32 { Clock.delta_secs() }
fn invoke<T>(callback: fn(T) -> f32 uses { Clock }, value: T) -> f32 {
    callback(value)
}
fn sample() -> f32 {
    let call = invoke
    call(frame, 7i32)
}
test "restore the outer frame delta" {
    with { Clock.Fixed(dt: 0.5f32) } {
        assert sample() == 0.5f32
        with { Clock.Fixed(0.25f32) } { assert sample() == 0.25f32 }
        assert sample() == 0.5f32
    }
}
```

A named callback uses the delta active **when it is called**. A private helper may choose and return it before a provider is bound. For example, if `let read = choose(flag)` selects `frame` above, calling `read(7i32)` under successive fixed deltas of `0.5f32` and `0.25f32` returns those two values. The helper runs once. An ordinary call outside the scope still requires `Clock`.

The compiler follows named callbacks through local record fields, tuple elements, indexed arrays and private helpers, including recursive calls. It evaluates each index once. A directly called private helper can return a callback or a record containing callbacks. A sibling field that uses `Clock.now_ns()` is allowed until selected for a fixed-clock call. Every possible target of the selected field must support the fixed provider.

Fixed-clock selection does not extend to callbacks supplied by public callers, replacements through mutable views or swaps, or factories called indirectly or across public or foreign boundaries. Returned values carrying loans, linear resources or cleanup obligations are also outside this support. Unsupported selections fail during lowering with `E0323`.

The private helper below infers `Clock` at the call through `read`. The public boundary must declare the effect or supply a provider.

```slime,compile_fail(E0315)
fn frame() -> f32 { Clock.delta_secs() }
fn sample() -> f32 {
    let read = frame
    read()
}
pub fn tick() -> f32 { sample() }
```

```slime,compile_fail(E0301)
fn wrong_precision() -> f32 {
    with { Clock.Fixed(dt: 0.125f64) } { Clock.delta_secs() }
}
```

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
- **`slime prove RUN --original OLD --source NEW --expect T:V [--sims N] [--json]`** reproduces the recorded VM failure, checks the candidate signature and compares its result to a typed expectation. The exits are `fixed_for_case` (0), `still_broken` (1), `diverged` (2), `no_longer_traps` (3) and `inconclusive` (4). A supported recorded test can use its original assertion. Missing provider history cannot establish a fix.
- **`--sims N`** requests N additional serial orders of sibling tasks for a scalar VM proof. `--continue sim` requests one alternative by default. Each execution starts from a fresh VM. The initial order does not count. An unmet request is inconclusive. See [dispatch choices and scope](../../bench/v06/replay/#controlled-task-orders).
- Browser `proveEdit` accepts `sims` and `continueSim` in its options. Alternative runs share one additional step budget. Resource exhaustion is inconclusive. The ordinary trace remains available separately from the last dispatch history.
- **`slime keep RUN --name NAME --source NEW --expect T:V [--sims N] [--out FILE]`** checks the scalar repair, reproduces the original trap with the generated test and reruns the test against the candidate. When asked for additional orders, both the call and the generated test must pass them and produce the same alternative history digest. Exhaustion or failure prevents output. MCP `slime_keep` accepts `sims` and `continue_sim`.
- **`slime test FILE --filter NAME --sims N --json`** runs N additional sibling orders for each selected plain VM test. Repeat the count when rerunning a kept test. A plain test contains the assertion, without any scheduler directive. Every selected test must have enough orders. No matching test, unsupported inputs, JIT, GPU oracle, or an explicit archive request with positive N fail the command. A cached ordinary pass is never reused. An alternative failure includes the executed choice history in the JSON test row. Its ordinary trace cannot serve as a failure archive.

#### Collection release expectations

A plain test may include a `releases` string after its name and any provider fixture. `slime keep` writes this clause when a verified scalar repair creates collections. The generated test checks the result and the completed release history offline. For example, an outer vector created first contains two child vectors. Returning zero still fails this test if the function releases the second child first.

```slime,run
pub fn main() -> u32 {
    let mut rows: Vec<Vec<u32>> = Vec.with_capacity(2usize)
    let mut a: Vec<u32> = Vec.new()
    let mut b: Vec<u32> = Vec.new()
    a.push(11u32)
    b.push(12u32)
    rows.push(a)
    rows.push(b)
    rows.len().to_u32() - 2u32
}

test "order" releases "v1:3:t2,t3,t1" {
    let arg0: u32 = 0u32
    assert main() == arg0
}
```

The format is `v1:<creation count>:<ordered releases>`. Each event is a lower-case `t` for a table or vector or `c` for columns, followed by the creation ordinal. Ordinals start at 1 and share one sequence across kinds. Moving an owner or converting its storage preserves its original identity. Separate events with commas. Counts and ordinals use unsigned decimal with no leading zeroes. A creation need not have been released by the observation boundary. For example, `v1:1:` expects one creation and no releases. Duplicate, zero and out-of-range ordinals fail the test.

A guard enables tracing for one test invocation. The VM and JIT each record their own events. The Wasm compiler's test runner uses its VM. The creation count and every release must match. A malformed guard or incomplete history fails the test. The maximum is 65,536 creations per execution. A guard is incompatible with `forall`. A clock-backed test places `releases` after `replay` and must satisfy both expectations.

For a supported, effect-free VM test that fails after returning, `slime prove` reproduces the recorded release mismatch and requires the same test body and expectation in the candidate. Changing a helper is allowed. A release assertion does not identify an external resource or verify the contents of a collection. See the [executable fixtures](../../bench/v06/replay/README.md#saved-release-expectations).

#### Clock fixtures

`slime run FILE --record-clock --save-run CASE.slimerun` opts a VM recording into clock replay. The source entrypoint must declare only `Clock`. Readings include nanoseconds since the provider was created, Unix milliseconds and elapsed seconds. `sleep_until_ns` registers a deadline and returns a timer ID. It does not block. `poll_ready_timers` consumes due timers and returns their count.

A successful `keep` includes the typed call stream in a plain test. For example, this fixture supplies 0.5 seconds to the first clock call in the root task.

```slime
test "elapsed" uses { Clock } replay "clock-v1|0,delta_secs,,f32:0x3f000000" {
    assert Clock.delta_secs() == 0.5
}
```

Each record after the version contains a decimal task ID, method, typed argument or empty field, and typed outcome. U64 values use unsigned decimal. F32 values use eight hexadecimal digits for the exact bit pattern. Task 0 is the caller. A tasks scope reserves child IDs in spawn order on entry. Cancellation executes under the child ID. IDs are local to an execution.

The archive metadata schema 3 checks the observation stream against the ordered provider log and binary events. Clock method IDs 1 through 5 denote `delta_secs`, `now_ns`, `unix_ms`, `sleep_until_ns` and `poll_ready_timers`. The argument word contains the entire deadline or zero for a nullary method. The value word contains the return bits. Consistency checks do not authenticate the author of a recording.

Replay consumes every call in order without consulting the host. Different methods, arguments, tasks, missing calls and extra calls cause divergence. A missing original, unsupported call, redaction, truncation or inconsistent recording cannot prove a repair. The portable VM can replay child clocks. JIT tests support root-task clocks only. `--sims` cannot reorder a recorded clock sequence. The browser accepts the same fixture through the `clockReplay` option of `proveEdit` with original source and no separate capability list. This checks the supplied inputs without authenticating an archive.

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
