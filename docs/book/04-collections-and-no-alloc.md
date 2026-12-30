# 4. Collections, `table<T>`, `columns<T>`, and `@no_alloc`

Slime ships standard owning collections (`Vec<T>`, `Map<K, V>`, `Set<T>`) plus two first-class Struct-of-Arrays (SoA) containers built for games, simulations, and data kernels:

| Container | Handles | Best for |
| --- | --- | --- |
| `columns<T>` | None (dense parallel arrays) | Pure scans, physics steps, GPU storage bindings |
| `table<T>` | Generational `Id<T>` | Entities with stable IDs across removals |

## Disjoint projections on `columns<T>`

`cols.project(field...)` borrows only the named columns so two systems can mutate disjoint fields simultaneously without runtime checks:

```slime,run
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
    life: f32,
}

@no_alloc
fn integrate(mut pv: columns<Particle, pos>, vv: columns<Particle, vel>, dt: f32) {
    for i in 0usize..pv.len() {
        pv.pos[i] = pv.pos[i] + vv.vel[i] * dt
    }
}

test "columns project and retain_mut stay zero-alloc" {
    let mut cols = columns.<Particle>.with_capacity(4u32)
    cols.push(Particle { pos: vec2(1.0, 2.0), vel: vec2(4.0, 6.0), life: 1.0 })
    cols.push(Particle { pos: vec2(0.0, 0.0), vel: vec2(1.0, 1.0), life: 0.0 })
    integrate(mut cols.project(pos), cols.project(vel), 0.5)
    cols.retain_mut(|mut p| p.life > 0.0)
    assert cols.len() == 1usize
    let pv = cols.project(pos)
    assert pv.pos[0u32].x == 3.0 && pv.pos[0u32].y == 5.0
}
```

Overlapping mutable projections are rejected at compile time with `E0404`:

```slime,compile_fail(E0404)
@copy
struct Particle { pos: vec2, vel: vec2, life: f32 }
fn collide(mut a: columns<Particle, pos, vel>, mut b: columns<Particle, vel, life>) {}
pub fn bad() {
    let mut cols = columns.<Particle>.new()
    collide(mut cols.project(pos, vel), mut cols.project(vel, life))
}
```

## Static `@no_alloc` verification

Functions marked `@no_alloc` cannot call anything that allocates on the heap (`E_ALLOC_IN_NO_ALLOC`). Use `try_push`, `try_insert`, `retain_mut`, or pre-allocated fixed arrays `[T; N]`.

```slime,compile_fail(E_ALLOC_IN_NO_ALLOC)
@no_alloc
fn bad_alloc() -> Vec<i32> {
    let mut v: Vec<i32> = Vec.new()
    v.push(1)
    v
}
```

## Exercise

Add a `drag: f32` field to `Particle`, write a `@no_alloc` function taking `mut vv: columns<Particle, vel>` that scales velocity by `0.9`, and test it alongside `integrate`.
