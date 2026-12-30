//! Project scaffolding templates for `slime new`.
//!
//! Sources and sample input files come straight from `onboarding/starters/`
//! so the CLI, browser workspace, and editor share one canonical copy.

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
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"0.5\"\nentry = \"{entry}\"\n"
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

    /// Extra scaffold files (`(relative_path, contents)`) including shared sample input files.
    pub fn extra_files(self, name: &str) -> Vec<(&'static str, String)> {
        match self {
            Self::App => vec![(
                "inputs/sample.json",
                include_str!("../../../onboarding/starters/app/inputs/sample.json").to_owned(),
            )],
            Self::Game => vec![(
                "inputs/scene.json",
                include_str!("../../../onboarding/starters/game/inputs/scene.json").to_owned(),
            )],
            Self::Lib => vec![(
                "inputs/vectors.json",
                include_str!("../../../onboarding/starters/lib/inputs/vectors.json").to_owned(),
            )],
            Self::Service => vec![
                (
                    "record.toml",
                    include_str!("../../../onboarding/starters/service/record.toml")
                        .replace("{name}", name),
                ),
                (
                    "order.contract",
                    include_str!("../../../onboarding/starters/service/order.contract")
                        .replace("{name}", name),
                ),
                (
                    "inputs/orders.json",
                    include_str!("../../../onboarding/starters/service/inputs/orders.json")
                        .to_owned(),
                ),
            ],
        }
    }

    /// Default `.gitignore` contents.
    pub fn gitignore() -> &'static str {
        "dist/\ntarget/\n*.wasm\n*.o\n*.a\n*.ll\n"
    }

    /// Generate starter `.slime` source guaranteed to pass `slime check` and `slime test`.
    pub fn source(self, name: &str) -> String {
        let raw = match self {
            Self::App => include_str!("../../../onboarding/starters/app/main.slime"),
            Self::Game => include_str!("../../../onboarding/starters/game/main.slime"),
            Self::Service => include_str!("../../../onboarding/starters/service/src/main.slime"),
            Self::Lib => include_str!("../../../onboarding/starters/lib/lib.slime"),
        };
        raw.replace("{name}", name)
    }
}
