//! Embedded Slime standard library modules organized by architectural layer:
//! - Layer 1 (`StdLayer::Freestanding`): `io`, `math`, `color` (`@no_alloc`, zero OS/fs/GUI/scheduler)
//! - Layer 2 (`StdLayer::Collections`): `collections` (fixed-capacity `@no_alloc` + dynamic helpers)
//! - Layer 3 (`StdLayer::TextData`): `utf8`, `json`, `csv` (`@no_alloc`, chunk-safe codecs)
//! - Layer 4 (`StdLayer::Domain`): `ui`, `audio`, `physics2d` (media/GPU domain modules)
#![forbid(unsafe_code)]
#![warn(missing_docs)]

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
    /// Complete `.slime` source text.
    pub source: &'static str,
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

/// All bundled Slime standard library modules in canonical order.
pub const ALL_MODULES: &[StdModule] = &[
    StdModule {
        name: "math",
        path: "std/math.slime",
        layer: StdLayer::Freestanding,
        source: MATH_SLIME,
    },
    StdModule {
        name: "color",
        path: "std/color.slime",
        layer: StdLayer::Freestanding,
        source: COLOR_SLIME,
    },
    StdModule {
        name: "ui",
        path: "std/ui.slime",
        layer: StdLayer::Domain,
        source: UI_SLIME,
    },
    StdModule {
        name: "audio",
        path: "std/audio.slime",
        layer: StdLayer::Domain,
        source: AUDIO_SLIME,
    },
    StdModule {
        name: "physics2d",
        path: "std/physics2d.slime",
        layer: StdLayer::Domain,
        source: PHYSICS2D_SLIME,
    },
    StdModule {
        name: "utf8",
        path: "std/utf8.slime",
        layer: StdLayer::TextData,
        source: UTF8_SLIME,
    },
    StdModule {
        name: "io",
        path: "std/io.slime",
        layer: StdLayer::Freestanding,
        source: IO_SLIME,
    },
    StdModule {
        name: "json",
        path: "std/json.slime",
        layer: StdLayer::TextData,
        source: JSON_SLIME,
    },
    StdModule {
        name: "csv",
        path: "std/csv.slime",
        layer: StdLayer::TextData,
        source: CSV_SLIME,
    },
    StdModule {
        name: "collections",
        path: "std/collections.slime",
        layer: StdLayer::Collections,
        source: COLLECTIONS_SLIME,
    },
    StdModule {
        name: "verify",
        path: "std/verify.slime",
        layer: StdLayer::Collections,
        source: VERIFY_SLIME,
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
