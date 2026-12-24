//! Embedded Slime standard library modules (`math`, `color`, `ui`, `audio`, `physics2d`).
#![forbid(unsafe_code)]
#![warn(missing_docs)]

/// A single bundled standard library module source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StdModule {
    /// Module name (e.g. `"math"` for `std/math.slime`).
    pub name: &'static str,
    /// Relative repository path (e.g. `"std/math.slime"`).
    pub path: &'static str,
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

/// All bundled Slime v0.1 standard library modules in canonical order.
pub const ALL_MODULES: &[StdModule] = &[
    StdModule {
        name: "math",
        path: "std/math.slime",
        source: MATH_SLIME,
    },
    StdModule {
        name: "color",
        path: "std/color.slime",
        source: COLOR_SLIME,
    },
    StdModule {
        name: "ui",
        path: "std/ui.slime",
        source: UI_SLIME,
    },
    StdModule {
        name: "audio",
        path: "std/audio.slime",
        source: AUDIO_SLIME,
    },
    StdModule {
        name: "physics2d",
        path: "std/physics2d.slime",
        source: PHYSICS2D_SLIME,
    },
];

/// Looks up a bundled standard library module by name (e.g. `"math"`).
pub fn get_module(name: &str) -> Option<&'static StdModule> {
    ALL_MODULES.iter().find(|m| m.name == name)
}
