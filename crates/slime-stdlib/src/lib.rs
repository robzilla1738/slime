//! Embedded Slime standard library modules organized by architectural layer:
//! - Layer 1 (`StdLayer::Freestanding`): `io`, `math`, `color` (`@no_alloc`, zero OS/fs/GUI/scheduler)
//! - Layer 2 (`StdLayer::Collections`): `collections` (fixed-capacity `@no_alloc` + dynamic helpers)
//! - Layer 3 (`StdLayer::TextData`): `utf8`, `json`, `csv` (`@no_alloc`, chunk-safe codecs)
//! - Layer 4 (`StdLayer::Domain`): `ui`, `audio`, `physics2d` (media/GPU domain modules)
//! - Layer 5 (`StdLayer::Simulation`): `sim` (deterministic clock, PRNG, tick queue, faults)
//! - Layer 6 (`StdLayer::Network`): `http`, `ws`, `rpc` (HTTP/1.1 linear `Reply`, WS, RPC)
//! - Layer 7 (`StdLayer::Storage`): `store`, `sql` (linear `Tx`, WAL, SQL validation)
//! - Layer 8 (`StdLayer::App`): `render`, `assets` (2D render batching, asset sniffing)
#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::borrow::Cow;

use slime_syntax::Edition;

/// Architectural layer of a bundled standard library module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StdLayer {
    /// Layer 1: freestanding `@no_alloc` byte slices, numerics, math, color.
    Freestanding,
    /// Layer 2: deterministic fixed-capacity and growable collections.
    Collections,
    /// Layer 3: freestanding `@no_alloc` incremental UTF-8, escaping, strict JSON, and CSV codecs.
    TextData,
    /// Layer 4: domain-specific GPU UI, audio DSP, and 2D physics modules.
    Domain,
    /// Layer 5: deterministic simulation clock, PRNG, tick queue, fault schedule, and replay hash.
    Simulation,
    /// Layer 6: HTTP/1.1 (`@linear Reply`), WebSocket RFC 6455, and typed RPC framing modules.
    Network,
    /// Layer 7: storage transactions (`@linear Tx`), WAL/idempotency tracking, and SQL helpers.
    Storage,
    /// Layer 8: 2D render batching and asset magic-byte/bounds validation modules.
    App,
}

/// A single bundled standard library module source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StdModule {
    /// Module name (e.g. `"math"` for `std/math.slime`).
    pub name: &'static str,
    /// Relative repository path (e.g. `"std/math.slime"`).
    pub path: &'static str,
    /// Architectural layer used to verify dependency isolation.
    pub layer: StdLayer,
    /// Language edition carried by this module's own source. This is defined by
    /// the library module, never by an importing package or build option.
    pub edition: slime_syntax::Edition,
    /// Complete `.slime` source text.
    pub source: &'static str,
    /// Byte spans in [`Self::source`] belonging to top-level `test` items
    /// (including attached doc comments, attributes, and `pub`).
    ///
    /// Ranges are sorted, non-overlapping, non-empty, and aligned to UTF-8 char
    /// boundaries. [`Self::source_no_tests`] blanks every byte in each range
    /// except `\n` and `\r` to ASCII spaces.
    pub test_ranges: &'static [(u32, u32)],
}

impl StdModule {
    /// Returns [`Self::source`] with every range in [`Self::test_ranges`]
    /// replaced by ASCII spaces while preserving all `\n` and `\r` bytes so
    /// every remaining byte offset, line number, and column number stays exact.
    ///
    /// Borrows [`Self::source`] with no allocation when [`Self::test_ranges`]
    /// is empty.
    pub fn source_no_tests(&self) -> Cow<'static, str> {
        if self.test_ranges.is_empty() {
            return Cow::Borrowed(self.source);
        }
        let mut out = self.source.as_bytes().to_vec();
        for &(start, end) in self.test_ranges {
            for byte in &mut out[start as usize..end as usize] {
                if *byte != b'\n' && *byte != b'\r' {
                    *byte = b' ';
                }
            }
        }
        Cow::Owned(String::from_utf8(out).expect("blanking test ranges preserves UTF-8"))
    }
}

/// Core pure `@no_alloc` / GPU-compatible math helpers and deterministic PRNG.
pub const MATH_SLIME: &str = include_str!("../../../std/math.slime");
/// Pure `@no_alloc` / GPU-compatible color utilities (RGBA, HSVA, sRGB/linear, palettes).
pub const COLOR_SLIME: &str = include_str!("../../../std/color.slime");
/// Lean immediate-mode GPU UI layout engine emitting flat `table<UiQuad>` instances.
pub const UI_SLIME: &str = include_str!("../../../std/ui.slime");
/// Real-time `@no_alloc` DSP audio building blocks.
pub const AUDIO_SLIME: &str = include_str!("../../../std/audio.slime");
/// Deterministic `@no_alloc` 2D physics helpers over SoA `table<Body2D>`.
pub const PHYSICS2D_SLIME: &str = include_str!("../../../std/physics2d.slime");
/// Incremental chunk-safe `@no_alloc` UTF-8 codec, iterators, and JSON/ASCII escaping.
pub const UTF8_SLIME: &str = include_str!("../../../std/utf8.slime");
/// Layer 1 freestanding byte slices, cursors, comparisons, checked conversions, and numeric parse/fmt.
pub const IO_SLIME: &str = include_str!("../../../std/io.slime");
/// Strict RFC 8259 `@no_alloc` streaming & slice JSON parser with nesting/size/duplicate-key controls.
pub const JSON_SLIME: &str = include_str!("../../../std/json.slime");
/// Documented strict RFC-4180 `@no_alloc` streaming & slice CSV parser (`slime-csv/1`).
pub const CSV_SLIME: &str = include_str!("../../../std/csv.slime");
/// Deterministic `@no_alloc` `RingQueue16`, `MinHeap16`, and stable sorting helpers.
pub const COLLECTIONS_SLIME: &str = include_str!("../../../std/collections.slime");
/// Bounded VM-executed finite-state model checker (`explore`, `invariant`, `linearizable`).
pub const VERIFY_SLIME: &str = include_str!("../../../std/verify.slime");
/// Deterministic simulation clock, xorshift64 seed, tick queue, fault schedule, and replay hash.
pub const SIM_SLIME: &str = include_str!("../../../std/sim.slime");
/// HTTP/1.1 status/method/header validators and `@linear struct Reply` with explicit `on_cancel`.
pub const HTTP_SLIME: &str = include_str!("../../../std/http.slime");
/// RFC 6455 WebSocket opcode, close-code, frame-header validator, and XOR masking helpers.
pub const WS_SLIME: &str = include_str!("../../../std/ws.slime");
/// Typed `SRPC` request/response header framing, correlation ID matching, and status codes.
pub const RPC_SLIME: &str = include_str!("../../../std/rpc.slime");
/// Linear storage transaction `@linear struct Tx`, WAL sequence tracker, and idempotency ledger.
pub const STORE_SLIME: &str = include_str!("../../../std/store.slime");
/// SQL identifier validation, positional parameter binding, row cursor, and migration helpers.
pub const SQL_SLIME: &str = include_str!("../../../std/sql.slime");
/// 2D rect, SDF, camera, viewport, sprite draw commands, and texture-sorting batch helper.
pub const RENDER_SLIME: &str = include_str!("../../../std/render.slime");
/// Asset magic-byte sniffer (PNG, WAV, GLB/GLTF, TTF) and bounds-checked validators.
pub const ASSETS_SLIME: &str = include_str!("../../../std/assets.slime");
/// Layer 3 `@no_alloc` compact binary wire codec built on `comptime for f in T.fields`.
pub const WIRE_SLIME: &str = include_str!("../../../std/wire.slime");
/// Layer 2 typed CLI flag parser built on `comptime for f in T.fields`.
pub const CLI_SLIME: &str = include_str!("../../../std/cli.slime");
/// Layer 2 generic JSON codec, structural `Eq`/`Hash`, and SQL row scanner built on `T.fields`.
pub const SERDE_SLIME: &str = include_str!("../../../std/serde.slime");
/// Layer 1 built-in inherent combinator methods for `Option<T>`.
pub const OPTION_SLIME: &str = include_str!("../../../std/option.slime");
/// Layer 1 built-in inherent combinator methods for `Result<T, E>`.
pub const RESULT_SLIME: &str = include_str!("../../../std/result.slime");
/// Layer 2 built-in inherent methods for `Vec<T>`.
pub const VEC_SLIME: &str = include_str!("../../../std/vec.slime");
/// Layer 3 built-in inherent methods for `String` and `str`.
pub const STR_SLIME: &str = include_str!("../../../std/str.slime");
/// Layer 1 reusable `@no_alloc` state-machine iterators (`RangeIter`, `RepeatIter`).
pub const ITER_SLIME: &str = include_str!("../../../std/iter.slime");
/// Layer 1 built-in inherent methods for `Map<K, V>`.
pub const MAP_SLIME: &str = include_str!("../../../std/map.slime");
/// Layer 2 built-in inherent methods for `Set<K>`.
pub const SET_SLIME: &str = include_str!("../../../std/set.slime");
/// Layer 1 deterministic `@no_alloc` xorshift32 PRNG (`Rng`).
pub const RAND_SLIME: &str = include_str!("../../../std/rand.slime");
/// Layer 4 accessibility tree validation and programmatic name-based queries (`app.find("Save").click()`).
pub const A11Y_SLIME: &str = include_str!("../../../std/a11y.slime");
/// Layer 2 checked generational graph built on `table<T>`, `Id<T>`, `Map<Id<T>, V>`, and `Set<Id<T>>`.
pub const GRAPH_SLIME: &str = include_str!("../../../std/graph.slime");
/// Layer 1 freestanding `@no_alloc` keyed SipHash-2-4 deterministic hash.
pub const HASH_SLIME: &str = include_str!("../../../std/hash.slime");
/// Layer 2 key-sorted balanced AA-tree `OrderedMap<K, V>`.
pub const ORDERED_MAP_SLIME: &str = include_str!("../../../std/ordered_map.slime");
/// Layer 2 inline-8 small vector `SmallVec8<T>` spilling to `Vec<T>`.
pub const SMALLVEC_SLIME: &str = include_str!("../../../std/smallvec.slime");
/// Layer 2 compact word-packed `BitSet`.
pub const BITSET_SLIME: &str = include_str!("../../../std/bitset.slime");
/// Layer 2 generational `SlotMap<T>` with ABA-safe `SlotKey`.
pub const SLOTMAP_SLIME: &str = include_str!("../../../std/slotmap.slime");
/// Layer 2 runtime-capacity fixed circular buffer `Ring<T>`.
pub const RING_SLIME: &str = include_str!("../../../std/ring.slime");
/// Layer 2 deterministic SipHash-backed string `Interner` and `Symbol`.
pub const INTERNER_SLIME: &str = include_str!("../../../std/interner.slime");
/// Layer 2 portable and OS-flavor path operations including non-Unicode `OsPath`.
pub const PATH_SLIME: &str = include_str!("../../../std/path.slime");
/// Layer 1 freestanding `@no_alloc` civil calendar, RFC 3339, offsets, and monotonic time.
pub const TIME_SLIME: &str = include_str!("../../../std/time.slime");
/// Layer 2 terminal ANSI colors, `NO_COLOR` detection, stripping, and CSI key decoder.
pub const TERM_SLIME: &str = include_str!("../../../std/term.slime");
/// Layer 2 pure-Slime CRC-32, Adler-32, DEFLATE, zlib, and gzip codec.
pub const COMPRESS_SLIME: &str = include_str!("../../../std/compress.slime");
/// Layer 1 freestanding `@no_alloc` byte stream readers, writers, and bounded ring channel.
pub const STREAM_SLIME: &str = include_str!("../../../std/stream.slime");
/// Layer 6 capability-gated readers/writers over `File`, `TcpStream`, and bounded `Chan`.
pub const IO_STREAM_SLIME: &str = include_str!("../../../std/io_stream.slime");
/// Layer 2 streaming TOML 1.0 parser, writer, and `T.fields` codec.
pub const TOML_SLIME: &str = include_str!("../../../std/toml.slime");
/// Layer 2 streaming safe-subset YAML 1.2 parser, writer, and `T.fields` codec.
pub const YAML_SLIME: &str = include_str!("../../../std/yaml.slime");
/// Layer 2 streaming XML 1.0 parser, writer, and `T.fields` codec.
pub const XML_SLIME: &str = include_str!("../../../std/xml.slime");
/// Layer 3 `@no_alloc` streaming MessagePack binary codec.
pub const MSGPACK_SLIME: &str = include_str!("../../../std/msgpack.slime");
/// Layer 3 `@no_alloc` streaming Protobuf v3 wire-format codec.
pub const PROTOBUF_SLIME: &str = include_str!("../../../std/protobuf.slime");
/// Layer 3 `@no_alloc` streaming POSIX ustar tar reader and writer.
pub const TAR_SLIME: &str = include_str!("../../../std/tar.slime");
/// Layer 2 PKZIP archive reader and writer (STORE + DEFLATE, zip-bomb limits).
pub const ZIP_SLIME: &str = include_str!("../../../std/zip.slime");
/// Layer 2 streaming Apache Arrow IPC framing reader and writer.
pub const ARROW_SLIME: &str = include_str!("../../../std/arrow.slime");
/// Layer 2 streaming Apache Parquet binary reader and writer.
pub const PARQUET_SLIME: &str = include_str!("../../../std/parquet.slime");
/// Layer 1 freestanding `@no_alloc` arbitrary-lane-count SIMD vectors, masks, and shuffles.
pub const SIMD_SLIME: &str = include_str!("../../../std/simd.slime");

include!(concat!(env!("OUT_DIR"), "/test_ranges.rs"));

/// All bundled Slime standard library modules in canonical order.
pub const ALL_MODULES: &[StdModule] = &[
    StdModule {
        name: "math",
        path: "std/math.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: MATH_SLIME,
        test_ranges: MATH_TEST_RANGES,
    },
    StdModule {
        name: "color",
        path: "std/color.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: COLOR_SLIME,
        test_ranges: COLOR_TEST_RANGES,
    },
    StdModule {
        name: "ui",
        path: "std/ui.slime",
        layer: StdLayer::Domain,
        edition: Edition::V04,
        source: UI_SLIME,
        test_ranges: UI_TEST_RANGES,
    },
    StdModule {
        name: "audio",
        path: "std/audio.slime",
        layer: StdLayer::Domain,
        edition: Edition::V04,
        source: AUDIO_SLIME,
        test_ranges: AUDIO_TEST_RANGES,
    },
    StdModule {
        name: "physics2d",
        path: "std/physics2d.slime",
        layer: StdLayer::Domain,
        edition: Edition::V04,
        source: PHYSICS2D_SLIME,
        test_ranges: PHYSICS2D_TEST_RANGES,
    },
    StdModule {
        name: "utf8",
        path: "std/utf8.slime",
        layer: StdLayer::TextData,
        edition: Edition::V04,
        source: UTF8_SLIME,
        test_ranges: UTF8_TEST_RANGES,
    },
    StdModule {
        name: "io",
        path: "std/io.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: IO_SLIME,
        test_ranges: IO_TEST_RANGES,
    },
    StdModule {
        name: "json",
        path: "std/json.slime",
        layer: StdLayer::TextData,
        edition: Edition::V04,
        source: JSON_SLIME,
        test_ranges: JSON_TEST_RANGES,
    },
    StdModule {
        name: "csv",
        path: "std/csv.slime",
        layer: StdLayer::TextData,
        edition: Edition::V04,
        source: CSV_SLIME,
        test_ranges: CSV_TEST_RANGES,
    },
    StdModule {
        name: "collections",
        path: "std/collections.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: COLLECTIONS_SLIME,
        test_ranges: COLLECTIONS_TEST_RANGES,
    },
    StdModule {
        name: "verify",
        path: "std/verify.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: VERIFY_SLIME,
        test_ranges: VERIFY_TEST_RANGES,
    },
    StdModule {
        name: "sim",
        path: "std/sim.slime",
        layer: StdLayer::Simulation,
        edition: Edition::V05,
        source: SIM_SLIME,
        test_ranges: SIM_TEST_RANGES,
    },
    StdModule {
        name: "http",
        path: "std/http.slime",
        layer: StdLayer::Network,
        edition: Edition::V05,
        source: HTTP_SLIME,
        test_ranges: HTTP_TEST_RANGES,
    },
    StdModule {
        name: "ws",
        path: "std/ws.slime",
        layer: StdLayer::Network,
        edition: Edition::V05,
        source: WS_SLIME,
        test_ranges: WS_TEST_RANGES,
    },
    StdModule {
        name: "rpc",
        path: "std/rpc.slime",
        layer: StdLayer::Network,
        edition: Edition::V05,
        source: RPC_SLIME,
        test_ranges: RPC_TEST_RANGES,
    },
    StdModule {
        name: "store",
        path: "std/store.slime",
        layer: StdLayer::Storage,
        edition: Edition::V05,
        source: STORE_SLIME,
        test_ranges: STORE_TEST_RANGES,
    },
    StdModule {
        name: "sql",
        path: "std/sql.slime",
        layer: StdLayer::Storage,
        edition: Edition::V05,
        source: SQL_SLIME,
        test_ranges: SQL_TEST_RANGES,
    },
    StdModule {
        name: "render",
        path: "std/render.slime",
        layer: StdLayer::App,
        edition: Edition::V05,
        source: RENDER_SLIME,
        test_ranges: RENDER_TEST_RANGES,
    },
    StdModule {
        name: "assets",
        path: "std/assets.slime",
        layer: StdLayer::App,
        edition: Edition::V05,
        source: ASSETS_SLIME,
        test_ranges: ASSETS_TEST_RANGES,
    },
    StdModule {
        name: "wire",
        path: "std/wire.slime",
        layer: StdLayer::TextData,
        edition: Edition::V04,
        source: WIRE_SLIME,
        test_ranges: WIRE_TEST_RANGES,
    },
    StdModule {
        name: "cli",
        path: "std/cli.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: CLI_SLIME,
        test_ranges: CLI_TEST_RANGES,
    },
    StdModule {
        name: "serde",
        path: "std/serde.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: SERDE_SLIME,
        test_ranges: SERDE_TEST_RANGES,
    },
    StdModule {
        name: "option",
        path: "std/option.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: OPTION_SLIME,
        test_ranges: OPTION_TEST_RANGES,
    },
    StdModule {
        name: "result",
        path: "std/result.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: RESULT_SLIME,
        test_ranges: RESULT_TEST_RANGES,
    },
    StdModule {
        name: "vec",
        path: "std/vec.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: VEC_SLIME,
        test_ranges: VEC_TEST_RANGES,
    },
    StdModule {
        name: "str",
        path: "std/str.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: STR_SLIME,
        test_ranges: STR_TEST_RANGES,
    },
    StdModule {
        name: "iter",
        path: "std/iter.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: ITER_SLIME,
        test_ranges: ITER_TEST_RANGES,
    },
    StdModule {
        name: "map",
        path: "std/map.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: MAP_SLIME,
        test_ranges: MAP_TEST_RANGES,
    },
    StdModule {
        name: "set",
        path: "std/set.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: SET_SLIME,
        test_ranges: SET_TEST_RANGES,
    },
    StdModule {
        name: "rand",
        path: "std/rand.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: RAND_SLIME,
        test_ranges: RAND_TEST_RANGES,
    },
    StdModule {
        name: "a11y",
        path: "std/a11y.slime",
        layer: StdLayer::Domain,
        edition: Edition::V04,
        source: A11Y_SLIME,
        test_ranges: A11Y_TEST_RANGES,
    },
    StdModule {
        name: "graph",
        path: "std/graph.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: GRAPH_SLIME,
        test_ranges: GRAPH_TEST_RANGES,
    },
    StdModule {
        name: "hash",
        path: "std/hash.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: HASH_SLIME,
        test_ranges: HASH_TEST_RANGES,
    },
    StdModule {
        name: "ordered_map",
        path: "std/ordered_map.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: ORDERED_MAP_SLIME,
        test_ranges: ORDERED_MAP_TEST_RANGES,
    },
    StdModule {
        name: "smallvec",
        path: "std/smallvec.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: SMALLVEC_SLIME,
        test_ranges: SMALLVEC_TEST_RANGES,
    },
    StdModule {
        name: "bitset",
        path: "std/bitset.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: BITSET_SLIME,
        test_ranges: BITSET_TEST_RANGES,
    },
    StdModule {
        name: "slotmap",
        path: "std/slotmap.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: SLOTMAP_SLIME,
        test_ranges: SLOTMAP_TEST_RANGES,
    },
    StdModule {
        name: "ring",
        path: "std/ring.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: RING_SLIME,
        test_ranges: RING_TEST_RANGES,
    },
    StdModule {
        name: "interner",
        path: "std/interner.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: INTERNER_SLIME,
        test_ranges: INTERNER_TEST_RANGES,
    },
    StdModule {
        name: "path",
        path: "std/path.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: PATH_SLIME,
        test_ranges: PATH_TEST_RANGES,
    },
    StdModule {
        name: "time",
        path: "std/time.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: TIME_SLIME,
        test_ranges: TIME_TEST_RANGES,
    },
    StdModule {
        name: "term",
        path: "std/term.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: TERM_SLIME,
        test_ranges: TERM_TEST_RANGES,
    },
    StdModule {
        name: "compress",
        path: "std/compress.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: COMPRESS_SLIME,
        test_ranges: COMPRESS_TEST_RANGES,
    },
    StdModule {
        name: "stream",
        path: "std/stream.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: STREAM_SLIME,
        test_ranges: STREAM_TEST_RANGES,
    },
    StdModule {
        name: "io_stream",
        path: "std/io_stream.slime",
        layer: StdLayer::Network,
        edition: Edition::V05,
        source: IO_STREAM_SLIME,
        test_ranges: IO_STREAM_TEST_RANGES,
    },
    StdModule {
        name: "toml",
        path: "std/toml.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: TOML_SLIME,
        test_ranges: TOML_TEST_RANGES,
    },
    StdModule {
        name: "yaml",
        path: "std/yaml.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: YAML_SLIME,
        test_ranges: YAML_TEST_RANGES,
    },
    StdModule {
        name: "xml",
        path: "std/xml.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: XML_SLIME,
        test_ranges: XML_TEST_RANGES,
    },
    StdModule {
        name: "msgpack",
        path: "std/msgpack.slime",
        layer: StdLayer::TextData,
        edition: Edition::V04,
        source: MSGPACK_SLIME,
        test_ranges: MSGPACK_TEST_RANGES,
    },
    StdModule {
        name: "protobuf",
        path: "std/protobuf.slime",
        layer: StdLayer::TextData,
        edition: Edition::V04,
        source: PROTOBUF_SLIME,
        test_ranges: PROTOBUF_TEST_RANGES,
    },
    StdModule {
        name: "tar",
        path: "std/tar.slime",
        layer: StdLayer::TextData,
        edition: Edition::V04,
        source: TAR_SLIME,
        test_ranges: TAR_TEST_RANGES,
    },
    StdModule {
        name: "zip",
        path: "std/zip.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: ZIP_SLIME,
        test_ranges: ZIP_TEST_RANGES,
    },
    StdModule {
        name: "arrow",
        path: "std/arrow.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: ARROW_SLIME,
        test_ranges: ARROW_TEST_RANGES,
    },
    StdModule {
        name: "parquet",
        path: "std/parquet.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: PARQUET_SLIME,
        test_ranges: PARQUET_TEST_RANGES,
    },
    StdModule {
        name: "simd",
        path: "std/simd.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: SIMD_SLIME,
        test_ranges: SIMD_TEST_RANGES,
    },
];

/// Looks up a bundled standard library module by name (e.g. `"math"`).
pub fn get_module(name: &str) -> Option<&'static StdModule> {
    ALL_MODULES.iter().find(|m| m.name == name)
}

/// Returns an iterator over all bundled standard library modules in a given [`StdLayer`].
pub fn modules_in_layer(layer: StdLayer) -> impl Iterator<Item = &'static StdModule> {
    ALL_MODULES.iter().filter(move |m| m.layer == layer)
}
