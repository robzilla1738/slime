# cache

Ordinary Slime caching package (`packages/cache`): bounded LRU + TTL cache, hit/miss/eviction metrics, negative caching, single-flight reservation tokens, tag-based invalidation, RESP2 encoding helpers for Redis backends, and explicit cache consistency semantics.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 1 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`CacheSemantics`, `redis_cache_semantics`, `CacheEntry`, `CacheLookup`, `BoundedCache16`, `new`, `get`, `put`, `invalidate_tag`, `encode_resp_bulk`, `encode_redis_get`

## Usage

```sh
slime check packages/cache --offline
slime verify packages/cache --json
slime test packages/cache --offline --no-record --json
```
