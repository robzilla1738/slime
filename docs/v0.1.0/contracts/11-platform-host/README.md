# 11 · Platform host

- Contract: `slime.host`
- Version: **1**
- Encoding: canonical JSON envelope
- Flow: **handshake** — Side A `request` → Side B host `responses` → Side A `verify`
- Sides: **A** `sides/a.py` (Slime client: request generator + response verifier) · **B** `sides/b.mjs` (native host responder)
- Unblocks: H14, X03, X08; one grant-checked host boundary for desktop, file, net, env and clock providers

## Types

- `Session { id, grants }` with canonical grants:
  - `clock: boolean`
  - `fs: { roots: [{path, readonly}], open_limit: u32 >= 1 }` (roots sorted by path, unique)
  - `net: { rules: [{host, port: 1..65535, mode: "connect"|"listen"}] }` (rules sorted by `(host, port, mode)`, unique)
  - `env: { names: string[] }` (sorted unique)
  - `desktop: { clipboard: boolean }`
- `HostRequest { request_id:u32, op, args }`; `request_id` values are strictly increasing positive. Operations and args:
  - `clock.monotonic_ns {}` → `{"value": u64}`
  - `fs.open {path, mode:"read"|"write"}` → `{"handle": u32}`; path escape → `path_escape`, outside roots or write on read-only root → `permission_denied`, missing read target → `not_found`
  - `fs.read {handle, max_bytes}` → `{"text", "eof"}` (never splits a UTF-8 character)
  - `fs.write {handle, text}` → `{}`
  - `fs.close {handle}` → `{}`
  - `net.tcp_connect {host, port}` → `{"connected": true, "peer": "host:port"}`
  - `process.env {name}` → `{"value": string}`
  - `desktop.clipboard.read {max_bytes}` → `{"text": string}`; if the complete text exceeds `max_bytes`, error `limit_exceeded` with no partial text
  - `desktop.clipboard.write {text}` → `{}`
- `HostResponse { request_id, ok:true, value }` or `HostResponse { request_id, ok:false, error:{code, message} }`. Error codes: `permission_denied`, `path_escape`, `not_found`, `invalid_argument`, `limit_exceeded`, `io_error`, `unsupported`.
- Request envelope payload: `{ session, requests: HostRequest[] }`. Response envelope payload: `{ responses: HostResponse[] }`. Both use the same logical envelope (`contract:"slime.host", version:1, encoding:"json"`).

Rules:

1. The host starts with no ambient access: every operation checks the session grant before touching virtual state. Denied operations never succeed.
2. Paths are lexical: absolute paths, `\` and any `..` segment fail `path_escape`; otherwise a path must equal a granted root or be underneath `root + "/"` (longest matching root wins).
3. Each request produces exactly one response with the same `request_id` in request order (`E_HOST_RESPONSE_MISMATCH`).
4. Side A independently re-checks every grant decision before accepting a response; a denied request answered with `ok:true` fails `E_HOST_DENIED_ACCEPTED`, and a wrong denial code fails `E_HOST_RESPONSE_MISMATCH`.
5. The tiny host stub starts with virtual file `data/config.txt = "hello"`, env `LOG_LEVEL=info`, clipboard `"slime"` and `monotonic_ns = 1_000_000_000`, advancing by `1_000_000_000` per clock call. Host state is per session; no real OS call is made.

## Example

A session grants read-only `fs` root `data`, `net` connect to `127.0.0.1:8080`, env `LOG_LEVEL`, clipboard, and clock. Eleven calls exercise each allow/deny path: clock, open `data/config.txt` (handle 1), read (`"hello"`, eof), traversal `data/../secrets.txt` (`path_escape`), ungranted `other/file.txt` (`permission_denied`), allowed TCP connect, allowed env, ungranted env `HOME`, clipboard read, ungranted TCP port `9090`, and clipboard read with `max_bytes:2` (`limit_exceeded`).

Side B emits eleven responses; Side A verifies them and returns `{verified:true, outcomes:[...]}` with one outcome per request (`status:"ok"` plus value, or `status:"error"` plus code).

## Tiny stub

- `sides/a.py --mode request` validates the scenario and emits canonical requests; `--mode verify` validates response pairing, response shapes and grant decisions, returning the outcomes.
- `sides/b.mjs` validates canonical wire, enforces grants and virtual host state, and emits canonical responses. Unknown ops fail `E_HOST_UNKNOWN_OP`; malformed requests fail `E_HOST_STRUCTURE`.

## Negative controls

- Envelope controls on requests (`E_CONTRACT_*`); unknown op → `E_HOST_UNKNOWN_OP`; empty path / repeated request id → `E_HOST_STRUCTURE`.
- Scenario controls from input: unknown op / `open_limit:0` / invalid open mode → `E_HOST_INPUT`.
- Verify controls: response `request_id` mismatch → `E_HOST_RESPONSE_MISMATCH`; turning a read request into a traversal while keeping `ok:true` → `E_HOST_DENIED_ACCEPTED`; malformed clock value → `E_HOST_RESPONSE_MISMATCH`.
