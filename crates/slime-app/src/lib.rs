//! Cross-OS app shell, `std.render` 2D/SDF/text/3D pass builder, `std.assets`
//! pure-Rust decoders, mobile cartridge templates, and `< 100 ms` state-preserving
//! hot-reload coordinator (`T21` Phase A).
#![forbid(unsafe_code)]
#![allow(missing_docs)]

pub mod assets;
pub mod hot_reload;
pub mod mobile;
pub mod render;
pub mod shell;

use std::fmt;

/// Typed error returned by `slime-app` decoders, templates, and hot reload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppError {
    pub context: &'static str,
    pub message: String,
}

impl AppError {
    pub fn new(context: &'static str, message: impl Into<String>) -> Self {
        Self {
            context,
            message: message.into(),
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.context, self.message)
    }
}

impl std::error::Error for AppError {}

pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    h
}

pub use assets::{
    decode_bmp, decode_obj, decode_png, decode_tga, decode_wav, DecodedImage, EmbeddedAsset,
    EmbeddedAssetTable, ObjMesh, StreamingAssetLoader, WavAudio,
};
pub use hot_reload::{
    migrate_snapshot, AppSnapshot, FieldSpec, FieldType, HotReloadCoordinator, ReloadOutcome,
    ShaderPipelineState, StateSchema, StateValue,
};
pub use mobile::{generate_android_template, generate_ios_template, MobileCartridgeConfig};
pub use render::{
    Aabb, Camera3D, DirectionalLight, FontAtlas, Frustum, GlyphQuad, MainPbrPassDesc, Mat4,
    MeshDrawItem, PointLight, Render2DBatch, Scene3DBuilder, Scene3DFrame, SdfInstance,
    SdfShapeKind, ShadowPassDesc, SpriteVertex, TextAlign, ToneMapMode, ToneMapPassDesc, Vec2,
    Vec3, Vec4,
};
pub use shell::{
    decode_session_events, encode_session_events, AppShell, AppShellEvent, AudioConfig, AudioRing,
    Clipboard, CursorStyle, DialogFilter, FileDialog, FrameClock, InputEvent, KeyCode, Modifiers,
    MouseButton, SessionLog, TouchPhase, WindowConfig, WindowState,
};
