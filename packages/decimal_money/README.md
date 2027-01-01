# decimal_money

Overflow-checked fixed-scale base-10 decimal and currency arithmetic with half-even banker's rounding and exact penny-preserving allocation (`@no_alloc`) in pure safe Slime `0.5`.

- **Capabilities / grants:** none (grant-free, no `trusted`, no `extern "c"`).
- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`

## API

- `MoneyError`, `Money` (cents/minor units with explicit `scale` and `currency`)
- `money_add`, `money_sub`, `money_mul_ratio_half_even`, `money_allocate`
- `parse_decimal`, `format_decimal`
