# markdown_ast

CommonMark subset parser (headings, paragraphs, bold, italic, code spans, fenced code blocks, unordered lists, `[label](url)` links) and XSS-safe HTML renderer (`@no_alloc`, zero grants, no `trusted`).

- **Capabilities / grants:** none (grant-free, no `trusted`, no `extern "c"`).
- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`

## Security Properties

- Escapes HTML special characters (`&`, `<`, `>`, `"`, `'`) in text and code blocks.
- Sanitizes link URLs, rejecting `javascript:`, `vbscript:`, and `data:` schemes (emitting `#` instead).

## API

- `MdError`, `is_safe_url`, `render_markdown_html`
