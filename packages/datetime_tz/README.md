# datetime_tz

ISO 8601 / RFC 3339 civil date/time parser, formatter, Gregorian calendar math (Howard Hinnant algorithm), and UTC offset arithmetic (`@no_alloc`) in pure safe Slime `0.5`.

- **Capabilities / grants:** none (grant-free, no `trusted`, no `extern "c"`).
- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`

## API

- `DateError`, `DateTime`
- `is_leap_year`, `days_in_month`, `days_from_civil`, `civil_from_days`, `day_of_week`
- `to_unix_seconds`, `from_unix_seconds`, `parse_rfc3339`, `format_rfc3339`
