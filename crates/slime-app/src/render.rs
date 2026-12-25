//! `std.render` reusable 2D sprite/SDF batcher, embedded SDF font atlas & text
//! layouter, and 3D scene pass builder (cameras, lights, frustum culling, shadow
//! pass, sorted PBR draws, tone-map descriptor) (`T21`).

use std::mem::{align_of, size_of};
use std::ops::{Mul, Sub};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    pub fn dot(self, o: Self) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    pub fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }

    pub fn normalize(self) -> Self {
        let len = self.dot(self).sqrt();
        if len > 1e-12 {
            Self::new(self.x / len, self.y / len, self.z / len)
        } else {
            Self::new(0.0, 0.0, 0.0)
        }
    }
}

impl Sub for Vec3 {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y, self.z - rhs.z)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Vec4 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

/// Column-major 4×4 matrix matching WGSL / MSL / HLSL / GLSL `mat4x4<f32>`.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct Mat4 {
    pub cols: [[f32; 4]; 4],
}

impl Mul for Mat4 {
    type Output = Self;
    fn mul(self, rhs: Self) -> Self {
        let mut out = [[0.0f32; 4]; 4];
        for c in 0..4 {
            for r in 0..4 {
                out[c][r] = self.cols[0][r] * rhs.cols[c][0]
                    + self.cols[1][r] * rhs.cols[c][1]
                    + self.cols[2][r] * rhs.cols[c][2]
                    + self.cols[3][r] * rhs.cols[c][3];
            }
        }
        Self { cols: out }
    }
}

impl Mat4 {
    pub const IDENTITY: Self = Self {
        cols: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };

    pub fn perspective_rh_zo(fov_y_rad: f32, aspect: f32, near: f32, far: f32) -> Self {
        let f = 1.0 / (fov_y_rad * 0.5).tan();
        let inv = 1.0 / (near - far);
        Self {
            cols: [
                [f / aspect.max(1e-6), 0.0, 0.0, 0.0],
                [0.0, f, 0.0, 0.0],
                [0.0, 0.0, far * inv, -1.0],
                [0.0, 0.0, far * near * inv, 0.0],
            ],
        }
    }

    pub fn orthographic_rh_zo(left: f32, right: f32, bottom: f32, top: f32, near: f32, far: f32) -> Self {
        let rl = (right - left).max(1e-6);
        let tb = (top - bottom).max(1e-6);
        let fn_ = (far - near).max(1e-6);
        Self {
            cols: [
                [2.0 / rl, 0.0, 0.0, 0.0],
                [0.0, 2.0 / tb, 0.0, 0.0],
                [0.0, 0.0, -1.0 / fn_, 0.0],
                [-(right + left) / rl, -(top + bottom) / tb, -near / fn_, 1.0],
            ],
        }
    }

    pub fn look_at_rh(eye: Vec3, target: Vec3, up: Vec3) -> Self {
        let f = (target - eye).normalize();
        let s = f.cross(up).normalize();
        let u = s.cross(f);
        Self {
            cols: [
                [s.x, u.x, -f.x, 0.0],
                [s.y, u.y, -f.y, 0.0],
                [s.z, u.z, -f.z, 0.0],
                [-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0],
            ],
        }
    }

    pub fn to_le_bytes(self) -> [u8; 64] {
        let mut out = [0u8; 64];
        let mut i = 0;
        for col in self.cols {
            for v in col {
                out[i..i + 4].copy_from_slice(&v.to_le_bytes());
                i += 4;
            }
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum SdfShapeKind {
    RoundedRect = 0,
    Circle = 1,
    Capsule = 2,
    Line = 3,
    Shadow = 4,
}

/// 32-byte std430 vertex record for batched 2D sprites and glyph quads.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct SpriteVertex {
    pub pos: [f32; 2],
    pub uv: [f32; 2],
    pub color: [f32; 4],
}

/// 64-byte std140/std430 instance record for batched 2D SDF shapes.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct SdfInstance {
    pub center_size: [f32; 4],
    pub color: [f32; 4],
    /// `[corner_radius, stroke_or_blur, shape_kind as f32, edge_softness]`
    pub params: [f32; 4],
    /// `[end_x, end_y, z_order, 0.0]`
    pub extra: [f32; 4],
}

const _: () = assert!(size_of::<SpriteVertex>() == 32);
const _: () = assert!(align_of::<SpriteVertex>() <= 4);
const _: () = assert!(size_of::<SdfInstance>() == 64);
const _: () = assert!(size_of::<Mat4>() == 64);

#[derive(Clone, Debug, Default)]
pub struct Render2DBatch {
    pub vertices: Vec<SpriteVertex>,
    pub indices: Vec<u32>,
    pub sdf_instances: Vec<SdfInstance>,
}

impl Render2DBatch {
    pub fn clear(&mut self) {
        self.vertices.clear();
        self.indices.clear();
        self.sdf_instances.clear();
    }

    pub fn push_sprite(&mut self, x: f32, y: f32, w: f32, h: f32, uv: [f32; 4], color: [f32; 4]) {
        let base = self.vertices.len() as u32;
        self.vertices.extend_from_slice(&[
            SpriteVertex { pos: [x, y], uv: [uv[0], uv[1]], color },
            SpriteVertex { pos: [x + w, y], uv: [uv[2], uv[1]], color },
            SpriteVertex { pos: [x + w, y + h], uv: [uv[2], uv[3]], color },
            SpriteVertex { pos: [x, y + h], uv: [uv[0], uv[3]], color },
        ]);
        self.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    pub fn push_rounded_rect(&mut self, cx: f32, cy: f32, w: f32, h: f32, radius: f32, color: [f32; 4]) {
        self.sdf_instances.push(SdfInstance {
            center_size: [cx, cy, w * 0.5, h * 0.5],
            color,
            params: [radius, 0.0, SdfShapeKind::RoundedRect as u32 as f32, 1.0],
            extra: [0.0, 0.0, self.sdf_instances.len() as f32, 0.0],
        });
    }

    pub fn push_circle(&mut self, cx: f32, cy: f32, radius: f32, stroke: f32, color: [f32; 4]) {
        self.sdf_instances.push(SdfInstance {
            center_size: [cx, cy, radius, radius],
            color,
            params: [radius, stroke, SdfShapeKind::Circle as u32 as f32, 1.0],
            extra: [0.0, 0.0, self.sdf_instances.len() as f32, 0.0],
        });
    }

    pub fn push_capsule(&mut self, ax: f32, ay: f32, bx: f32, by: f32, radius: f32, color: [f32; 4]) {
        self.sdf_instances.push(SdfInstance {
            center_size: [ax, ay, radius, radius],
            color,
            params: [radius, 0.0, SdfShapeKind::Capsule as u32 as f32, 1.0],
            extra: [bx, by, self.sdf_instances.len() as f32, 0.0],
        });
    }

    pub fn push_line(&mut self, ax: f32, ay: f32, bx: f32, by: f32, width: f32, color: [f32; 4]) {
        self.sdf_instances.push(SdfInstance {
            center_size: [ax, ay, width * 0.5, width * 0.5],
            color,
            params: [width * 0.5, width, SdfShapeKind::Line as u32 as f32, 1.0],
            extra: [bx, by, self.sdf_instances.len() as f32, 0.0],
        });
    }

    pub fn push_shadow(&mut self, center_size: [f32; 4], radius: f32, blur: f32, color: [f32; 4]) {
        self.sdf_instances.push(SdfInstance {
            center_size: [center_size[0], center_size[1], center_size[2] * 0.5, center_size[3] * 0.5],
            color,
            params: [radius, blur, SdfShapeKind::Shadow as u32 as f32, blur.max(1.0)],
            extra: [0.0, 0.0, self.sdf_instances.len() as f32, 0.0],
        });
    }

    pub fn vertex_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.vertices.len() * size_of::<SpriteVertex>());
        for v in &self.vertices {
            for f in v.pos.into_iter().chain(v.uv).chain(v.color) {
                out.extend_from_slice(&f.to_le_bytes());
            }
        }
        out
    }

    pub fn index_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.indices.len() * 4);
        for &idx in &self.indices {
            out.extend_from_slice(&idx.to_le_bytes());
        }
        out
    }

    pub fn instance_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.sdf_instances.len() * size_of::<SdfInstance>());
        for inst in &self.sdf_instances {
            for f in inst
                .center_size
                .into_iter()
                .chain(inst.color)
                .chain(inst.params)
                .chain(inst.extra)
            {
                out.extend_from_slice(&f.to_le_bytes());
            }
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphQuad {
    pub ch: char,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub uv: [f32; 4],
}

/// Embedded signed-distance-field ASCII (`32..=126`) font atlas (8×12 cells in 16×6 grid).
pub struct FontAtlas {
    pub width: u32,
    pub height: u32,
    pub cell_w: u32,
    pub cell_h: u32,
    pub pixels: Vec<u8>,
}

fn dist_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let abx = bx - ax;
    let aby = by - ay;
    let len2 = abx * abx + aby * aby;
    let t = if len2 > 1e-6 {
        (((px - ax) * abx + (py - ay) * aby) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = px - (ax + abx * t);
    let dy = py - (ay + aby * t);
    (dx * dx + dy * dy).sqrt()
}

impl Default for FontAtlas {
    fn default() -> Self {
        Self::embedded()
    }
}

impl FontAtlas {
    pub fn embedded() -> Self {
        const COLS: u32 = 16;
        const ROWS: u32 = 6;
        const CELL_W: u32 = 8;
        const CELL_H: u32 = 12;
        let width = COLS * CELL_W;
        let height = ROWS * CELL_H;
        let mut pixels = vec![0u8; (width * height) as usize];

        for idx in 0..95u32 {
            let ch = (32 + idx) as u8;
            let gx = (idx % COLS) * CELL_W;
            let gy = (idx / COLS) * CELL_H;
            if ch == b' ' {
                continue;
            }
            // Generate deterministic SDF stroke skeletons per ASCII code point.
            let h = ch.wrapping_mul(37).wrapping_add(11);
            let segs = [
                (0.25, 0.18, 0.75, if (h & 1) != 0 { 0.18 } else { 0.5 }),
                (0.25, 0.18, 0.25, if (h & 2) != 0 { 0.82 } else { 0.5 }),
                (0.75, if (h & 4) != 0 { 0.18 } else { 0.5 }, 0.75, 0.82),
                (0.25, 0.82, 0.75, if (h & 8) != 0 { 0.82 } else { 0.5 }),
            ];
            for ly in 0..CELL_H {
                for lx in 0..CELL_W {
                    let u = (lx as f32 + 0.5) / CELL_W as f32;
                    let v = (ly as f32 + 0.5) / CELL_H as f32;
                    let mut min_d = 10.0f32;
                    for (ax, ay, bx, by) in segs {
                        min_d = min_d.min(dist_to_segment(u, v, ax, ay, bx, by));
                    }
                    // Signed distance centered at 128 (> 128 inside stroke).
                    let signed = (0.14 - min_d) / 0.35;
                    let val = (128.0 + signed * 127.0).clamp(0.0, 255.0) as u8;
                    pixels[((gy + ly) * width + gx + lx) as usize] = val;
                }
            }
        }
        Self {
            width,
            height,
            cell_w: CELL_W,
            cell_h: CELL_H,
            pixels,
        }
    }

    pub fn glyph_uv(&self, ch: char) -> [f32; 4] {
        let code = ch as u32;
        let idx = if (32..=126).contains(&code) {
            code - 32
        } else {
            (b'?' as u32) - 32
        };
        let cols = self.width / self.cell_w;
        let gx = (idx % cols) * self.cell_w;
        let gy = (idx / cols) * self.cell_h;
        [
            gx as f32 / self.width as f32,
            gy as f32 / self.height as f32,
            (gx + self.cell_w) as f32 / self.width as f32,
            (gy + self.cell_h) as f32 / self.height as f32,
        ]
    }

    pub fn measure_text(&self, text: &str, font_px: f32, dpi_scale: f32) -> Vec2 {
        let s = dpi_scale.max(0.25);
        let glyph_h = font_px * s;
        let advance = glyph_h * (self.cell_w as f32 / self.cell_h as f32);
        let mut max_w = 0.0f32;
        let mut lines = 1usize;
        let mut cur_w = 0.0f32;
        for ch in text.chars() {
            if ch == '\n' {
                max_w = max_w.max(cur_w);
                cur_w = 0.0;
                lines += 1;
            } else {
                cur_w += advance;
            }
        }
        Vec2 {
            x: max_w.max(cur_w),
            y: lines as f32 * glyph_h * 1.25,
        }
    }

    /// Deterministically wraps words into lines within `max_width` and emits aligned glyph quads.
    pub fn layout_paragraph(
        &self,
        text: &str,
        font_px: f32,
        dpi_scale: f32,
        max_width: f32,
        align: TextAlign,
    ) -> Vec<GlyphQuad> {
        let s = dpi_scale.max(0.25);
        let glyph_h = font_px * s;
        let advance = glyph_h * (self.cell_w as f32 / self.cell_h as f32);
        let line_h = glyph_h * 1.25;
        let max_cols = ((max_width * s) / advance.max(1e-3)).floor().max(1.0) as usize;

        let mut lines: Vec<String> = Vec::new();
        for raw_line in text.split('\n') {
            let mut cur = String::new();
            for word in raw_line.split_whitespace() {
                if cur.is_empty() {
                    cur.push_str(word);
                } else if cur.chars().count() + 1 + word.chars().count() <= max_cols {
                    cur.push(' ');
                    cur.push_str(word);
                } else {
                    lines.push(std::mem::take(&mut cur));
                    cur.push_str(word);
                }
            }
            lines.push(cur);
        }

        let box_w = max_width * s;
        let mut quads = Vec::new();
        for (li, line) in lines.iter().enumerate() {
            let lw = line.chars().count() as f32 * advance;
            let x0 = match align {
                TextAlign::Left => 0.0,
                TextAlign::Center => ((box_w - lw) * 0.5).max(0.0),
                TextAlign::Right => (box_w - lw).max(0.0),
            };
            let y = li as f32 * line_h;
            for (ci, ch) in line.chars().enumerate() {
                if ch == ' ' {
                    continue;
                }
                quads.push(GlyphQuad {
                    ch,
                    x: x0 + ci as f32 * advance,
                    y,
                    w: advance,
                    h: glyph_h,
                    uv: self.glyph_uv(ch),
                });
            }
        }
        quads
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    pub fn contains_point(self, p: Vec3) -> bool {
        p.x >= self.min.x
            && p.x <= self.max.x
            && p.y >= self.min.y
            && p.y <= self.max.y
            && p.z >= self.min.z
            && p.z <= self.max.z
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frustum {
    /// Normalized `(nx, ny, nz, d)` planes pointing inward (`dot(n, p) + d >= 0` inside).
    pub planes: [[f32; 4]; 6],
}

impl Frustum {
    pub fn from_view_proj(vp: Mat4) -> Self {
        let row = |r: usize| {
            [vp.cols[0][r], vp.cols[1][r], vp.cols[2][r], vp.cols[3][r]]
        };
        let r0 = row(0);
        let r1 = row(1);
        let r2 = row(2);
        let r3 = row(3);
        let raw = [
            [r3[0] + r0[0], r3[1] + r0[1], r3[2] + r0[2], r3[3] + r0[3]],
            [r3[0] - r0[0], r3[1] - r0[1], r3[2] - r0[2], r3[3] - r0[3]],
            [r3[0] + r1[0], r3[1] + r1[1], r3[2] + r1[2], r3[3] + r1[3]],
            [r3[0] - r1[0], r3[1] - r1[1], r3[2] - r1[2], r3[3] - r1[3]],
            [r2[0], r2[1], r2[2], r2[3]],
            [r3[0] - r2[0], r3[1] - r2[1], r3[2] - r2[2], r3[3] - r2[3]],
        ];
        let mut planes = [[0.0f32; 4]; 6];
        for (i, p) in raw.iter().enumerate() {
            let len = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt().max(1e-12);
            planes[i] = [p[0] / len, p[1] / len, p[2] / len, p[3] / len];
        }
        Self { planes }
    }

    pub fn intersects_aabb(&self, aabb: Aabb) -> bool {
        for p in &self.planes {
            let px = if p[0] >= 0.0 { aabb.max.x } else { aabb.min.x };
            let py = if p[1] >= 0.0 { aabb.max.y } else { aabb.min.y };
            let pz = if p[2] >= 0.0 { aabb.max.z } else { aabb.min.z };
            if p[0] * px + p[1] * py + p[2] * pz + p[3] < 0.0 {
                return false;
            }
        }
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera3D {
    pub eye: Vec3,
    pub target: Vec3,
    pub up: Vec3,
    pub fov_y_rad: f32,
    pub aspect: f32,
    pub near: f32,
    pub far: f32,
}

impl Camera3D {
    pub fn view_proj(&self) -> Mat4 {
        let proj = Mat4::perspective_rh_zo(self.fov_y_rad, self.aspect, self.near, self.far);
        let view = Mat4::look_at_rh(self.eye, self.target, self.up);
        proj * view
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DirectionalLight {
    pub direction: Vec3,
    pub color: [f32; 3],
    pub intensity: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointLight {
    pub position: Vec3,
    pub color: [f32; 3],
    pub intensity: f32,
    pub radius: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshDrawItem {
    pub mesh_id: u32,
    pub material_id: u32,
    pub model: Mat4,
    pub bounds: Aabb,
    pub cast_shadow: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToneMapMode {
    Aces,
    Reinhard,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShadowPassDesc {
    pub resolution: u32,
    pub light_view_proj: Mat4,
    pub casters: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MainPbrPassDesc {
    pub view_proj: Mat4,
    pub uniform_bytes: [u8; 64],
    pub sorted_mesh_ids: Vec<u32>,
    pub culled_count: usize,
    pub point_light_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToneMapPassDesc {
    pub mode: ToneMapMode,
    pub exposure: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scene3DFrame {
    pub shadow_pass: ShadowPassDesc,
    pub main_pass: MainPbrPassDesc,
    pub tone_map_pass: ToneMapPassDesc,
}

#[derive(Default)]
pub struct Scene3DBuilder {
    pub draws: Vec<MeshDrawItem>,
    pub sun: Option<DirectionalLight>,
    pub point_lights: Vec<PointLight>,
}

impl Scene3DBuilder {
    pub fn build_frame(
        &self,
        camera: &Camera3D,
        shadow_resolution: u32,
        tone_map: ToneMapMode,
        exposure: f32,
    ) -> Scene3DFrame {
        let vp = camera.view_proj();
        let frustum = Frustum::from_view_proj(vp);

        let mut visible: Vec<&MeshDrawItem> = Vec::new();
        let mut casters = Vec::new();
        let mut culled_count = 0usize;
        for d in &self.draws {
            if d.cast_shadow {
                casters.push(d.mesh_id);
            }
            if frustum.intersects_aabb(d.bounds) {
                visible.push(d);
            } else {
                culled_count += 1;
            }
        }
        visible.sort_by_key(|d| (d.material_id, d.mesh_id));

        let sun_dir = self
            .sun
            .map(|l| l.direction.normalize())
            .unwrap_or(Vec3::new(-0.4, -1.0, -0.3).normalize());
        let light_eye = Vec3::new(-sun_dir.x * 20.0, -sun_dir.y * 20.0, -sun_dir.z * 20.0);
        let light_up = if sun_dir.dot(Vec3::new(0.0, 1.0, 0.0)).abs() > 0.99 {
            Vec3::new(0.0, 0.0, 1.0)
        } else {
            Vec3::new(0.0, 1.0, 0.0)
        };
        let light_vp = Mat4::orthographic_rh_zo(-15.0, 15.0, -15.0, 15.0, 0.1, 60.0)
            * Mat4::look_at_rh(light_eye, Vec3::new(0.0, 0.0, 0.0), light_up);

        Scene3DFrame {
            shadow_pass: ShadowPassDesc {
                resolution: shadow_resolution.max(128),
                light_view_proj: light_vp,
                casters,
            },
            main_pass: MainPbrPassDesc {
                view_proj: vp,
                uniform_bytes: vp.to_le_bytes(),
                sorted_mesh_ids: visible.into_iter().map(|d| d.mesh_id).collect(),
                culled_count,
                point_light_count: self.point_lights.len(),
            },
            tone_map_pass: ToneMapPassDesc {
                mode: tone_map,
                exposure: exposure.max(0.0),
            },
        }
    }
}
