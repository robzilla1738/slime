# Package registry snapshot server

`server.slime` is a Slime HTTP/1.1 service that imports a signed static registry
tree into Slime's own SQLite tables and serves it over loopback:

- `registry_files(path, body)` stores immutable registry metadata, indexes and checkpoints.
- `log_entries(seq, line)` stores the append-only public log entries.
- `content_blobs(path, body)` stores the content-addressed package files.

Endpoints: `/healthz`, `/registry.json`, `/log/checkpoint.json`,
`/log/entries.jsonl`, `/index/<name>.json`, and `/content/sha256/<digest>/<path>`.

Build and run (the native runtime requires explicit capability grants):

```sh
target/release/slime build apps/package_registry --backend native --release --no-strip -o target/package_registry
SLIME_GRANT_DB="$PWD/registry.sqlite" \
SLIME_GRANT_NET=loopback \
SLIME_GRANT_FS_ROOT="$PWD" SLIME_GRANT_FS_RO=1 \
  target/package_registry/package_registry --db "$PWD/registry.sqlite" --registry registry --port 0
```

The first line printed is the bound loopback port. The registry directory can
be removed after import: restart without `--registry` and the tables keep
serving the signed log, index and content-addressed packages offline.

`smoke.sh` exercises the full cycle against `fixture_registry.tar.gz` (a signed fixture
published with test-only seed keys `[7; 32]` and `[8; 32]`) and verifies byte-identical
serving plus a tables-only restart:

```sh
SLIME=target/debug/slime bash apps/package_registry/smoke.sh
```
