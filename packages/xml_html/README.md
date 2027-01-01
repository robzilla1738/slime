# xml_html

Safe streaming XML/HTML tokenizer and entity decoder (`@no_alloc`, bounded depth) in pure safe Slime `0.5`.

- **Capabilities / grants:** none (grant-free, no `trusted`, no `extern "c"`).
- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`

## API

- `XmlError`, `TokenKind`, `XmlToken`
- `tokenize_xml(src: [u8], mut out_tokens: [XmlToken], max_depth: usize) -> Result<usize, XmlError>`
  - Handles start tags, end tags, self-closing tags, attributes, comments (`<!-- ... -->`), CDATA (`<![CDATA[...]]>`), and enforces `max_depth`.
- `decode_entities(src: [u8], mut out: [u8]) -> Result<usize, XmlError>` (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, `&#dec;`, `&#xhex;`)
