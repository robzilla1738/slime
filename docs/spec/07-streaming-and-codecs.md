# Slime Specification — 07 · Streaming and Data Exchange Codecs

Slime separates byte streams, Unicode scalar values, and extended grapheme clusters; keeps borrowing and owned escape explicit; bounds every untrusted decode with explicit size, depth, count, and ratio limits; and reports exact error locations.

This document describes the portable `std/` streaming and codec modules added and extended under work order **L10**.

---

## 1. Stream Contracts

### 1.1 Freestanding streams (`std.stream`, `@no_alloc`)

`std.stream` sits in the `Freestanding` layer with zero OS, filesystem, socket, scheduler, GUI, or heap-allocator dependencies.

- **`StreamIoError`**: `Eof`, `WouldBlock`, `BufferFull`, `InvalidInput`, `LimitExceeded`, `Closed`.
- **`ByteSpan`**: half-open `[start..end]` byte range with `len`, `is_empty`, and zero-copy `borrow(src: [u8]) -> Result<[u8], StreamIoError> from src`.
- **`ByteReader` / `ByteWriter`**: `@no_alloc` traits operating on caller-owned buffers with explicit `flush`.
- **`SliceReader` / `SliceWriter`**: zero-copy cursors over `[u8]` slices. `SliceReader.read_borrowed(src, n)` returns a subslice `from src` with zero copy; `read_exact_span` returns a `ByteSpan`; `read_into` / `read_exact_into` copy into a caller buffer.
- **`RingByteChannel`**: fixed-capacity (max 4096 bytes) bounded byte ring with explicit `WouldBlock` backpressure, `Closed` rejection after close, and EOF (`0` bytes) only after close and full drain.

### 1.2 Capability-gated I/O streams (`std.io_stream`)

`std.io_stream` wraps host capabilities explicitly while staying portable across VM, JIT, and native targets:

- **`VecWriter`**: growable byte sink enforcing `max_bytes` (`IoError.LimitExceeded`).
- **`FileReader` / `FileWriter`**: linear wrappers over rooted `File` handles (`uses { Fs }`). `FileReader.open` opens with `SLIME_FS_OPEN_READ` (`1u32`); `FileWriter.create` opens with `SLIME_FS_OPEN_WRITE | SLIME_FS_OPEN_CREATE | SLIME_FS_OPEN_TRUNCATE` (`14u32`). Both require consuming `close(take self)` via destructuring.
- **`TcpByteStream`**: linear wrapper over `TcpStream` (`uses { Net }`) carrying an explicit monotonic `deadline_ns`, `shutdown_write`, and consuming `close(take self)`.
- **`ChanByteStream`**: bounded chunk channel (`Chan.bounded<Vec<u8>>`) wrapped via `ChanByteStream.new(ch, max_chunk_bytes)` with explicit `max_chunk_bytes` and leftover carry buffering so callers can read arbitrary chunk sizes losslessly. `Chan.bounded` is a built-in primitive without a separate `uses { Chan }` host provider requirement. Callers construct `Chan.bounded` in their own scope because returning a helper-local `Chan` inside a struct currently triggers premature `ChanDrop` in `slime-lower`.

`FileReader.read_bytes` and `TcpByteStream.read_bytes` re-slice `mut dst[0usize..len]` before calling the underlying `File.read` / `TcpStream.read` capability operation so callers passing fixed-size arrays (`[u8; N]`) work uniformly across VM, JIT, and native backends.

---

## 2. Bytes, Scalar Values, and Grapheme Clusters (`std.utf8`)

- **Bytes**: raw `[u8]` octets; no implicit decoding.
- **Unicode scalar values**: validated UTF-8 code points excluding surrogates (`U+D800..=U+DFFF`) and overlong/truncated sequences, controlled by `Utf8Policy`.
- **Extended grapheme clusters**: `GraphemeSegmenter` (`@no_alloc`), `GraphemeSpan`, `GraphemeEvent`, `TextMetrics`, `GcbClass`, `gcb_class`, `count_graphemes_slice`, and `text_metrics_slice`.

`GraphemeSegmenter` implements a compact UAX #29 rule table covering GB1–GB13 (`CR×LF`, control breaks, Hangul `L`/`V`/`T`/`LV`/`LVT`, `Extend`, `SpacingMark`, `Prepend`, `RegionalIndicator` pairs, and `ExtendedPictographic` `ZWJ` emoji sequences) incrementally across arbitrary byte splits, including splits inside multibyte UTF-8 sequences. Note: the compact table is a curated subset rather than generated full Unicode Character Database tables (e.g., GB9c Indic conjunct clusters are not yet included).

---

## 3. Borrowing, Owned Escape, Limits, and Locations

- **Borrowing is explicit**: zero-copy accessors carry `from src` (`ByteSpan.borrow`, `SliceReader.read_borrowed`, `JsonSliceCursor.borrow_str`, `CsvSliceCursor.borrow_field`, `wire_read_bytes_borrowed`, `MsgPackCursor.borrow_slice`, `ProtoCursor.borrow_bytes`, `TarCursor.borrow_data`, `TarCursor.borrow_name`).
- **Owned escape is explicit**: when escaping/unescaping is required (for example, JSON strings containing backslashes or quotes, or RFC 4180 CSV fields containing doubled `""`), borrowed accessors return `None` and callers explicitly call `unescape_csv_field`, `decode_base64_bytes`, or `std.serde` owned decoders.
- **Resource bounds are explicit**: every reader accepts a limits struct (`JsonLimits`, `JsonCodecLimits`, `TomlLimits`, `YamlLimits`, `XmlLimits`, `MsgPackLimits`, `ProtoLimits`, `TarLimits`, `ZipLimits`, `ArrowLimits`, `ParquetLimits`, or `max_output_bytes` / `max_bytes`).
- **Error locations**:
  - Text formats (`std.json`, `std.serde`, `std.csv`, `std.toml`, `std.yaml`, `std.xml`) report `byte_offset`, 1-based `line`, and 1-based `column` (with `path` in `JsonDecodeError` and `record_idx` in `NdjsonEvent.Error`).
  - Binary formats (`std.wire`, `std.msgpack`, `std.protobuf`, `std.tar`, `std.zip`, `std.arrow`, `std.parquet`) report exact byte `offset`.

---

## 4. Supported Formats and Honest Scope

Typed struct encoding/decoding uses `comptime for f in T.fields` across the modules below. A unified `@derive(Codec)` syntax hook is tracked separately under compiler derive work (**L08**), which owns `derive.rs` and `comptime*.rs`.

| Format | Module | Layer / `@no_alloc` | Key APIs | Streaming / Borrow / Limits / Notes |
| :--- | :--- | :--- | :--- | :--- |
| JSON / NDJSON | `std.json` | `TextData` / `@no_alloc` | `JsonParser`, `NdjsonParser`, `JsonSliceCursor`, `fast_validate_json`, `json_locate_offset` | Incremental byte/chunk feed, per-record reset in `NdjsonParser`, `borrow_str` (`None` on escapes), strict RFC 8259 validator rejecting trailing commas (`[1,]`, `{"a":1,}`) and invalid UTF-8/surrogates |
| JSON typed codec | `std.serde` | `Collections` | `try_json_decode`, `try_json_decode_strict`, `try_json_decode_with_limits`, `json_encode_struct`, `encode_base64_str`, `decode_base64_bytes` | `comptime for f in T.fields`, strict/permissive modes, `JsonCodecLimits` (`max_depth` clamped at `64`), lossless Base64 binary body helpers; `split_member` scans nested values per member (O(n^2) worst case on huge flat arrays/objects) |
| CSV (RFC 4180) | `std.csv` | `TextData` / `@no_alloc` | `CsvParser`, `CsvSliceCursor`, `write_csv_field`, `write_csv_record`, `unescape_csv_field`, `csv_locate_offset` | Incremental streaming, zero-copy `borrow_field` (`None` on doubled `""`), tracks record start across fields |
| Wire binary | `std.wire` | `TextData` / `@no_alloc` | `wire_write_*`, `wire_read_bytes_borrowed`, `wire_write_frame`, `WireFrameDecoder`, `wire_encode_struct`, `wire_decode_struct` | Lossless LE integers, bit-exact IEEE 754 `f32`/`f64` (preserves `-0.0`), strict UTF-8 strings, CRC-32 framed streaming decoder resetting per frame |
| Compression | `std.compress` | `Collections` (`crc32_update`/`adler32_update` `@no_alloc`) | `crc32_update`, `adler32_update`, `deflate_decompress_limited`, `zlib_decompress_limited`, `gzip_decompress_limited`, `ZlibStreamDecoder`, `GzipStreamDecoder` | Stored, fixed, and dynamic Huffman DEFLATE decode with `max_output_bytes` bomb cap. `ZlibStreamDecoder` and `GzipStreamDecoder` buffer compressed input up to `max_input_bytes` rather than running a 32 KiB sliding-window coroutine |
| TOML 1.0 | `std.toml` | `Collections` | `parse_toml`, `TomlLimits`, `toml_encode_struct` | Comments, `[table]` / `[[array]]`, basic/literal/multiline strings with `\u`/`\U`, duplicate-key rejection, `line`/`column` errors; `toml_encode_struct` supports flat structs |
| YAML 1.2 (safe subset) | `std.yaml` | `Collections` | `parse_yaml`, `YamlLimits`, `yaml_encode_struct` | Block mappings/sequences, comments, `---`/`...`, quoted/plain scalars; rejects tab indentation and `&`/`*` anchor/alias bombs; `line`/`column` errors |
| XML 1.0 | `std.xml` | `Collections` | `parse_xml`, `XmlLimits`, `xml_encode_struct` | Decl, comments, CDATA, elements, attributes, entity & numeric char refs; rejects `<!DOCTYPE`/`<!ENTITY` DTD bombs, tag mismatches, duplicate attributes; `line`/`column` errors |
| MessagePack | `std.msgpack` | `TextData` / `@no_alloc` | `MsgPackCursor`, `validate_msgpack`, `msgpack_encode_struct`, `msgpack_decode_struct` | Full core spec (`nil`, `bool`, `fixint`/`uint`/`int` 8..64, BE `f32`/`f64`, `str`/`bin`/`ext`, `array`/`map`), strict UTF-8, rejects reserved `0xc1`, borrowed spans |
| Protobuf v3 wire | `std.protobuf` | `TextData` / `@no_alloc` | `ProtoCursor`, `pb_read_varint`, `pb_zigzag_*`, `proto_encode_struct`, `proto_decode_struct` | Varint (rejects >10-byte overflow), zigzag, fixed32/64, length-delimited bytes/UTF-8 strings, rejects field `0` and wire types `3`/`4`/`6`/`7`, borrowed spans |
| POSIX ustar tar | `std.tar` | `TextData` / `@no_alloc` | `TarCursor`, `tar_write_entry`, `tar_write_eof`, `TarLimits` | 512-byte header checksum, octal & GNU base-256 sizes, two-block zero EOF, rejects `..` and leading `/` by default, borrowed name/data spans |
| PKZIP | `std.zip` | `Collections` | `zip_list_entries`, `zip_extract_entry`, `zip_write_stored_single`, `ZipLimits` | Reads LFH/CD/EOCD, extracts STORE (`0`) and DEFLATE (`8`, stored/fixed/dynamic Huffman), CRC-32 check, zip-bomb entry/total/`max_ratio` limits, path-traversal rejection; writer emits STORE |
| Arrow IPC | `std.arrow` | `Collections` | `arrow_read_frame`, `arrow_read_i64_body`, `arrow_write_i64_batch`, `ArrowLimits` | One-way `pyarrow.ipc` read interop (`Schema` + `RecordBatch` + EOS framing, FlatBuffers `Message` vtable reader, 8-byte aligned body). `arrow_write_i64_batch` emits a minimal self-contained `RecordBatch` frame without a preceding `Schema` message; `arrow_read_i64_body` requires `msg_header_type == 3` and covers `i64` |
| Parquet | `std.parquet` | `Collections` | `parquet_read_info`, `parquet_read_i64_col`, `parquet_write_i64_single_col`, `ParquetLimits` | One-way `pyarrow.parquet` read interop (`PAR1` header/footer validation, required Thrift STOP byte, bounded-depth/step Thrift Compact skipper: depth <= 32, collection count <= 65,536, total steps <= 65,536). `parquet_write_i64_single_col` emits a minimal self-contained `FileMetaData` frame (not full `pyarrow.parquet` schema/row-group metadata); typed column helper covers uncompressed single `i64` column |

---

## 5. Quick Example

```slime,run
use std.utf8.{text_metrics_slice}
use std.json.{fast_validate_json}
use std.stream.{SliceReader}

test "bytes, scalars, graphemes, zero-copy slice read, and JSON validation" {
    let text = "e\u{0301}🇺🇸".as_bytes()
    let Ok(m) = text_metrics_slice(text, 0usize, text.len()) else { assert false; return }
    assert m.byte_len == 11usize
    assert m.scalar_len == 4usize
    assert m.grapheme_len == 2usize

    let mut r = SliceReader.of(text)
    let Ok(head) = r.read_borrowed(text, 3usize) else { assert false; return }
    assert head.len() == 3usize

    assert fast_validate_json("{\"ok\":true}".as_bytes(), 8u32).is_ok()
    assert fast_validate_json("[1,]".as_bytes(), 8u32).is_err()
}
```
