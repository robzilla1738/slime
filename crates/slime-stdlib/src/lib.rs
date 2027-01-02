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
use std::sync::OnceLock;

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

/// Backing storage for a standard-library module source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StdSource {
    /// Uncompressed UTF-8 source text.
    Plain(&'static str),
    /// Build-time LZSS-compressed UTF-8 source cached in `SOURCE_CACHE[slot]`.
    Lzss { bytes: &'static [u8], slot: u8 },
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
    source: StdSource,
    /// Byte spans in [`Self::source`] belonging to top-level `test` items
    /// (including attached doc comments, attributes, and `pub`).
    ///
    /// Ranges are sorted, non-overlapping, non-empty, and aligned to UTF-8 char
    /// boundaries. [`Self::source_no_tests`] blanks every byte in each range
    /// except `\n` and `\r` to ASCII spaces.
    pub test_ranges: &'static [(u32, u32)],
}

impl StdModule {
    /// Constructs a module backed by uncompressed static source text.
    pub const fn plain(
        name: &'static str,
        path: &'static str,
        layer: StdLayer,
        edition: slime_syntax::Edition,
        source: &'static str,
        test_ranges: &'static [(u32, u32)],
    ) -> Self {
        Self {
            name,
            path,
            layer,
            edition,
            source: StdSource::Plain(source),
            test_ranges,
        }
    }

    /// Returns the uncompressed byte length without decompressing bundled blobs.
    pub fn raw_len(&self) -> usize {
        match self.source {
            StdSource::Plain(s) => s.len(),
            StdSource::Lzss { bytes, .. } => {
                let hdr: [u8; 4] = bytes[..4].try_into().expect("lzss header");
                u32::from_le_bytes(hdr) as usize
            }
        }
    }

    /// Returns the complete `.slime` source text, decompressing lazily once per module.
    pub fn source(&self) -> &'static str {
        match self.source {
            StdSource::Plain(s) => s,
            StdSource::Lzss { bytes, slot } => SOURCE_CACHE[slot as usize]
                .get_or_init(|| lzss_decompress_str(bytes))
                .as_str(),
        }
    }

    /// Returns [`Self::source`] with every range in [`Self::test_ranges`]
    /// replaced by ASCII spaces while preserving all `\n` and `\r` bytes so
    /// every remaining byte offset, line number, and column number stays exact.
    ///
    /// Borrows [`Self::source`] with no allocation when [`Self::test_ranges`]
    /// is empty.
    pub fn source_no_tests(&self) -> Cow<'static, str> {
        let source = self.source();
        if self.test_ranges.is_empty() {
            return Cow::Borrowed(source);
        }
        let mut out = source.as_bytes().to_vec();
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

fn lzss_decompress_str(src: &[u8]) -> String {
    let hdr: [u8; 4] = src[..4].try_into().expect("valid stdlib lzss header");
    let raw_len = u32::from_le_bytes(hdr) as usize;
    let mut out = Vec::with_capacity(raw_len);
    let mut pos = 4usize;
    while out.len() < raw_len {
        let flag = src[pos];
        pos += 1;
        for bit in 0..8u8 {
            if out.len() >= raw_len {
                break;
            }
            if (flag >> bit) & 1 != 0 {
                out.push(src[pos]);
                pos += 1;
            } else {
                let tok = ((src[pos] as usize) << 8) | (src[pos + 1] as usize);
                pos += 2;
                let dist = (tok >> 4) + 1;
                let code = tok & 0x0F;
                let len = if code == 15 {
                    let ext = src[pos] as usize;
                    pos += 1;
                    18 + ext
                } else {
                    code + 3
                };
                let start = out.len().checked_sub(dist).expect("valid lzss distance");
                for j in 0..len {
                    out.push(out[start + j]);
                }
            }
        }
    }
    String::from_utf8(out).expect("valid utf-8 stdlib source")
}

include!(concat!(env!("OUT_DIR"), "/std_blobs.rs"));

static SOURCE_CACHE: [OnceLock<String>; STD_MODULE_COUNT] =
    [const { OnceLock::new() }; STD_MODULE_COUNT];

include!(concat!(env!("OUT_DIR"), "/test_ranges.rs"));

/// All bundled Slime standard library modules in canonical order.
pub const ALL_MODULES: &[StdModule] = &[
    StdModule {
        name: "math",
        path: "std/math.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: MATH_SLIME_LZSS, slot: 0 },
        test_ranges: MATH_TEST_RANGES,
    },
    StdModule {
        name: "color",
        path: "std/color.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: COLOR_SLIME_LZSS, slot: 1 },
        test_ranges: COLOR_TEST_RANGES,
    },
    StdModule {
        name: "ui",
        path: "std/ui.slime",
        layer: StdLayer::Domain,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: UI_SLIME_LZSS, slot: 2 },
        test_ranges: UI_TEST_RANGES,
    },
    StdModule {
        name: "audio",
        path: "std/audio.slime",
        layer: StdLayer::Domain,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: AUDIO_SLIME_LZSS, slot: 3 },
        test_ranges: AUDIO_TEST_RANGES,
    },
    StdModule {
        name: "physics2d",
        path: "std/physics2d.slime",
        layer: StdLayer::Domain,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: PHYSICS2D_SLIME_LZSS, slot: 4 },
        test_ranges: PHYSICS2D_TEST_RANGES,
    },
    StdModule {
        name: "utf8",
        path: "std/utf8.slime",
        layer: StdLayer::TextData,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: UTF8_SLIME_LZSS, slot: 5 },
        test_ranges: UTF8_TEST_RANGES,
    },
    StdModule {
        name: "io",
        path: "std/io.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: IO_SLIME_LZSS, slot: 6 },
        test_ranges: IO_TEST_RANGES,
    },
    StdModule {
        name: "json",
        path: "std/json.slime",
        layer: StdLayer::TextData,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: JSON_SLIME_LZSS, slot: 7 },
        test_ranges: JSON_TEST_RANGES,
    },
    StdModule {
        name: "csv",
        path: "std/csv.slime",
        layer: StdLayer::TextData,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: CSV_SLIME_LZSS, slot: 8 },
        test_ranges: CSV_TEST_RANGES,
    },
    StdModule {
        name: "collections",
        path: "std/collections.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: COLLECTIONS_SLIME_LZSS, slot: 9 },
        test_ranges: COLLECTIONS_TEST_RANGES,
    },
    StdModule {
        name: "verify",
        path: "std/verify.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: VERIFY_SLIME_LZSS, slot: 10 },
        test_ranges: VERIFY_TEST_RANGES,
    },
    StdModule {
        name: "sim",
        path: "std/sim.slime",
        layer: StdLayer::Simulation,
        edition: Edition::V05,
        source: StdSource::Lzss { bytes: SIM_SLIME_LZSS, slot: 11 },
        test_ranges: SIM_TEST_RANGES,
    },
    StdModule {
        name: "http",
        path: "std/http.slime",
        layer: StdLayer::Network,
        edition: Edition::V05,
        source: StdSource::Lzss { bytes: HTTP_SLIME_LZSS, slot: 12 },
        test_ranges: HTTP_TEST_RANGES,
    },
    StdModule {
        name: "ws",
        path: "std/ws.slime",
        layer: StdLayer::Network,
        edition: Edition::V05,
        source: StdSource::Lzss { bytes: WS_SLIME_LZSS, slot: 13 },
        test_ranges: WS_TEST_RANGES,
    },
    StdModule {
        name: "rpc",
        path: "std/rpc.slime",
        layer: StdLayer::Network,
        edition: Edition::V05,
        source: StdSource::Lzss { bytes: RPC_SLIME_LZSS, slot: 14 },
        test_ranges: RPC_TEST_RANGES,
    },
    StdModule {
        name: "store",
        path: "std/store.slime",
        layer: StdLayer::Storage,
        edition: Edition::V05,
        source: StdSource::Lzss { bytes: STORE_SLIME_LZSS, slot: 15 },
        test_ranges: STORE_TEST_RANGES,
    },
    StdModule {
        name: "sql",
        path: "std/sql.slime",
        layer: StdLayer::Storage,
        edition: Edition::V05,
        source: StdSource::Lzss { bytes: SQL_SLIME_LZSS, slot: 16 },
        test_ranges: SQL_TEST_RANGES,
    },
    StdModule {
        name: "render",
        path: "std/render.slime",
        layer: StdLayer::App,
        edition: Edition::V05,
        source: StdSource::Lzss { bytes: RENDER_SLIME_LZSS, slot: 17 },
        test_ranges: RENDER_TEST_RANGES,
    },
    StdModule {
        name: "assets",
        path: "std/assets.slime",
        layer: StdLayer::App,
        edition: Edition::V05,
        source: StdSource::Lzss { bytes: ASSETS_SLIME_LZSS, slot: 18 },
        test_ranges: ASSETS_TEST_RANGES,
    },
    StdModule {
        name: "wire",
        path: "std/wire.slime",
        layer: StdLayer::TextData,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: WIRE_SLIME_LZSS, slot: 19 },
        test_ranges: WIRE_TEST_RANGES,
    },
    StdModule {
        name: "cli",
        path: "std/cli.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: CLI_SLIME_LZSS, slot: 20 },
        test_ranges: CLI_TEST_RANGES,
    },
    StdModule {
        name: "serde",
        path: "std/serde.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: SERDE_SLIME_LZSS, slot: 21 },
        test_ranges: SERDE_TEST_RANGES,
    },
    StdModule {
        name: "option",
        path: "std/option.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: OPTION_SLIME_LZSS, slot: 22 },
        test_ranges: OPTION_TEST_RANGES,
    },
    StdModule {
        name: "result",
        path: "std/result.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: RESULT_SLIME_LZSS, slot: 23 },
        test_ranges: RESULT_TEST_RANGES,
    },
    StdModule {
        name: "vec",
        path: "std/vec.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: VEC_SLIME_LZSS, slot: 24 },
        test_ranges: VEC_TEST_RANGES,
    },
    StdModule {
        name: "str",
        path: "std/str.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: STR_SLIME_LZSS, slot: 25 },
        test_ranges: STR_TEST_RANGES,
    },
    StdModule {
        name: "iter",
        path: "std/iter.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: ITER_SLIME_LZSS, slot: 26 },
        test_ranges: ITER_TEST_RANGES,
    },
    StdModule {
        name: "map",
        path: "std/map.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: MAP_SLIME_LZSS, slot: 27 },
        test_ranges: MAP_TEST_RANGES,
    },
    StdModule {
        name: "set",
        path: "std/set.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: SET_SLIME_LZSS, slot: 28 },
        test_ranges: SET_TEST_RANGES,
    },
    StdModule {
        name: "rand",
        path: "std/rand.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: RAND_SLIME_LZSS, slot: 29 },
        test_ranges: RAND_TEST_RANGES,
    },
    StdModule {
        name: "a11y",
        path: "std/a11y.slime",
        layer: StdLayer::Domain,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: A11Y_SLIME_LZSS, slot: 30 },
        test_ranges: A11Y_TEST_RANGES,
    },
    StdModule {
        name: "graph",
        path: "std/graph.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: GRAPH_SLIME_LZSS, slot: 31 },
        test_ranges: GRAPH_TEST_RANGES,
    },
    StdModule {
        name: "hash",
        path: "std/hash.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: HASH_SLIME_LZSS, slot: 32 },
        test_ranges: HASH_TEST_RANGES,
    },
    StdModule {
        name: "ordered_map",
        path: "std/ordered_map.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: ORDERED_MAP_SLIME_LZSS, slot: 33 },
        test_ranges: ORDERED_MAP_TEST_RANGES,
    },
    StdModule {
        name: "smallvec",
        path: "std/smallvec.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: SMALLVEC_SLIME_LZSS, slot: 34 },
        test_ranges: SMALLVEC_TEST_RANGES,
    },
    StdModule {
        name: "bitset",
        path: "std/bitset.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: BITSET_SLIME_LZSS, slot: 35 },
        test_ranges: BITSET_TEST_RANGES,
    },
    StdModule {
        name: "slotmap",
        path: "std/slotmap.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: SLOTMAP_SLIME_LZSS, slot: 36 },
        test_ranges: SLOTMAP_TEST_RANGES,
    },
    StdModule {
        name: "ring",
        path: "std/ring.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: RING_SLIME_LZSS, slot: 37 },
        test_ranges: RING_TEST_RANGES,
    },
    StdModule {
        name: "interner",
        path: "std/interner.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: INTERNER_SLIME_LZSS, slot: 38 },
        test_ranges: INTERNER_TEST_RANGES,
    },
    StdModule {
        name: "path",
        path: "std/path.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: PATH_SLIME_LZSS, slot: 39 },
        test_ranges: PATH_TEST_RANGES,
    },
    StdModule {
        name: "time",
        path: "std/time.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: TIME_SLIME_LZSS, slot: 40 },
        test_ranges: TIME_TEST_RANGES,
    },
    StdModule {
        name: "term",
        path: "std/term.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: TERM_SLIME_LZSS, slot: 41 },
        test_ranges: TERM_TEST_RANGES,
    },
    StdModule {
        name: "compress",
        path: "std/compress.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: COMPRESS_SLIME_LZSS, slot: 42 },
        test_ranges: COMPRESS_TEST_RANGES,
    },
    StdModule {
        name: "stream",
        path: "std/stream.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: STREAM_SLIME_LZSS, slot: 43 },
        test_ranges: STREAM_TEST_RANGES,
    },
    StdModule {
        name: "io_stream",
        path: "std/io_stream.slime",
        layer: StdLayer::Network,
        edition: Edition::V05,
        source: StdSource::Lzss { bytes: IO_STREAM_SLIME_LZSS, slot: 44 },
        test_ranges: IO_STREAM_TEST_RANGES,
    },
    StdModule {
        name: "toml",
        path: "std/toml.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: TOML_SLIME_LZSS, slot: 45 },
        test_ranges: TOML_TEST_RANGES,
    },
    StdModule {
        name: "yaml",
        path: "std/yaml.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: YAML_SLIME_LZSS, slot: 46 },
        test_ranges: YAML_TEST_RANGES,
    },
    StdModule {
        name: "xml",
        path: "std/xml.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: XML_SLIME_LZSS, slot: 47 },
        test_ranges: XML_TEST_RANGES,
    },
    StdModule {
        name: "msgpack",
        path: "std/msgpack.slime",
        layer: StdLayer::TextData,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: MSGPACK_SLIME_LZSS, slot: 48 },
        test_ranges: MSGPACK_TEST_RANGES,
    },
    StdModule {
        name: "protobuf",
        path: "std/protobuf.slime",
        layer: StdLayer::TextData,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: PROTOBUF_SLIME_LZSS, slot: 49 },
        test_ranges: PROTOBUF_TEST_RANGES,
    },
    StdModule {
        name: "tar",
        path: "std/tar.slime",
        layer: StdLayer::TextData,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: TAR_SLIME_LZSS, slot: 50 },
        test_ranges: TAR_TEST_RANGES,
    },
    StdModule {
        name: "zip",
        path: "std/zip.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: ZIP_SLIME_LZSS, slot: 51 },
        test_ranges: ZIP_TEST_RANGES,
    },
    StdModule {
        name: "arrow",
        path: "std/arrow.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: ARROW_SLIME_LZSS, slot: 52 },
        test_ranges: ARROW_TEST_RANGES,
    },
    StdModule {
        name: "parquet",
        path: "std/parquet.slime",
        layer: StdLayer::Collections,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: PARQUET_SLIME_LZSS, slot: 53 },
        test_ranges: PARQUET_TEST_RANGES,
    },
    StdModule {
        name: "simd",
        path: "std/simd.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: SIMD_SLIME_LZSS, slot: 54 },
        test_ranges: SIMD_TEST_RANGES,
    },
    StdModule {
        name: "grad",
        path: "std/grad.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: GRAD_SLIME_LZSS, slot: 55 },
        test_ranges: GRAD_TEST_RANGES,
    },
    StdModule {
        name: "forks",
        path: "std/forks.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: FORKS_SLIME_LZSS, slot: 56 },
        test_ranges: FORKS_TEST_RANGES,
    },
    StdModule {
        name: "crypto",
        path: "std/crypto/src/lib.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: StdSource::Lzss { bytes: CRYPTO_SLIME_LZSS, slot: 57 },
        test_ranges: CRYPTO_TEST_RANGES,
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
