//! Project scaffolding templates for `slime new`.

/// Multi-package examples preserve the layout of their published source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scaffold {
    Project(ProjectTemplate),
    Dispatch,
}

impl Scaffold {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "dispatch" => Some(Self::Dispatch),
            _ => ProjectTemplate::parse(raw).map(Self::Project),
        }
    }
}

/// Single-package templates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectTemplate {
    /// Minimal native/web app with structs, `Result`, and tests.
    App,
    /// GPU particle game with SoA `table<T>`, `@world`, `@gpu`, and `@budget`.
    Game,
    /// Embeddable `@export` physics/math library for TS/WASM & C ABI.
    Lib,
    /// Offline-replayable service with idempotent order rules, `record.toml`, and `order.contract`.
    Service,
}

impl ProjectTemplate {
    /// Parse a template name from CLI flags.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "app" => Some(Self::App),
            "game" => Some(Self::Game),
            "lib" => Some(Self::Lib),
            "service" => Some(Self::Service),
            _ => None,
        }
    }

    /// Generate `slime.toml` contents.
    pub fn manifest(self, name: &str) -> String {
        let entry = self.entry_file();
        let kind = match self {
            Self::App | Self::Service => "app",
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
            Self::Service => "src/main.slime",
        }
    }

    /// Optional extra scaffold files (`(relative_path, contents)`) for templates like `service`.
    pub fn extra_files(self, name: &str) -> Vec<(&'static str, String)> {
        match self {
            Self::Service => vec![
                (
                    "record.toml",
                    format!(
                        "# Safe-by-default recording & redaction policy for {name}.\n\
                         [record]\n\
                         mode = \"off\"\n\
                         capture_unrelated = false\n\
                         allow_share = false\n\n\
                         [limits]\n\
                         max_ring_events = 4096\n\
                         max_bytes = 1048576\n\
                         max_retained = 16\n\n\
                         [redaction]\n\
                         allow_fields = [\"request_id\", \"order_key\", \"method\", \"path\", \"sku\", \"qty\", \"unit_cents\", \"is_retry\", \"stock\", \"reserved\", \"ledger_cents\"]\n\
                         deny_fields = [\"authorization\", \"cookie\", \"set-cookie\", \"password\", \"token\", \"secret\", \"x-api-key\", \"card_number\", \"cvv\", \"pan\"]\n"
                    ),
                ),
                (
                    "order.contract",
                    format!(
                        "# Independent proof contract for {name}.\n\
                         [contract]\n\
                         contract_version = 1\n\
                         schema_id = \"service_orders_v1\"\n\
                         schema_version = 1\n\
                         require_all_requests = true\n\
                         require_handle_cleanup = true\n\
                         require_tx_atomicity = true\n\
                         check_validation_probe = true\n\
                         required_fields = [\"qty\", \"unit_cents\"]\n\
                         expected_response_status = 201\n\
                         invariants = [\"receipt_count == debit_count\", \"sum_debits == ledger_cents\", \"stock >= 0\"]\n\n\
                         [expected_i64]\n\
                         \"inventory.101.stock\" = 5\n\
                         \"inventory.101.reserved\" = 0\n\
                         \"ledger.main.cents\" = 7500\n\n\
                         [expected_row_counts]\n\
                         \"receipts\" = 2\n"
                    ),
                ),
            ],
            _ => Vec::new(),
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
            Self::Service => format!(
                "//! {name} — Offline-replayable Slime service template.\n\n\
                 @copy\n\
                 pub struct ServiceOutcome {{\n\
                 \x20   pub status: i64,\n\
                 \x20   pub stock: i64,\n\
                 \x20   pub reserved: i64,\n\
                 \x20   pub ledger_cents: i64,\n\
                 \x20   pub debit_cents: i64,\n\
                 \x20   pub receipts_added: i64,\n\
                 \x20   pub debits_added: i64,\n\
                 \x20   pub receipt_stock: i64,\n\
                 \x20   pub handles_opened: i64,\n\
                 \x20   pub handles_closed: i64,\n\
                 }}\n\n\
                 pub fn handle_request(\n\
                 \x20   stock: i64,\n\
                 \x20   reserved: i64,\n\
                 \x20   ledger_cents: i64,\n\
                 \x20   receipts: i64,\n\
                 \x20   qty: i64,\n\
                 \x20   unit_cents: i64,\n\
                 \x20   is_retry: i64,\n\
                 \x20   first_stock: i64,\n\
                 ) -> ServiceOutcome {{\n\
                 \x20   if is_retry != 0i64 {{\n\
                 \x20       let replay_stock = if first_stock >= 0i64 {{ first_stock }} else {{ stock }}\n\
                 \x20       return ServiceOutcome {{\n\
                 \x20           status: 201i64,\n\
                 \x20           stock: stock,\n\
                 \x20           reserved: reserved,\n\
                 \x20           ledger_cents: ledger_cents,\n\
                 \x20           debit_cents: 0i64,\n\
                 \x20           receipts_added: 0i64,\n\
                 \x20           debits_added: 0i64,\n\
                 \x20           receipt_stock: replay_stock,\n\
                 \x20           handles_opened: 1i64,\n\
                 \x20           handles_closed: 1i64,\n\
                 \x20       }}\n\
                 \x20   }}\n\
                 \x20   if qty <= 0i64 || qty > stock {{\n\
                 \x20       return ServiceOutcome {{\n\
                 \x20           status: 400i64,\n\
                 \x20           stock: stock,\n\
                 \x20           reserved: reserved,\n\
                 \x20           ledger_cents: ledger_cents,\n\
                 \x20           debit_cents: 0i64,\n\
                 \x20           receipts_added: 0i64,\n\
                 \x20           debits_added: 0i64,\n\
                 \x20           receipt_stock: stock,\n\
                 \x20           handles_opened: 1i64,\n\
                 \x20           handles_closed: 1i64,\n\
                 \x20       }}\n\
                 \x20   }}\n\
                 \x20   let _ = receipts\n\
                 \x20   let charge = qty * unit_cents\n\
                 \x20   let next_stock = stock - qty\n\
                 \x20   ServiceOutcome {{\n\
                 \x20       status: 201i64,\n\
                 \x20       stock: next_stock,\n\
                 \x20       reserved: reserved,\n\
                 \x20       ledger_cents: ledger_cents + charge,\n\
                 \x20       debit_cents: charge,\n\
                 \x20       receipts_added: 1i64,\n\
                 \x20       debits_added: 1i64,\n\
                 \x20       receipt_stock: next_stock,\n\
                 \x20       handles_opened: 1i64,\n\
                 \x20       handles_closed: 1i64,\n\
                 \x20   }}\n\
                 }}\n\n\
                 pub fn main() -> i32 {{\n\
                 \x20   let a = handle_request(10i64, 0i64, 0i64, 0i64, 3i64, 1500i64, 0i64, -1i64)\n\
                 \x20   let b = handle_request(a.stock, a.reserved, a.ledger_cents, 1i64, 2i64, 1500i64, 0i64, -1i64)\n\
                 \x20   let retry_a = handle_request(b.stock, b.reserved, b.ledger_cents, 2i64, 3i64, 1500i64, 1i64, a.receipt_stock)\n\
                 \x20   if retry_a.status == 201i64 && retry_a.stock == 5i64 && retry_a.ledger_cents == 7500i64 && retry_a.receipt_stock == 7i64 {{ 0 }} else {{ 1 }}\n\
                 }}\n\n\
                 test \"idempotent order A -> B -> retry A\" {{\n\
                 \x20   let a = handle_request(10i64, 0i64, 0i64, 0i64, 3i64, 1500i64, 0i64, -1i64)\n\
                 \x20   assert a.status == 201i64 && a.stock == 7i64 && a.ledger_cents == 4500i64\n\
                 \x20   let b = handle_request(a.stock, a.reserved, a.ledger_cents, 1i64, 2i64, 1500i64, 0i64, -1i64)\n\
                 \x20   assert b.status == 201i64 && b.stock == 5i64 && b.ledger_cents == 7500i64\n\
                 \x20   let r = handle_request(b.stock, b.reserved, b.ledger_cents, 2i64, 3i64, 1500i64, 1i64, a.receipt_stock)\n\
                 \x20   assert r.status == 201i64 && r.stock == 5i64 && r.ledger_cents == 7500i64 && r.receipt_stock == 7i64\n\
                 \x20   assert r.handles_opened == r.handles_closed\n\
                 }}\n\n\
                 test \"oversell request is rejected\" {{\n\
                 \x20   let bad = handle_request(5i64, 0i64, 7500i64, 2i64, 99i64, 1500i64, 0i64, 7i64)\n\
                 \x20   assert bad.status >= 400i64 && bad.stock == 5i64 && bad.ledger_cents == 7500i64\n\
                 }}\n"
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
