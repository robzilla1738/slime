# yaml_lite

Safe, bounded, zero-allocation (`@no_alloc`) YAML subset parser and canonical emitter in pure Slime `0.5`.

- **Capabilities / grants:** none (grant-free, no `trusted`, no `extern "c"`).
- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`
- **Maintainer policy:** Pure in-tree library; YAML anchors/aliases/tags are intentionally unsupported to prevent expansion bombs.

## API

- `YamlError`, `YamlKind`, `YamlNode`
- `parse_yaml(src: [u8], mut nodes: [YamlNode], mut pool: [u8]) -> Result<usize, YamlError>`
- `emit_yaml_kv(indent: usize, key: [u8], val: [u8], mut out: [u8]) -> Result<usize, YamlError>`
- `emit_yaml_item(indent: usize, val: [u8], mut out: [u8]) -> Result<usize, YamlError>`
