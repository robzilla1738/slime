# 11 · Platform host

- Contract: `slime.host`
- Version: **1**
- Encoding: canonical JSON envelope; `schema.json` also has `$defs.result`
- Flow: **handshake** — Side A `request` → Side B host `responses` → Side A `verify`
- Sides: **A** `sides/a.py` (Slime client: request generator + response verifier) · **B** `sides/b.mjs` (native host responder)
- Unblocks: H14, X03, X08; one grant-checked host boundary for desktop, file, net, env and clock providers

## Types

- `Session { id, grants }` with canonical grants:
  - `clock: boolean`
  - `fs: { roots: [{path, readonly}], open_limit: u32 >= 1 }` — roots sorted by `path`, unique; each root path is a non-empty relative path with no `\` or `..` segment and no leading `/` or `\`.
  - `net: { rules: [{host, port: 1..65535, mode: "connect"|"listen"}] }` — rules sorted by `(host, port, mode)`, unique.
  - `env: { names: string[] }` — sorted unique non-empty names.
  - `desktop: { clipboard: boolean }`
- `HostRequest { request_id:u32, op, args }`; `request_id` values are strictly increasing positive integers. Operations and args:
  - `clock.monotonic_ns {}` → `{"value": u64}`
  - `fs.open {path, mode:"read"|"write"}` → `{"handle": u32}`; `path` non-empty
  - `fs.read {handle, max_bytes}` → `{"text", "eof"}`
  - `fs.write {handle, text}` → `{}`
  - `fs.close {handle}` → `{}`
  - `net.tcp_connect {host, port}` → `{"connected": true, "peer": "host:port"}`
  - `process.env {name}` → `{"value": string}`
  - `desktop.clipboard.read {max_bytes}` → `{"text": string}`
  - `desktop.clipboard.write {text}` → `{}`
- `HostResponse { request_id, ok:true, value }` or `{ request_id, ok:false, error:{code, message} }`. Error codes: `permission_denied`, `path_escape`, `not_found`, `invalid_argument`, `limit_exceeded`, `io_error`, `unsupported`.
- Request envelope payload: `{ session, requests: HostRequest[] }`. Response envelope payload: `{ responses: HostResponse[] }`. Both use the same logical envelope (`contract:"slime.host", version:1, encoding:"json"`).

### Side A input

`{session:{id,grants}, calls:[{id,op,args}]}` where call ids are strictly increasing positive integers and ops/args match the table above. Side A validates grants (booleans, non-empty safe root paths, unique roots/rules/env names, port range, `open_limit >= 1`), sorts roots by path, rules by `(host,port,mode)`, env names, and emits requests in call order with `request_id = id`. Bad input fails `E_HOST_INPUT`.

### Host stub behavior

Side B validates the canonical request envelope, session and requests (bad shape/duplicate or non-increasing ids `E_HOST_STRUCTURE`; unknown op `E_HOST_UNKNOWN_OP`). Each request batch starts with this virtual state (no OS calls, no persistence across batches): `monotonic_ns = 1_000_000_000`; files `{"data/config.txt":"hello"}`; no open handles and next handle id 1; env `{"LOG_LEVEL":"info"}`; clipboard `"slime"`.

- **Paths:** escape if path starts with `/` or `\`, contains `\`, or has a `..` segment → `path_escape`. Otherwise matching roots are those where `path == root.path` or `path` starts with `root.path + "/"`; none → `permission_denied`; longest matching root wins.
- `fs.open`: path rules first; if `mode=="write"` and the matching root is read-only → `permission_denied`; if currently open handles >= `open_limit` → `limit_exceeded`; if `mode=="read"` and file missing → `not_found`; if `mode=="write"` create/truncate the file to `""`; allocate `next_handle++` (starting 1) with offset 0 and mode, return `{"handle":id}`.
- `fs.read`: handle must exist and be open (`invalid_argument`); `max_bytes` must be `1..65536` (`limit_exceeded`); read up to `max_bytes` bytes from the handle offset without splitting a UTF-8 character (back off continuation bytes `0x80..0xBF` at the end unless at EOF); return `{"text", "eof"}` where `eof` is `offset >= byte_length` after reading; advance offset; at/after EOF return `{"text":"", "eof":true}`.
- `fs.write`: handle exists, open and opened with `mode=="write"` (`invalid_argument`); insert the UTF-8 bytes of `text` at the handle offset, update offset by added bytes, return `{}`.
- `fs.close`: handle exists and open (`invalid_argument`); remove it, return `{}`.
- `clock.monotonic_ns`: `clock` grant missing → `permission_denied`; return current `{"value": now}`, then add `1_000_000_000` to now.
- `net.tcp_connect`: any grant rule with `mode=="connect"` and exact `host` and `port` → `{"connected":true,"peer":"host:port"}`; else `permission_denied`.
- `process.env`: name not in `env.names` → `permission_denied`; name not in virtual env → `not_found`; else `{"value": string}`.
- `desktop.clipboard.read`: clipboard grant missing → `permission_denied`; if UTF-8 byte length of clipboard > `max_bytes` → `limit_exceeded` with no partial text; else `{"text": clipboard}`.
- `desktop.clipboard.write`: clipboard grant missing → `permission_denied`; set clipboard to `text`, return `{}`.

Every request produces exactly one response in order with the same `request_id`.

### Side A verify rules and result

`--mode verify` input is `{requests: <request envelope>, responses: <response envelope>}`. Both envelopes must have the contract/version/encoding and exact payload keys; response count must equal request count (`E_HOST_RESPONSE_MISMATCH`). For each request/response pair:

- Response `request_id` must match, and shape must be exactly success (`ok,request_id,value`) or failure (`error,ok,request_id` with `error:{code,message}`) (`E_HOST_RESPONSE_MISMATCH`).
- Side A independently computes the expected denial: `fs.open` path escape → `path_escape`; outside roots → `permission_denied`; write on read-only root → `permission_denied`; `fs.read/write/close` denied with `permission_denied` only when `fs.roots` is empty; `clock` denied unless `grants.clock`; `net.tcp_connect` denied unless a matching connect rule; `process.env` denied unless name in `env.names`; clipboard ops denied unless `desktop.clipboard`. If expected denied: `ok:true` fails `E_HOST_DENIED_ACCEPTED`; a different error code fails `E_HOST_RESPONSE_MISMATCH`. If allowed: `ok:true` must have the exact value shape for the op (`clock {value: non-negative int}`, `fs.open {handle: positive int}`, `fs.read {text string,eof bool}`, `fs.write/fs.close/desktop.clipboard.write {}`, `net.tcp_connect {connected:true,peer: non-empty string}`, `process.env {value string}`, `desktop.clipboard.read {text string}`); an error is allowed only with code in `{not_found, invalid_argument, limit_exceeded, io_error, unsupported}` (`E_HOST_RESPONSE_MISMATCH` otherwise).
- Side A result (`schema.json` `$defs.result`): `{verified:true, outcomes:[...]}` in request order, each `{request_id, status:"ok", op, value}` or `{request_id, status:"error", op, code}`.

## Example

A session grants read-only `fs` root `data`, `net` connect to `127.0.0.1:8080`, env `LOG_LEVEL`, clipboard, and clock. Eleven calls exercise each allow/deny path: clock, open `data/config.txt` (handle 1), read (`"hello"`, eof), traversal `data/../secrets.txt` (`path_escape`), ungranted `other/file.txt` (`permission_denied`), allowed TCP connect, allowed env, ungranted env `HOME`, clipboard read, ungranted TCP port `9090`, and clipboard read with `max_bytes:2` (`limit_exceeded`). Side B emits eleven responses; Side A verifies them and returns the outcomes listed in `example.json`.

## Tiny stub

- `sides/a.py --mode request` validates the scenario and emits canonical requests; `--mode verify` validates response pairing, response shapes and grant decisions, returning the outcomes.
- `sides/b.mjs` validates canonical wire, enforces grants and virtual host state, and emits canonical responses. Unknown ops fail `E_HOST_UNKNOWN_OP`; malformed requests fail `E_HOST_STRUCTURE`.

## Negative controls

- Envelope controls on requests (`E_CONTRACT_*`); unknown op → `E_HOST_UNKNOWN_OP`; empty path / repeated request id → `E_HOST_STRUCTURE`.
- Scenario controls from input: unknown op / `open_limit:0` / invalid open mode / duplicate env names → `E_HOST_INPUT`.
- Verify controls: response `request_id` mismatch → `E_HOST_RESPONSE_MISMATCH`; turning a read request into a traversal while keeping `ok:true` → `E_HOST_DENIED_ACCEPTED`; malformed clock value → `E_HOST_RESPONSE_MISMATCH`.
