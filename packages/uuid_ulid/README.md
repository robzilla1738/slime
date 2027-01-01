# uuid_ulid

RFC 9562 UUID v4/v7 and Crockford Base32 ULID parser, formatter, validator, and timestamp extractor (`@no_alloc`) in pure safe Slime `0.5`.

- **Capabilities / grants:** none (grant-free, no `trusted`, no `extern "c"`).
- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`

## API

- `IdError`, `IdBytes`
- `uuid_from_v4_entropy`, `uuid_from_v7`, `uuid_version`, `uuid_variant_rfc4122`, `uuid_v7_timestamp_ms`
- `parse_uuid`, `format_uuid`, `compare_id`
- `ulid_from_parts`, `ulid_timestamp_ms`, `parse_ulid`, `format_ulid`
