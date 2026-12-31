# Slime for Blood users

This guide maps Blood concepts to Slime based on the verified comparator audit in `docs/v0.4-blood-status.md` (pinned against Blood `v0.0.22`).

## Concept mapping

| Concept | Blood (`v0.0.22`) | Slime (`0.5`) |
| --- | --- | --- |
| Copy & SoA layout | `@derive(Copy, std.SoA)` | `@copy` + `columns<T>` (handle-free) or `table<T>` (generational `Id<T>`) |
| Disjoint mutable SoA writes | Pass whole `mut cols: Particle.SoA.View` (separate `mut v.x, mut v.y` rejected as `aliased_call_arguments`) | `step(mut cols.project(pos), mut cols.project(vel))` compiles statically |
| In-place filter + update | Two-cursor loop (`Vec.retain` borrows immutably) | Built-in `cols.retain_mut(\|mut p\| ...)` |
| Effects / capabilities | Algebraic effects / handlers | Statically specialized `uses { ... }` + `with { ... } { ... }` |
| Checked integer overflow | Default checked; `@overflow(wrap)` opt-in | Default checked in debug **and** release; `.wrapping_*` / `.saturating_*` / `.checked_*` methods |
| Zero-alloc enforcement | `@budget(max_heap_allocs: 0)` | Transitive static `@no_alloc` (`E_ALLOC_IN_NO_ALLOC`) |
| Web/mobile/audio bundles | Staticlib + C header (`--emit staticlib --emit-header`) | `--lib --target web`, `web-worklet`, `clap`, `c`, `swift`, `rust`, `windows-x86_64-msvc` |

## Disjoint `columns<T>` writes & `retain_mut`

In Slime, disjoint column projections and mutable retention work directly in one pass:

```slime,run
@copy
struct Body {
    pos: vec2,
    vel: vec2,
    life: f32 where self >= 0.0,
}

@no_alloc
fn step_pos(mut pv: columns<Body, pos>, vv: columns<Body, vel>, dt: f32) {
    for i in 0usize..pv.len() {
        pv.pos[i] = pv.pos[i] + vv.vel[i] * dt
    }
}

@no_alloc
fn damp_vel(mut vv: columns<Body, vel>, factor: f32) {
    for i in 0usize..vv.len() {
        vv.vel[i] = vv.vel[i] * factor
    }
}

test "disjoint SoA columns and retain_mut" {
    let mut bodies = columns.<Body>.with_capacity(4u32)
    bodies.push(Body { pos: vec2(0.0, 0.0), vel: vec2(2.0, 4.0), life: 1.0 })
    bodies.push(Body { pos: vec2(5.0, 5.0), vel: vec2(1.0, 1.0), life: 0.0 })
    step_pos(mut bodies.project(pos), bodies.project(vel), 0.5)
    damp_vel(mut bodies.project(vel), 0.5)
    bodies.retain_mut(|mut b| b.life > 0.0)
    assert bodies.len() == 1usize
    let pv = bodies.project(pos)
    let vv = bodies.project(vel)
    assert pv.pos[0u32].x == 1.0 && vv.vel[0u32].x == 1.0
}
```

## Replace a module with an executable comparison

[The quote service](../../examples/blood_bridge) has a Blood original and a Slime package. The [migration rules](../../tools/blood/rules.json) associate source constructs with Slime constructs and decisions that still require review. Start with the real source, including the package manifest. The inspector reads the files without changing them.

```sh
python3 -B tools/blood/migrate.py inspect examples/blood_bridge/original/main.blood --port examples/blood_bridge/port/src/orders.slime
python3 -B tools/blood/migrate.py inspect examples/blood_bridge/original/package.blood
target/debug/slime test examples/blood_bridge/port --no-record
target/debug/slime run examples/blood_bridge/worker.slime --backend vm
```

`inspect` is a lexical inventory. It tracks comments, literals, nested bodies and effect sets. Each note gives a line number, construct, destination and manual decision. A null destination requires a design decision. `automatic` counts identical function declarations from the visibility marker through the body, after discarding comments and whitespace. `ready` requires matching tokens across both files and zero outstanding notes. Always compile and replay the pair. An unchanged declaration alone proves nothing about the ABI.

| Source decision | Explicit port | Executable check |
| --- | --- | --- |
| Resource lifetime | Consume each `@linear Ticket` with `take self` even on cancellation or rejection. The host owns both disjoint buffers for the call. | Compare released requests, writes and untouched tails. |
| Service effects | Resolve Blood `needs` into `uses` and grant the provider at the caller. The price kernel is pure. The worker requires `Clock`. | A bounded channel has capacity one and a deadline. Parent observes 625 after both tasks join. |
| Error unions | Map `fails E` to `Result<T, E>` with exhaustive matching. Translate error names to stable integers only in the exported report. | Exercise zero quantity, values over 10,000, capacity errors and cancellation precedence. |
| Properties | Turn generated cases into `test` with `forall`. Keep failing examples and their original domain. | The quantity and cancellation property requires one release per admitted ticket. |
| Collections and tasks | Use `Vec<u64>` locally and send only the finished total. Bound children with `tasks(max: 2u32)`. | The worker checks its result after the scope exits. W2 checks stable order and W3 updates particles. |
| Packaging | Replace `package.blood` with an explicit library path and edition in `slime.toml`. | Type-check the package and compile the generated C headers together. |

### Native call contract

Call `quote_batch` with non-overlapping, caller-owned arrays. The first argument is a read-only slice of 32-bit unsigned quantities and the second is writable space for prices in cents. Neither pointer is retained. At most 64 orders are admitted. `cancel_at` is a zero-based cancellation point, with `UINT32_MAX` for no cancellation. The ABI report uses three 32-bit unsigned fields in order, `written`, `released`, `status`. Status 1 rejects an oversized batch and 4 rejects a short output buffer before any admission. Status 2 cancels the indexed request before validation. Status 3 rejects a quantity outside 1 through 10,000. Both stop after releasing that request. Only status 0 commits the complete batch. Read just the written prefix on any return.

For C, use the generated prototypes and separate pointer/length fields. For Go, put the same prototype behind a cgo wrapper, pass only pointer-free scalar buffers, and keep the backing arrays live until return. Neither FFI may retain a borrowed buffer. Do not expose a Go slice header or transfer runtime allocator ownership across the boundary. Go translation and package-scale automation belong to [Z02](../v0.1.0/work/Z02.md).

### Reproduce and reverse the switch

The lock verifies the executable digest and version banner on macOS arm64. On hosts without a recorded executable digest, the tool checks the exact version banner and reports `binary_hash_verified: false`. Verify the official archive separately before using such a host. A version banner alone cannot establish artifact identity.

Use the [pinned build and replay commands](../v0.1.0/evidence/orders/P06/README.md). The comparison builds one paired process per module and links the two real libraries there. It checks the generated layouts and Blood trap record before accepting results. W2, W3 and W4 compare the matched public workloads, including invalid CSV and overflow coordinates. The bounded service also has an independent price and cleanup oracle. Each run leaves the original inputs intact and puts its private database, native objects, headers and JSON results in a new output directory.

Keep the old implementation callable behind the original host request boundary. Compare it with the new implementation only on isolated copies or read-only inputs. Select one writer for live effects. To reverse the migration, stop admission, drain the bounded queue, release outstanding requests, restore the previous library and resume from the last committed request. Never replay an already committed write. A resumable handler or a service without an established module ABI needs an explicit adapter and separate proof before switching.

## Honest tradeoffs

- Blood supports full algebraic effect handlers with resumable continuations; Slime restricts capabilities to statically specialized `uses`/`with` providers so release builds stay small and monomorphized.
- Blood has strong ARM64 scalar array performance (see `docs/v0.4-blood-status.md`); keep comparing matched checked-overflow builds (`--release`) on your own hardware before assuming one wins a given kernel.
- Slime rejects missing `mut` or overlapping borrows during `slime check` before codegen (rather than passing `check` and failing later during lowering).

## Exercise

Write a small `columns<Sample>` pipeline with two disjoint mutable helpers (one updating `pos`, one updating `life`), verify it passes `@no_alloc`, and inspect the generated WebAssembly size with `slime build --lib --target web --release` + `slime size --ledger`.
