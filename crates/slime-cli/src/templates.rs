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
        use crate::runtime_helper::{embeds, gunzip_str};
        match self {
            Self::App => vec![(
                "inputs/sample.json",
                gunzip_str(embeds::STARTER_APP_SAMPLE_JSON_GZ),
            )],
            Self::Game => vec![(
                "inputs/scene.json",
                gunzip_str(embeds::STARTER_GAME_SCENE_JSON_GZ),
            )],
            Self::Lib => vec![(
                "inputs/vectors.json",
                gunzip_str(embeds::STARTER_LIB_VECTORS_JSON_GZ),
            )],
            Self::Service => vec![
                (
                    "record.toml",
                    gunzip_str(embeds::STARTER_SVC_RECORD_TOML_GZ).replace("{name}", name),
                ),
                (
                    "order.contract",
                    gunzip_str(embeds::STARTER_SVC_CONTRACT_GZ).replace("{name}", name),
                ),
                (
                    "inputs/orders.json",
                    gunzip_str(embeds::STARTER_SVC_ORDERS_JSON_GZ),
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
        use crate::runtime_helper::{embeds, gunzip_str};
        let raw = match self {
            Self::App => gunzip_str(embeds::STARTER_APP_MAIN_GZ),
            Self::Game => gunzip_str(embeds::STARTER_GAME_MAIN_GZ),
            Self::Service => gunzip_str(embeds::STARTER_SVC_MAIN_GZ),
            Self::Lib => gunzip_str(embeds::STARTER_LIB_MAIN_GZ),
        };
        raw.replace("{name}", name)
    }
}
