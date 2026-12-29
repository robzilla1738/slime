# Contract wire, version and converter rules

This file is the shared rulebook for the twelve interfaces in this directory. It applies to every contract below. Nothing here replaces a contract's own types; it fixes how those types travel and how they change.

## 1. Logical envelope

Every contract message has this logical shape:

```json
{"contract":"slime.<id>","encoding":"json","payload":{},"version":1}
```

- `contract` is the stable string identifier from `contract.json` (`slime.mir`, `slime.effects`, ...).
- `version` is a positive integer. It changes whenever a field's type, meaning, canonical order or wire encoding changes.
- `encoding` is `"json"` for the canonical JSON wire, or `"binary"` for the binary frame used by record format 2 and snapshot format.
- `payload` is the contract's typed document. Unknown payload fields are rejected unless the contract says they are open (none do in v1/v2).

### Canonical JSON wire

A JSON contract transports the envelope itself as **canonical JSON**:

- UTF-8, no byte-order mark, no trailing newline.
- Object keys sorted by Unicode code point; ASCII keys only in v1/v2.
- No whitespace outside strings: separators are `,` and `:`.
- Strings use minimal JSON escaping; non-ASCII text is emitted as UTF-8, not `\u` escapes.
- Numbers in envelopes are integers only. Floating-point constants and bit-exact values in payloads are strings such as `"0x3f800000"` or `"0x80000000"`; JSON floats and `NaN`/`Infinity` are rejected.
- A receiver parses the bytes, re-serialises canonically and rejects any difference with `E_CONTRACT_NONCANONICAL` before looking at payload fields.

### Binary frame

Binary contracts (`05-record-format-2`, `06-snapshot-format`) use one common frame:

| Offset | Size | Field |
| ---: | ---: | --- |
| 0 | 8 | ASCII magic (for example `SLMREC02`) |
| 8 | 2 | `version` as little-endian `u16` |
| 10 | 2 | flags, must be `0` |
| 12 | 4 | payload length in bytes, little-endian `u32` |
| 16 | N | payload |
| 16+N | 8 | FNV-1a 64-bit checksum of bytes `0..16+N`, little-endian `u64` |

Receivers check total length (`24 + payload_len`), magic, version, flags and checksum before decoding the payload. Their logical JSON envelope always uses `"encoding":"binary"`; the contract README specifies the payload encoding.

### Errors

A side that rejects a message exits with status `2` and writes one canonical JSON document to stdout:

```json
{"error":{"code":"E_CONTRACT_VERSION","message":"unsupported contract version 3; expected 2"}}
```

Human-readable messages are not part of the contract; the code is. Universal codes are:

| Code | Meaning |
| --- | --- |
| `E_CONTRACT_NONCANONICAL` | JSON wire is valid JSON but not canonical bytes |
| `E_CONTRACT_MALFORMED` | JSON wire does not parse, or is not an object |
| `E_CONTRACT_ID` | Wrong contract identifier or binary magic |
| `E_CONTRACT_VERSION` | Unsupported version; sender must use a registered converter |
| `E_CONTRACT_ENCODING` | Wrong encoding tag or non-zero binary flags |
| `E_CONTRACT_TRUNCATED` | Binary length does not match the frame |
| `E_CONTRACT_CHECKSUM` | Binary checksum mismatch |
| `E_CONTRACT_PAYLOAD` | Payload fails the contract's own types or invariants |

## 2. Changing a contract

1. Never edit the meaning of an existing version in place. Bump `version` in `contract.json`, the contract's schema constants and its README.
2. Add a converter `convert_vN_to_vN+1` to the contract directory and register it in `contract.json`'s `converters` list as `{"from":N,"to":N+1,"script":"convert_vN_to_vN+1.py"}`.
3. The converter reads old wire bytes on stdin and writes new wire bytes on stdout. It is pure, total and deterministic, validates the old envelope, and never silently drops data. Deleted discriminants are never reused; an event kind or opcode keeps its numeric value forever.
4. Receivers reject any version they do not implement with `E_CONTRACT_VERSION`. They never guess from a newer payload.
5. `join.py` refuses a contract whose declared version is greater than 1 unless every step from 1 to `version` has a registered converter script. It also runs the contract's `conversion` fixture through the converter and then through the receiving side.

## 3. Two independent sides

Every contract has exactly two tiny sides that share no code and run as separate processes:

- **Side A**, `sides/a.py` (Python 3, standard library only): reads the canonical JSON input from stdin and writes wire bytes to stdout. For a handshake contract it also supports `--mode verify` after the host replies.
- **Side B**, `sides/b.mjs` (Node.js, standard library only): reads wire bytes from stdin, validates the envelope and payload, and writes one canonical JSON result to stdout with exit 0, or the error envelope with exit 2.

Each contract's `README.md` and `schema.json` are sufficient without reading the other side's source:

- `schema.json`'s top-level schema validates the logical wire envelope (or the decoded logical envelope for binary contracts), and its `$defs.result` validates Side B's result document where the result is not the envelope itself. `join.py` validates both.
- `README.md` fixes Side A's input object, normalization/sorting rules, the exact Side B result shape, all error codes, and any deterministic text rendering (including whitespace).
- A binary contract's Side B result is the canonical logical envelope validated by the top-level schema; there is no separate `$defs.result`.

No side imports another file in this directory. `join.py` invokes Side A once, passes those exact bytes to Side B once (no retries or normalisation between them), and compares the result with the fixture. For `11-platform-host` the handshake is: A request -> B host responses -> A verify.

To test a freshly written independent side, run:

```sh
python3 docs/v0.1.0/contracts/join.py --only 01-mir-2 --replace-b /path/to/other.mjs
```

`--replace-a` works the same way. A replacement side only needs the contract `README.md`, `schema.json` and the side CLI above; it does not import the original side.
