# template_engine

Auto-escaping Mustache-style template renderer (`{{var}}` HTML-escaped, `{{{raw}}}`, and nested `{{#if key}}...{{/if}}` / `{{^if key}}...{{/if}}`) in pure safe Slime `0.5` (`@no_alloc`).

- **Capabilities / grants:** none (grant-free, no `trusted`, no `extern "c"`).
- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`

## API

- `TemplateError`, `escape_html`, `render_template`
