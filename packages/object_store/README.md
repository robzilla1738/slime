# object_store

Ordinary Slime object storage package (`packages/object_store`): content-addressed SHA-256 keys, path-traversal containment, ETag / `If-Match` / `If-None-Match` optimistic concurrency, multipart upload staging/commit/abort, atomic local `Fs`-backed offline store, and explicit S3-vs-local consistency semantics.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `crypto`
- **Grants / effects:** `Fs`
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 1 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`ObjectStoreSemantics`, `local_fs_semantics`, `s3_compatible_semantics`, `ObjError`, `content_etag`, `validate_object_key`, `check_preconditions`, `put_local_object`, `get_local_object`

## Usage

```sh
slime check packages/object_store --offline
slime verify packages/object_store --json
slime test packages/object_store --offline --no-record --json
```
