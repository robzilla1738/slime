# tar_zip

POSIX ustar `.tar` reader and writer with 512-byte header checksum verification and strict path-traversal rejection (`@no_alloc`, zero grants, no `trusted`).

- **Capabilities / grants:** none (grant-free, no `trusted`, no `extern "c"`).
- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`

## Security Properties

- Verifies every 512-byte ustar header checksum before trusting entry metadata.
- Rejects `..` path segments, leading `/` or `\`, backslashes, and symlinks (`typeflag == '2'`).

## API

- `TarError`, `TarHeader`
- `is_safe_tar_path`, `compute_checksum`, `write_ustar_entry`, `parse_ustar_header`
