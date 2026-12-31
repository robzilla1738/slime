# cron_field

Bounded 64-bit bitmask cron-field builder, validator, matcher, and next-value scanner for minutes (`0..=59`), hours (`0..=23`), day-of-month (`1..=31`), month (`1..=12`), and weekday (`0..=6`) (`@no_alloc`, zero grants, no `trusted` code).

- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`
- **Grants:** none
- **Maintainer policy:** semantic versioning; zero external dependencies.

```slime
let mut field = CronField.minute()
field.add_step(0u32, 59u32, 15u32)?
assert field.matches(30u32)
```
