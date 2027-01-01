# http_head

Zero-copy HTTP/1.1 request-line, status-line, and header scanner returning `[u8]` views.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `uri_path`
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 1 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`parse_request_line`, `parse_status_code`, `parse_header_line`, `parse_strict_content_length`, `request_path`

## Usage

```sh
slime check packages/http_head --offline
slime verify packages/http_head --json
slime test packages/http_head --offline --no-record --json
```
