# 5. Capabilities, recording, rewind, and offline proof

Functions in Slime have no ambient access to files, networks, databases, or system clocks. Effects are declared explicitly with `uses { ... }` and satisfied at boundaries with `with { ... } { ... }` or runtime grant flags.

## Deterministic clocks with `with { Clock.Fixed(...) }`

Tests and simulations can bind a fixed frame delta without touching wall-clock time:

```slime,run
fn frame() -> f32 uses { Clock } {
    Clock.delta_secs()
}

test "fixed clock restores outer scope" {
    with { Clock.Fixed(dt: 0.5f32) } {
        assert frame() == 0.5f32
        with { Clock.Fixed(0.25f32) } {
            assert frame() == 0.25f32
        }
        assert frame() == 0.5f32
    }
}
```

Forgetting to declare `uses { Clock }` (or provide a `with` scope) at a public boundary fails with `E0315`:

```slime,compile_fail(E0315)
fn read_dt() -> f32 { Clock.delta_secs() }
pub fn tick() -> f32 { read_dt() }
```

## Record, rewind, and prove a service

Scaffold the shared `service` starter (identical in CLI, browser playground, and VS Code):

```sh
slime new demo_shop --template service
slime check demo_shop --offline
slime test demo_shop --offline --json
slime run demo_shop --record all --record-policy demo_shop/record.toml --record-out retry.slimerun --json
slime rewind retry.slimerun --request A --at commit --step-back 1 --json
slime prove retry.slimerun --candidate demo_shop --expect demo_shop/order.contract --json
```

Recording defaults to **off** so plain `slime run demo_shop` writes zero `.slimerun` files. When you opt in, `record.toml` redacts sensitive fields before writing to disk.

## Browser Rewind & Prove

Open the playground's **Rewind & Prove** tab on the default `slimerun_rewind` example, scrub the slider to step backward to the duplicate stock deduction, click **Apply 1-Line Fix**, and watch `slime prove` verify `FIXED_FOR_CASE` — then click **Export** to download a locked project zip and verify it locally with `slime check . --locked --offline`.

## Exercise

Load the `service` starter, run `slime run demo_shop`, verify no `.slime/runs` directory was created, then intentionally double-charge on retry inside `src/main.slime` and confirm `slime test demo_shop --offline` catches it.
