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

## Honest tradeoffs

- Blood supports full algebraic effect handlers with resumable continuations; Slime restricts capabilities to statically specialized `uses`/`with` providers so release builds stay small and monomorphized.
- Blood has strong ARM64 scalar array performance (see `docs/v0.4-blood-status.md`); keep comparing matched checked-overflow builds (`--release`) on your own hardware before assuming one wins a given kernel.
- Slime rejects missing `mut` or overlapping borrows during `slime check` before codegen (rather than passing `check` and failing later during lowering).

## Exercise

Write a small `columns<Sample>` pipeline with two disjoint mutable helpers (one updating `pos`, one updating `life`), verify it passes `@no_alloc`, and inspect the generated WebAssembly size with `slime build --lib --target web --release` + `slime size --ledger`.
