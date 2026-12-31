# web

Ordinary Slime web application stack (`packages/web`): typed routing, context-aware HTML/attr/URL/JS/SSE escaping, streaming chunked HTTP formatting, forms & RFC 7578 multipart uploads, cookies/CSRF/HMAC sessions, Origin/Referer checks, ETag/Cache-Control, and OpenAPI 3.1 schema generation.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `crypto`
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 5 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`HtmlChunk`, `HtmlBuf`, `escape_html_text`, `escape_html_attr`, `escape_js_string`, `escape_inline_json`, `sanitize_url`, `sanitize_redirect`, `sanitize_header_value`, `encode_sse_event`, `format_http_chunk`, `KeyValue`, `WebError`, `RouteMethod`, `RouteParam`, `decode_percent_strict` (+37 more)

## Usage

```sh
slime check packages/web --offline
slime verify packages/web --json
slime test packages/web --offline --no-record --json
```
