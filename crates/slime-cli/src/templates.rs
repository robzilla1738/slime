//! Project scaffolding templates for `slime new`.

/// Supported `slime new --template` kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectTemplate {
    /// Minimal native/web app with structs, `Result`, and tests.
    App,
    /// GPU particle game with SoA `table<T>`, `@world`, `@gpu`, and `@budget`.
    Game,
    /// Embeddable `@export` physics/math library for TS/WASM & C ABI.
    Lib,
}

impl ProjectTemplate {
    /// Parse a template name from CLI flags.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "app" => Some(Self::App),
            "game" => Some(Self::Game),
            "lib" => Some(Self::Lib),
            _ => None,
        }
    }

    /// Generate `slime.toml` contents.
    pub fn manifest(self, name: &str) -> String {
        let entry = match self {
            Self::Lib => "lib.slime",
            Self::App | Self::Game => "main.slime",
        };
        let kind = match self {
            Self::App => "app",
            Self::Game => "game",
            Self::Lib => "lib",
        };
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nkind = \"{kind}\"\nentry = \"{entry}\"\n"
        )
    }

    /// Primary source filename inside the scaffolded project.
    pub fn entry_file(self) -> &'static str {
        match self {
            Self::Lib => "lib.slime",
            Self::App | Self::Game => "main.slime",
        }
    }

    /// Default `.gitignore` contents.
    pub fn gitignore() -> &'static str {
        "dist/\ntarget/\n*.wasm\n*.o\n*.a\n*.ll\n"
    }

    /// Generate starter `.slime` source guaranteed to pass `slime check` and `slime test`.
    pub fn source(self, name: &str) -> String {
        match self {
            Self::App => format!(
                "//! {name} — Slime starter application.\n\n\
                 @!budget(binary_kb <= 512)\n\n\
                 pub fn add_scaled(a: i32, b: i32, k: i32) -> i32 {{\n\
                 \x20   (a + b) * k\n\
                 }}\n\n\
                 pub fn main() -> i32 {{\n\
                 \x20   add_scaled(10, 11, 2)\n\
                 }}\n\n\
                 test \"add_scaled computes deterministically\" {{\n\
                 \x20   assert add_scaled(10, 11, 2) == 42\n\
                 }}\n"
            ),
            Self::Game => format!(
                "//! {name} — Slime unified CPU+GPU starter game.\n\n\
                 @!budget(binary_kb <= 1024)\n\n\
                 @copy\n\
                 pub struct Camera {{\n\
                 \x20   pub view_proj: mat4,\n\
                 \x20   pub time: f32,\n\
                 }}\n\n\
                 @copy\n\
                 pub struct Particle {{\n\
                 \x20   pub pos: vec2,\n\
                 \x20   pub vel: vec2,\n\
                 \x20   pub life: f32 where self >= 0.0,\n\
                 \x20   pub color: vec4,\n\
                 }}\n\n\
                 @copy\n\
                 struct Varying {{\n\
                 \x20   @builtin(position) clip_pos: vec4,\n\
                 \x20   @location(0) color: vec4,\n\
                 }}\n\n\
                 @world\n\
                 pub struct GameWorld {{\n\
                 \x20   pub particles: table<Particle>,\n\
                 \x20   pub camera: Camera,\n\
                 }}\n\n\
                 @no_alloc\n\
                 fn fade_color(c: vec4, alpha: f32) -> vec4 {{\n\
                 \x20   vec4(c.rgb, clamp(c.a * alpha, 0.0, 1.0))\n\
                 }}\n\n\
                 @gpu(vertex)\n\
                 fn vert(p: RenderInstance, @uniform cam: Camera, @builtin(vertex_index) vi: u32) -> Varying {{\n\
                 \x20   let offset = vec2((vi % 2u32).to_f32() - 0.5, (vi / 2u32).to_f32() - 0.5) * (2.0 * p.radius)\n\
                 \x20   Varying {{\n\
                 \x20       clip_pos: cam.view_proj * vec4(p.pos + offset, 0.0, 1.0),\n\
                 \x20       color: p.color,\n\
                 \x20   }}\n\
                 }}\n\n\
                 @gpu(fragment)\n\
                 fn frag(input: Varying) -> @location(0) vec4 {{\n\
                 \x20   input.color\n\
                 }}\n\n\
                 @step\n\
                 pub fn tick(mut world: GameWorld, dt: f32) {{\n\
                 \x20   world.camera.time += dt\n\
                 \x20   world.particles.retain_mut(|mut p| {{\n\
                 \x20       p.pos += p.vel * dt\n\
                 \x20       p.life = max(0.0, p.life - dt)\n\
                 \x20       p.life > 0.0\n\
                 \x20   }})\n\
                 }}\n\n\
                 {host}\n\n\
                 test \"particles advance and expire\" {{\n\
                 \x20   let mut world = GameWorld {{\n\
                 \x20       particles: table.<Particle>.with_capacity(8),\n\
                 \x20       camera: Camera {{ view_proj: mat4.identity(), time: 0.0 }},\n\
                 \x20   }}\n\
                 \x20   let _ = world.particles.insert(Particle {{\n\
                 \x20       pos: vec2(0.0, 0.0),\n\
                 \x20       vel: vec2(10.0, 0.0),\n\
                 \x20       life: 0.25,\n\
                 \x20       color: vec4(0.3, 1.0, 0.6, 1.0),\n\
                 \x20   }})\n\
                 \x20   tick(mut world, 0.5)\n\
                 \x20   assert world.particles.len() == 0\n\
                 }}\n",
                host = include_str!("game_host.slime"),
            ),
            Self::Lib => format!(
                "//! {name} — embeddable Slime library for TypeScript/WASM and C ABI.\n\n\
                 @!budget(gzip_kb <= 50)\n\n\
                 @copy\n\
                 pub struct VecPair {{\n\
                 \x20   pub x: f32,\n\
                 \x20   pub y: f32,\n\
                 }}\n\n\
                 @export(\"slime_dot2\")\n\
                 pub fn dot2(a: VecPair, b: VecPair) -> f32 {{\n\
                 \x20   a.x * b.x + a.y * b.y\n\
                 }}\n\n\
                 @export(\"slime_energy_x2\")\n\
                 pub fn energy_x2(mass: i32, speed: i32) -> i32 {{\n\
                 \x20   mass * speed * speed\n\
                 }}\n\n\
                 test \"library math is exact\" {{\n\
                 \x20   assert energy_x2(3, 4) == 48\n\
                 }}\n"
            ),
        }
    }
}
