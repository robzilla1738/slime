//! `slime package` — native desktop app packager for Linux (`.deb`, `AppImage`/`AppDir`),
//! Windows (NSIS installer `.exe`), and macOS (`.app` bundle).
//!
//! Archive and icon formats (`ar`, `ustar`, RFC 1952 `gzip`, PNG, PNG-in-ICO, PNG-in-ICNS)
//! are generated in pure Rust with deterministic metadata and zero extra crate dependencies.

mod dependencies;
mod macos;
mod symbols;

use dependencies::Libraries;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use slime_pkg::Manifest;

use crate::commands::BuildTarget;
use crate::commands::{self, BuildRequest};

/// Supported output package formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageFormat {
    /// Debian binary package (`.deb`).
    Deb,
    /// Linux AppImage (requires `appimagetool`, or `mksquashfs` + `SLIME_APPIMAGE_RUNTIME`).
    AppImage,
    /// Unpacked Linux AppDir staging directory.
    AppDir,
    /// Windows NSIS installer executable (`-setup.exe`, requires `makensis`).
    Nsis,
    /// macOS application bundle (`.app`).
    App,
}

impl PackageFormat {
    fn as_str(self) -> &'static str {
        match self {
            Self::Deb => "deb",
            Self::AppImage => "appimage",
            Self::AppDir => "appdir",
            Self::Nsis => "nsis",
            Self::App => "app",
        }
    }
}

/// Parsed CLI options for `slime package`.
#[derive(Clone, Debug)]
pub struct PackageArgs {
    /// Project directory, `slime.toml`, or `.slime` entry file.
    pub target: String,
    /// Empty selects all installable formats for the executable platform.
    pub formats: Vec<PackageFormat>,
    /// Display name (defaults to manifest `[package].name` or file stem).
    pub name: Option<String>,
    /// Reverse-DNS application ID (defaults to `dev.slime.<slug>`).
    pub id: Option<String>,
    /// Package version string (defaults to manifest `[package].version` or `0.1.0`).
    pub version: Option<String>,
    /// Short human-readable summary for desktop menus / installers.
    pub description: Option<String>,
    /// Semicolon-separated freedesktop menu categories.
    pub categories: String,
    /// Optional icon path (`.png`, `.ico`, or `.icns`).
    pub icon: Option<PathBuf>,
    /// Optional prebuilt executable (skips `slime build`).
    pub binary: Option<PathBuf>,
    /// Extra Windows payloads, Linux shared libraries or macOS dylibs.
    pub includes: Vec<PathBuf>,
    /// Optional target triple forwarded to `slime build --target-triple`.
    pub triple: Option<String>,
    /// Force a main entry point even when init/step exports are present.
    pub no_window: bool,
    /// Output directory (defaults to `dist/package`).
    pub out: PathBuf,
    /// Optional signing command run with `SLIME_PACKAGE_ARTIFACT` and `$1`.
    pub sign_cmd: Option<String>,
    /// Emit JSON report on stdout.
    pub json: bool,
}

impl PackageArgs {
    /// Parses arguments following `slime package`.
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut target: Option<String> = None;
        let mut formats: Vec<PackageFormat> = Vec::new();
        let mut name = None;
        let mut id = None;
        let mut version = None;
        let mut description = None;
        let mut categories = "Utility;".to_owned();
        let mut icon = None;
        let mut binary = None;
        let mut includes = Vec::new();
        let mut triple = None;
        let mut no_window = false;
        let mut out = PathBuf::from("dist/package");
        let mut sign_cmd = std::env::var("SLIME_SIGN_CMD").ok().filter(|s| !s.is_empty());
        let mut json = false;

        let mut i = 0;
        while i < args.len() {
            let take_val = |idx: &mut usize, flag: &str| -> Result<String, String> {
                *idx += 1;
                args.get(*idx)
                    .cloned()
                    .ok_or_else(|| format!("missing value for `{flag}`"))
            };
            match args[i].as_str() {
                "--format" => {
                    let raw = take_val(&mut i, "--format")?;
                    for part in raw.split(',') {
                        match part.trim().to_ascii_lowercase().as_str() {
                            "deb" => push_unique(&mut formats, PackageFormat::Deb),
                            "appimage" => push_unique(&mut formats, PackageFormat::AppImage),
                            "appdir" => push_unique(&mut formats, PackageFormat::AppDir),
                            "nsis" | "windows" => push_unique(&mut formats, PackageFormat::Nsis),
                            "app" | "macos" => push_unique(&mut formats, PackageFormat::App),
                            "all" if raw.trim().eq_ignore_ascii_case("all") => formats.clear(),
                            other => {
                                return Err(format!(
                                    "unknown `--format` value `{other}` (expected deb, appimage, appdir, nsis, app, or all)"
                                ))
                            }
                        }
                    }
                }
                "--name" => name = Some(take_val(&mut i, "--name")?),
                "--id" => id = Some(take_val(&mut i, "--id")?),
                "--version" => version = Some(take_val(&mut i, "--version")?),
                "--description" => description = Some(take_val(&mut i, "--description")?),
                "--categories" => categories = take_val(&mut i, "--categories")?,
                "--icon" => icon = Some(PathBuf::from(take_val(&mut i, "--icon")?)),
                "--binary" => binary = Some(PathBuf::from(take_val(&mut i, "--binary")?)),
                "--include" => includes.push(PathBuf::from(take_val(&mut i, "--include")?)),
                "--triple" | "--target-triple" => triple = Some(take_val(&mut i, "--triple")?),
                "--no-window" => no_window = true,
                "--out" => out = PathBuf::from(take_val(&mut i, "--out")?),
                "--sign-cmd" => sign_cmd = Some(take_val(&mut i, "--sign-cmd")?),
                "--json" => json = true,
                f if f.starts_with('-') => {
                    return Err(format!("unknown option `{f}` for `slime package`"))
                }
                p => {
                    if target.is_some() {
                        return Err(format!("unexpected extra argument `{p}` for `slime package`"));
                    }
                    target = Some(p.to_owned());
                }
            }
            i += 1;
        }

        Ok(Self {
            target: target.unwrap_or_else(|| ".".to_owned()),
            formats,
            name,
            id,
            version,
            description,
            categories,
            icon,
            binary,
            includes,
            triple,
            no_window,
            out,
            sign_cmd,
            json,
        })
    }

    /// Executes packaging and prints artifacts (or JSON report).
    pub fn run(&self) -> Result<i32, String> {
        crate::entry_contract::validate_package_args(self)?;
        let mut meta = resolve_metadata(self)?;
        fs::create_dir_all(&self.out)
            .map_err(|e| format!("failed to create `{}`: {e}", self.out.display()))?;

        let binary_path = match &self.binary {
            Some(p) => {
                if !p.is_file() {
                    return Err(format!("--binary `{}` does not exist", p.display()));
                }
                p.clone()
            }
            None => build_binary_for_package(self, &meta.slug)?,
        };
        let binary_bytes = fs::read(&binary_path)
            .map_err(|e| format!("failed to read executable `{}`: {e}", binary_path.display()))?;
        let formats = dependencies::formats(&self.formats, &binary_path, &binary_bytes)?;
        if let Some(arch) = dependencies::architecture(&binary_bytes) {
            if self.triple.is_some() && meta.arch != arch {
                return Err(format!("{} is {arch}, but --triple selects {}", binary_path.display(), meta.arch));
            }
            meta.arch = arch.to_owned();
        }
        let libraries = dependencies::resolve(&self.includes, &binary_path, &binary_bytes)?;
        let icons = load_or_generate_icons(self.icon.as_deref(), &meta.slug)?;

        let mut produced: Vec<ProducedArtifact> = Vec::new();
        for fmt in &formats {
            let mut art = match fmt {
                PackageFormat::Deb => build_deb(&self.out, &meta, &binary_bytes, icons.png()?, &libraries)?,
                PackageFormat::AppDir => {
                    let dir = self.out.join(format!("{}.AppDir", meta.slug));
                    stage_appdir(&dir, &meta, &binary_bytes, icons.png()?, &libraries)?;
                    ProducedArtifact::new(PackageFormat::AppDir, dir)
                }
                PackageFormat::AppImage => {
                    build_appimage(&self.out, &meta, &binary_bytes, icons.png()?, &libraries)?
                }
                PackageFormat::Nsis => {
                    build_nsis(&self.out, &meta, &binary_bytes, &icons.ico()?, &libraries)?
                }
                PackageFormat::App => {
                    build_macos_app(
                        &self.out,
                        &meta,
                        &binary_path,
                        &icons.icns()?,
                        &self.includes,
                        self.sign_cmd.is_none(),
                    )?
                }
            };
            if let Some(cmd) = self.sign_cmd.as_deref() {
                run_sign_cmd(cmd, &art.path)?;
                if *fmt == PackageFormat::App {
                    macos::verify_signature(&art.path)?;
                }
                art.signed = true;
                art.bytes = dir_or_file_size(&art.path);
            }
            produced.push(art);
        }

        if self.json {
            let items: Vec<String> = produced
                .iter()
                .map(|a| {
                    format!(
                        r#"{{"format":"{}","path":"{}","bytes":{},"signed":{}}}"#,
                        a.format.as_str(),
                        json_escape(&a.path.display().to_string()),
                        a.bytes,
                        a.signed
                    )
                })
                .collect();
            let note = if self.sign_cmd.is_some() {
                "signed via configured signing hook"
            } else if cfg!(target_os = "macos") && formats.contains(&PackageFormat::App) {
                "ad-hoc signature for local use (set SLIME_SIGN_CMD or --sign-cmd for certificate signing)"
            } else {
                "unsigned (set SLIME_SIGN_CMD or --sign-cmd to sign with your certificate)"
            };
            println!(
                r#"{{"schema_version":1,"command":"package","name":"{}","id":"{}","slug":"{}","version":"{}","arch":"{}","signing_note":"{}","artifacts":[{}]}}"#,
                json_escape(&meta.name),
                json_escape(&meta.id),
                json_escape(&meta.slug),
                json_escape(&meta.version),
                json_escape(&meta.arch),
                json_escape(note),
                items.join(",")
            );
        } else {
            for a in &produced {
                let status = if a.signed {
                    "signed"
                } else if cfg!(target_os = "macos") && a.format == PackageFormat::App {
                    "ad-hoc signed"
                } else {
                    "unsigned"
                };
                println!("packaged {} ({}, {} B, {status})", a.path.display(), a.format.as_str(), a.bytes);
            }
        }
        Ok(0)
    }
}

struct AppMeta {
    name: String,
    slug: String,
    id: String,
    state_id: String,
    version: String,
    description: String,
    categories: String,
    arch: String,
    project_dir: Option<PathBuf>,
}

struct ProducedArtifact {
    format: PackageFormat,
    path: PathBuf,
    bytes: u64,
    signed: bool,
}

impl ProducedArtifact {
    fn new(format: PackageFormat, path: PathBuf) -> Self {
        let bytes = dir_or_file_size(&path);
        Self { format, path, bytes, signed: false }
    }
}

fn dir_or_file_size(path: &Path) -> u64 {
    if path.is_file() {
        return fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    }
    let mut total = 0u64;
    if let Ok(rd) = fs::read_dir(path) {
        for entry in rd.flatten() {
            total += dir_or_file_size(&entry.path());
        }
    }
    total
}

fn push_unique<T: PartialEq>(list: &mut Vec<T>, item: T) {
    if !list.contains(&item) {
        list.push(item);
    }
}

fn resolve_metadata(args: &PackageArgs) -> Result<AppMeta, String> {
    let target_path = Path::new(&args.target);
    let (project_dir, manifest) = if target_path.is_dir() {
        let m = target_path.join("slime.toml");
        if m.is_file() {
            (Some(target_path.to_owned()), Some(Manifest::load(&m)?))
        } else {
            (None, None)
        }
    } else if target_path.file_name().is_some_and(|n| n == "slime.toml") {
        (target_path.parent().map(Path::to_owned), Some(Manifest::load(target_path)?))
    } else {
        match Manifest::for_source(target_path)? {
            Some((dir, m)) => (Some(dir), Some(m)),
            None => (None, None),
        }
    };
    let pkg = manifest.as_ref().and_then(|m| m.package.as_ref());
    let fallback_name = target_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && *s != "." && *s != "slime")
        .unwrap_or("app");
    let name = args
        .name
        .clone()
        .or_else(|| pkg.map(|p| p.name.clone()))
        .unwrap_or_else(|| fallback_name.to_owned());
    reject_ctl(&name, "--name")?;
    if name.trim().is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err(format!("invalid app name `{name}` (no path separators or `..`)"));
    }
    let slug = make_deb_slug(&name)?;
    let id = args.id.clone().unwrap_or_else(|| format!("dev.slime.{slug}"));
    validate_app_id(&id)?;
    let version = args
        .version
        .clone()
        .or_else(|| pkg.map(|p| p.version.to_string()))
        .unwrap_or_else(|| "0.1.0".to_owned());
    validate_version(&version)?;
    let description = args
        .description
        .clone()
        .unwrap_or_else(|| format!("{name} desktop application"));
    reject_ctl(&description, "--description")?;
    reject_ctl(&args.categories, "--categories")?;
    let arch = detect_arch(args.triple.as_deref());
    let state_id = sanitize_state_id(&id);
    Ok(AppMeta {
        name,
        slug,
        id,
        state_id,
        version,
        description,
        categories: args.categories.clone(),
        arch,
        project_dir,
    })
}

fn sanitize_state_id(app_id: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    let mut collapsed_non_dot = false;
    for ch in app_id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
            prev_dash = false;
        } else if ch == '-' {
            // Inputs already containing '-' could otherwise collide with dot-separated IDs.
            collapsed_non_dot = true;
            out.push(ch);
            prev_dash = false;
        } else {
            if ch != '.' || out.is_empty() || prev_dash {
                collapsed_non_dot = true;
            }
            if !out.is_empty() && !prev_dash {
                out.push('-');
                prev_dash = true;
            }
        }
    }
    if out.ends_with('-') {
        collapsed_non_dot = true;
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        return "slime-app".to_owned();
    }
    // Preserve readable IDs when <= 48 chars and unambiguous; append deterministic 8-hex SHA-256
    // suffix whenever truncation or non-dot collapsing could alias two distinct app IDs.
    if out.len() > 48 || collapsed_non_dot {
        let digest = slime_pkg::sha256_hex(app_id.as_bytes());
        let mut prefix = out[..out.len().min(39)].trim_end_matches('-').to_owned();
        if prefix.is_empty() {
            prefix = "app".to_owned();
        }
        return format!("{prefix}-{}", &digest[..8]);
    }
    out
}

fn win_four_part_version(version: &str) -> String {
    let core = version.split(['-', '+', '~']).next().unwrap_or("0.1.0");
    let mut parts: Vec<u32> = core
        .split('.')
        .filter_map(|p| p.parse::<u32>().ok())
        .take(4)
        .collect();
    while parts.len() < 4 {
        parts.push(0);
    }
    format!("{}.{}.{}.{}", parts[0], parts[1], parts[2], parts[3])
}

fn reject_ctl(val: &str, flag: &str) -> Result<(), String> {
    if val.chars().any(|c| c.is_control()) {
        return Err(format!("invalid `{flag}`: control characters are not allowed"));
    }
    Ok(())
}

fn make_deb_slug(name: &str) -> Result<String, String> {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in name.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            slug.push(lower);
            prev_dash = false;
        } else if (matches!(lower, '-' | '_' | ' ' | '.')) && !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.len() < 2 || !slug.as_bytes()[0].is_ascii_alphanumeric() {
        return Err(format!(
            "cannot derive valid package slug from `{name}` (need >= 2 ASCII letters/digits)"
        ));
    }
    Ok(slug)
}

fn validate_app_id(id: &str) -> Result<(), String> {
    reject_ctl(id, "--id")?;
    let ok = !id.is_empty()
        && !id.starts_with('.')
        && !id.ends_with('.')
        && !id.starts_with('-')
        && !id.contains("..")
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    if !ok {
        return Err(format!("invalid `--id` `{id}` (use reverse-DNS ASCII like `dev.slime.notes`)"));
    }
    Ok(())
}

fn validate_version(version: &str) -> Result<(), String> {
    reject_ctl(version, "--version")?;
    let ok = !version.is_empty()
        && version.as_bytes()[0].is_ascii_digit()
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'~' | b':'));
    if !ok {
        return Err(format!("invalid `--version` `{version}`"));
    }
    Ok(())
}

fn detect_arch(triple: Option<&str>) -> String {
    if let Some(t) = triple {
        if t.starts_with("aarch64") || t.starts_with("arm64") {
            return "arm64".to_owned();
        }
        if t.starts_with("i686") || t.starts_with("i386") {
            return "i386".to_owned();
        }
        if t.starts_with("x86_64") || t.starts_with("amd64") {
            return "amd64".to_owned();
        }
    }
    match std::env::consts::ARCH {
        "aarch64" => "arm64".to_owned(),
        "x86_64" => "amd64".to_owned(),
        other => other.to_owned(),
    }
}

fn build_binary_for_package(args: &PackageArgs, slug: &str) -> Result<PathBuf, String> {
    let build_dir = args.out.join(".build").join(slug);
    let req = BuildRequest {
        file: &args.target,
        target: BuildTarget::Native,
        lib: false,
        window: !args.no_window,
        release: true,
        record: false,
        fault_inject: false,
        pgo_generate: false,
        pgo_use: None,
        opt: None,
        codegen_units: None,
        target_cpu: slime_llvm::TargetCpu::Generic,
        target_triple: args.triple.as_deref(),
        link_mode: None,
        features: &[],
        simd128: None,
        host_allocator: false,
        debug: false,
        no_strip: false,
        locked: false,
        offline: false,
        emit_iface: false,
        reuse: false,
        out: Some(build_dir.to_str().ok_or("non-UTF-8 output path")?),
        emit_llvm: false,
        emit_shaders: false,
        emit_glsl_es: false,
        spirv_y_up: false,
        spirv_combined_samplers: false,
        emit_compute: false,
        bundle_html: false,
        budget_bytes: None,
        gzip_budget_bytes: None,
        budget_kb: None,
        gzip_budget_kb: None,
        json: false,
    };
    commands::build_for_package(req)
}

fn run_sign_cmd(cmd: &str, artifact: &Path) -> Result<(), String> {
    let status = if cfg!(windows) {
        Command::new("cmd")
            .args(["/C", cmd])
            .env("SLIME_PACKAGE_ARTIFACT", artifact)
            .stdout(Stdio::from(std::io::stderr()))
            .status()
    } else {
        Command::new("sh")
            .args(["-c", cmd, "--"])
            .arg(artifact)
            .env("SLIME_PACKAGE_ARTIFACT", artifact)
            .stdout(Stdio::from(std::io::stderr()))
            .status()
    }
    .map_err(|e| format!("failed to run signing command: {e}"))?;
    if !status.success() {
        return Err(format!("signing command exited with {status}"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Icons (pure Rust PNG, PNG-in-ICO, PNG-in-ICNS)
// ---------------------------------------------------------------------------

enum IconSource {
    Default { slug: String, png: Vec<u8> },
    Png { bytes: Vec<u8>, width: u32, height: u32 },
    Ico(Vec<u8>),
    Icns(Vec<u8>),
}

impl IconSource {
    fn png(&self) -> Result<&[u8], String> {
        match self {
            Self::Default { png, .. } => Ok(png),
            Self::Png { bytes, .. } => Ok(bytes),
            _ => Err("Linux packages require a `.png` icon (or omit `--icon` for the default)".to_owned()),
        }
    }

    fn ico(&self) -> Result<Vec<u8>, String> {
        match self {
            Self::Default { slug, .. } => Ok(encode_default_icon_ico(slug)),
            Self::Ico(b) => Ok(b.clone()),
            Self::Png { bytes, width, height } => Ok(encode_png_ico(bytes, *width, *height)),
            Self::Icns(_) => Err("Windows NSIS installer requires a `.png` or `.ico` icon".to_owned()),
        }
    }

    fn icns(&self) -> Result<Vec<u8>, String> {
        match self {
            Self::Default { png, .. } => Ok(encode_png_icns(png)),
            Self::Icns(b) => Ok(b.clone()),
            Self::Png { bytes, .. } => Ok(encode_png_icns(bytes)),
            Self::Ico(_) => Err("macOS `.app` bundle requires a `.png` or `.icns` icon".to_owned()),
        }
    }
}

fn load_or_generate_icons(path: Option<&Path>, slug: &str) -> Result<IconSource, String> {
    let Some(path) = path else {
        let png = generate_default_icon_png(slug);
        return Ok(IconSource::Default { slug: slug.to_owned(), png });
    };
    let bytes = fs::read(path)
        .map_err(|e| format!("failed to read icon `{}`: {e}", path.display()))?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => {
            if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
                return Err(format!("invalid PNG icon `{}`", path.display()));
            }
            let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
            let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
            Ok(IconSource::Png { bytes, width, height })
        }
        "ico" => Ok(IconSource::Ico(bytes)),
        "icns" => Ok(IconSource::Icns(bytes)),
        other => Err(format!("unsupported icon format `.{other}` (expected .png, .ico, or .icns)")),
    }
}

fn default_icon_pixel(slug: &str, x: usize, y: usize, size: usize) -> [u8; 4] {
    let seed = slug.bytes().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(u32::from(b)));
    let accent = ((seed & 0x3f) as u8, 182u8, 255u8);
    let scale = 256.0 / size as f32;
    let fx = (x as f32 + 0.5) * scale - 128.0;
    let fy = (y as f32 + 0.5) * scale - 128.0;
    let rx = (fx.abs() - 78.0).max(0.0);
    let ry = (fy.abs() - 78.0).max(0.0);
    if (rx * rx + ry * ry).sqrt() > 42.0 {
        return [0, 0, 0, 0];
    }
    if (fx * fx + (fy + 4.0) * (fy + 4.0)).sqrt() < 64.0 {
        [accent.0, accent.1, accent.2, 255]
    } else {
        [17, 24, 39, 255]
    }
}

fn generate_default_icon_png(slug: &str) -> Vec<u8> {
    let size = 256usize;
    let mut raw = Vec::with_capacity((size * 4 + 1) * size);
    for y in 0..size {
        raw.push(0); // filter byte: None
        for x in 0..size {
            raw.extend_from_slice(&default_icon_pixel(slug, x, y, size));
        }
    }
    let mut png = Vec::new();
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(size as u32).to_be_bytes());
    ihdr.extend_from_slice(&(size as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    write_png_chunk(&mut png, *b"IHDR", &ihdr);
    let idat = zlib_stored(&raw);
    write_png_chunk(&mut png, *b"IDAT", &idat);
    write_png_chunk(&mut png, *b"IEND", &[]);
    png
}

fn encode_default_icon_ico(slug: &str) -> Vec<u8> {
    // Classic 32-bit BGRA BMP-in-ICO (48x48 and 32x32) works cleanly across NSIS, Wine, and Windows.
    let sizes = [32usize, 48usize];
    let mut dibs: Vec<(usize, Vec<u8>)> = Vec::with_capacity(sizes.len());
    for size in sizes {
        let xor_len = size * size * 4;
        let and_stride = size.div_ceil(32) * 4;
        let and_len = and_stride * size;
        let mut dib = Vec::with_capacity(40 + xor_len + and_len);
        dib.extend_from_slice(&40u32.to_le_bytes()); // BITMAPINFOHEADER
        dib.extend_from_slice(&(size as i32).to_le_bytes());
        dib.extend_from_slice(&((size * 2) as i32).to_le_bytes()); // XOR + AND height
        dib.extend_from_slice(&1u16.to_le_bytes()); // planes
        dib.extend_from_slice(&32u16.to_le_bytes()); // bpp
        dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        dib.extend_from_slice(&((xor_len + and_len) as u32).to_le_bytes());
        dib.resize(40, 0);
        for y in (0..size).rev() {
            for x in 0..size {
                let [r, g, b, a] = default_icon_pixel(slug, x, y, size);
                dib.extend_from_slice(&[b, g, r, a]);
            }
        }
        dib.resize(40 + xor_len + and_len, 0);
        dibs.push((size, dib));
    }
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(dibs.len() as u16).to_le_bytes());
    let mut offset = 6u32 + 16 * dibs.len() as u32;
    for (size, dib) in &dibs {
        out.push(*size as u8);
        out.push(*size as u8);
        out.push(0);
        out.push(0);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(dib.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += dib.len() as u32;
    }
    for (_, dib) in dibs {
        out.extend_from_slice(&dib);
    }
    out
}

fn write_png_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let mut crc = crc32_update(0xffff_ffff, &kind);
    crc = crc32_update(crc, data);
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn encode_png_ico(png: &[u8], width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(22 + png.len());
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    out.extend_from_slice(&1u16.to_le_bytes()); // count
    out.push(if width >= 256 { 0 } else { width as u8 });
    out.push(if height >= 256 { 0 } else { height as u8 });
    out.push(0); // palette colors
    out.push(0); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // color planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    out.extend_from_slice(&(png.len() as u32).to_le_bytes());
    out.extend_from_slice(&22u32.to_le_bytes()); // image data offset
    out.extend_from_slice(png);
    out
}

fn encode_png_icns(png: &[u8]) -> Vec<u8> {
    // `ic08` is a 256x256 PNG payload supported across modern macOS versions.
    let chunk_len = 8u32 + png.len() as u32;
    let total_len = 8u32 + chunk_len;
    let mut out = Vec::with_capacity(total_len as usize);
    out.extend_from_slice(b"icns");
    out.extend_from_slice(&total_len.to_be_bytes());
    out.extend_from_slice(b"ic08");
    out.extend_from_slice(&chunk_len.to_be_bytes());
    out.extend_from_slice(png);
    out
}

// ---------------------------------------------------------------------------
// Debian `.deb` (`ar` + `ustar` + RFC 1952 `gzip`)
// ---------------------------------------------------------------------------

fn desktop_entry(meta: &AppMeta, exec: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName={}\nComment={}\nExec={exec}\nIcon={}\nCategories={}\nStartupWMClass={}\nX-Slime-App-Id={}\nX-AppImage-Version={}\nTerminal=false\n",
        escape_desktop(&meta.name),
        escape_desktop(&meta.description),
        meta.slug,
        meta.categories,
        meta.slug,
        meta.id,
        meta.version,
    )
}

fn build_deb(out_dir: &Path, meta: &AppMeta, bin: &[u8], icon_png: &[u8], libraries: &Libraries) -> Result<ProducedArtifact, String> {
    let shipped_bin = symbols::maybe_split_elf_bytes(out_dir, &meta.slug, &meta.version, &meta.arch, bin)?;
    let bin = shipped_bin.as_slice();
    let mut staged_libs = Vec::with_capacity(libraries.len());
    let mut library_size = 0u64;
    for (name, path) in libraries {
        let raw = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let shipped = symbols::maybe_split_elf_bytes(out_dir, name, &meta.version, &meta.arch, &raw)?;
        library_size += shipped.len() as u64;
        staged_libs.push((name, shipped));
    }
    let copyright = format!(
        "{}\nPackaged by slime package.\n{}",
        meta.name,
        dependencies::notices_with_project(libraries, meta.project_dir.as_deref())?,
    );
    // When libraries are bundled, the `/usr/bin/<slug>` launcher exports SLIME_DESKTOP_APP_ID;
    // keeping `Exec=` clean preserves compatibility with existing `.desktop` launch contracts.
    let desktop_exec = if libraries.is_empty() {
        format!(
            "env SLIME_DESKTOP_PROMPT=1 SLIME_DESKTOP_APP_ID={} /usr/bin/{}",
            meta.state_id, meta.slug
        )
    } else {
        format!("env SLIME_DESKTOP_PROMPT=1 /usr/bin/{}", meta.slug)
    };
    let desktop = desktop_entry(meta, &desktop_exec);
    let depends = dependencies::debian_depends(bin);
    let depends_line = if depends.is_empty() {
        String::new()
    } else {
        format!("Depends: {}\n", depends.join(", "))
    };
    let installed_bytes = library_size
        + bin.len() as u64
        + icon_png.len() as u64
        + copyright.len() as u64
        + desktop.len() as u64
        + 1024;
    let installed_kb = installed_bytes.div_ceil(1024);
    let control = format!(
        "Package: {}\nVersion: {}\nSection: utils\nPriority: optional\nArchitecture: {}\n{depends_line}Installed-Size: {installed_kb}\nX-Slime-App-Id: {}\nMaintainer: Slime Packager <noreply@localhost>\nDescription: {}\n",
        meta.slug, meta.version, meta.arch, meta.id, meta.description,
    );

    let mut ctrl_tar = TarBuilder::new();
    ctrl_tar.add_file("./control", control.as_bytes(), 0o644)?;
    let ctrl_gz = symbols::gzip_compress(&ctrl_tar.finish())?;

    let mut data_tar = TarBuilder::new();
    data_tar.add_dir("./usr/")?;
    data_tar.add_dir("./usr/bin/")?;
    let command = format!("./usr/bin/{}", meta.slug);
    if libraries.is_empty() {
        data_tar.add_file(&command, bin, 0o755)?;
    } else {
        let lib_dir = format!("/usr/lib/{}", meta.slug);
        data_tar.add_dir("./usr/lib/")?;
        data_tar.add_dir(&format!(".{lib_dir}/"))?;
        data_tar.add_file(&format!(".{lib_dir}/{}", meta.slug), bin, 0o755)?;
        for (name, bytes) in &staged_libs {
            data_tar.add_file(&format!(".{lib_dir}/{name}"), bytes, 0o644)?;
        }
        let launcher = format!(
            "#!/bin/sh\nexport SLIME_DESKTOP_APP_ID=\"{}\"\nexport LD_LIBRARY_PATH=\"{lib_dir}${{LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}}\"\nexec {lib_dir}/{} \"$@\"\n",
            meta.state_id, meta.slug,
        );
        data_tar.add_file(&command, launcher.as_bytes(), 0o755)?;
    }
    data_tar.add_dir("./usr/share/")?;
    data_tar.add_dir("./usr/share/applications/")?;
    data_tar.add_file(
        &format!("./usr/share/applications/{}.desktop", meta.id),
        desktop.as_bytes(),
        0o644,
    )?;
    data_tar.add_dir("./usr/share/icons/")?;
    data_tar.add_dir("./usr/share/icons/hicolor/")?;
    data_tar.add_dir("./usr/share/icons/hicolor/256x256/")?;
    data_tar.add_dir("./usr/share/icons/hicolor/256x256/apps/")?;
    data_tar.add_file(
        &format!("./usr/share/icons/hicolor/256x256/apps/{}.png", meta.slug),
        icon_png,
        0o644,
    )?;
    data_tar.add_dir("./usr/share/doc/")?;
    data_tar.add_dir(&format!("./usr/share/doc/{}/", meta.slug))?;
    data_tar.add_file(
        &format!("./usr/share/doc/{}/copyright", meta.slug),
        copyright.as_bytes(),
        0o644,
    )?;
    let data_gz = symbols::gzip_compress(&data_tar.finish())?;

    let mut ar = Vec::new();
    ar.extend_from_slice(b"!<arch>\n");
    write_ar_member(&mut ar, "debian-binary", b"2.0\n");
    write_ar_member(&mut ar, "control.tar.gz", &ctrl_gz);
    write_ar_member(&mut ar, "data.tar.gz", &data_gz);

    let deb_path = out_dir.join(format!("{}_{}_{}.deb", meta.slug, meta.version, meta.arch));
    fs::write(&deb_path, &ar)
        .map_err(|e| format!("failed to write `{}`: {e}", deb_path.display()))?;
    Ok(ProducedArtifact::new(PackageFormat::Deb, deb_path))
}

// ---------------------------------------------------------------------------
// Linux `AppDir` + `AppImage`
// ---------------------------------------------------------------------------

fn stage_appdir(dir: &Path, meta: &AppMeta, bin: &[u8], icon_png: &[u8], libraries: &Libraries) -> Result<(), String> {
    let _ = fs::remove_dir_all(dir);
    let bin_dir = dir.join("usr/bin");
    let apps_dir = dir.join("usr/share/applications");
    let icons_dir = dir.join("usr/share/icons/hicolor/256x256/apps");
    for d in [&bin_dir, &apps_dir, &icons_dir] {
        fs::create_dir_all(d).map_err(|e| format!("failed to create `{}`: {e}", d.display()))?;
    }
    let bin_path = bin_dir.join(&meta.slug);
    let out_dir = dir.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let shipped_bin = symbols::maybe_split_elf_bytes(out_dir, &meta.slug, &meta.version, &meta.arch, bin)?;
    write_file_mode(&bin_path, &shipped_bin, 0o755)?;
    let notices = dependencies::notices_with_project(libraries, meta.project_dir.as_deref())?;
    if !notices.is_empty() {
        let doc_dir = dir.join("usr/share/doc").join(&meta.slug);
        fs::create_dir_all(&doc_dir).map_err(|e| format!("failed to create documentation directory: {e}"))?;
        fs::write(doc_dir.join("copyright"), notices).map_err(|e| format!("cannot include library notices: {e}"))?;
    }
    let lib_dir = dir.join("usr/lib");
    fs::create_dir_all(&lib_dir).map_err(|e| format!("cannot create {}: {e}", lib_dir.display()))?;
    for (name, path) in libraries {
        let raw = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let shipped = symbols::maybe_split_elf_bytes(out_dir, name, &meta.version, &meta.arch, &raw)?;
        fs::write(lib_dir.join(name), shipped).map_err(|e| format!("cannot stage {}: {e}", path.display()))?;
    }
    let apprun = format!(
        "#!/bin/sh\nHERE=\"$(dirname \"$(readlink -f \"$0\")\")\"\nexport SLIME_DESKTOP_PROMPT=1\nexport SLIME_DESKTOP_APP_ID=\"{}\"\nexport LD_LIBRARY_PATH=\"$HERE/usr/lib${{LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}}\"\nexec \"$HERE/usr/bin/{}\" \"$@\"\n",
        meta.state_id, meta.slug
    );
    write_file_mode(&dir.join("AppRun"), apprun.as_bytes(), 0o755)?;
    let desktop = desktop_entry(meta, &meta.slug);
    fs::write(dir.join(format!("{}.desktop", meta.id)), &desktop)
        .map_err(|e| format!("failed to write AppDir desktop file: {e}"))?;
    fs::write(apps_dir.join(format!("{}.desktop", meta.id)), &desktop)
        .map_err(|e| format!("failed to write AppDir share desktop file: {e}"))?;
    fs::write(dir.join(format!("{}.png", meta.slug)), icon_png)
        .map_err(|e| format!("failed to write AppDir icon: {e}"))?;
    fs::write(dir.join(".DirIcon"), icon_png)
        .map_err(|e| format!("failed to write .DirIcon: {e}"))?;
    fs::write(icons_dir.join(format!("{}.png", meta.slug)), icon_png)
        .map_err(|e| format!("failed to write AppDir hicolor icon: {e}"))?;
    Ok(())
}

fn build_appimage(out_dir: &Path, meta: &AppMeta, bin: &[u8], icon_png: &[u8], libraries: &Libraries) -> Result<ProducedArtifact, String> {
    let appdir = out_dir.join(format!("{}.AppDir", meta.slug));
    stage_appdir(&appdir, meta, bin, icon_png, libraries)?;
    let img_arch = match meta.arch.as_str() {
        "amd64" => "x86_64",
        "arm64" => "aarch64",
        other => other,
    };
    let out_path = out_dir.join(format!("{}-{}-{img_arch}.AppImage", meta.slug, meta.version));

    if let Some(tool) = find_on_path("appimagetool") {
        let status = Command::new(tool)
            .env("ARCH", img_arch)
            .env("APPIMAGE_EXTRACT_AND_RUN", "1")
            .args(["--no-appstream"])
            .arg(&appdir)
            .arg(&out_path)
            .stdout(Stdio::from(std::io::stderr()))
            .status()
            .map_err(|e| format!("failed to run appimagetool: {e}"))?;
        if !status.success() {
            return Err(format!("appimagetool exited with {status}"));
        }
        return Ok(ProducedArtifact::new(PackageFormat::AppImage, out_path));
    }

    if let (Some(mksq), Ok(runtime_path)) = (find_on_path("mksquashfs"), std::env::var("SLIME_APPIMAGE_RUNTIME")) {
        let runtime = fs::read(&runtime_path)
            .map_err(|e| format!("failed to read SLIME_APPIMAGE_RUNTIME `{runtime_path}`: {e}"))?;
        let sqfs_path = out_dir.join(format!(".{}.squashfs", meta.slug));
        let _ = fs::remove_file(&sqfs_path);
        let status = Command::new(mksq)
            .arg(&appdir)
            .arg(&sqfs_path)
            .args(["-root-owned", "-noappend", "-quiet"])
            .stdout(Stdio::from(std::io::stderr()))
            .status()
            .map_err(|e| format!("failed to run mksquashfs: {e}"))?;
        if !status.success() {
            return Err(format!("mksquashfs exited with {status}"));
        }
        let sqfs = fs::read(&sqfs_path)
            .map_err(|e| format!("failed to read squashfs image: {e}"))?;
        let _ = fs::remove_file(&sqfs_path);
        let mut combined = Vec::with_capacity(runtime.len() + sqfs.len());
        combined.extend_from_slice(&runtime);
        combined.extend_from_slice(&sqfs);
        write_file_mode(&out_path, &combined, 0o755)?;
        return Ok(ProducedArtifact::new(PackageFormat::AppImage, out_path));
    }

    Err(format!(
        "AppImage requires `appimagetool` (or `mksquashfs` + `SLIME_APPIMAGE_RUNTIME`); staged `{}` — pass `--format appdir` or `--format deb` if building without appimagetool",
        appdir.display()
    ))
}

// ---------------------------------------------------------------------------
// Windows NSIS Installer
// ---------------------------------------------------------------------------

fn build_nsis(
    out_dir: &Path,
    meta: &AppMeta,
    bin: &[u8],
    ico: &[u8],
    libraries: &Libraries,
) -> Result<ProducedArtifact, String> {
    let stage = out_dir.join(format!(".nsis-{}", meta.slug));
    let _ = fs::remove_dir_all(&stage);
    fs::create_dir_all(&stage)
        .map_err(|e| format!("failed to create `{}`: {e}", stage.display()))?;

    let exe_name = format!("{}.exe", meta.slug);
    fs::write(stage.join(&exe_name), bin)
        .map_err(|e| format!("failed to stage `{exe_name}`: {e}"))?;
    let ico_name = format!("{}.ico", meta.slug);
    fs::write(stage.join(&ico_name), ico)
        .map_err(|e| format!("failed to stage `{ico_name}`: {e}"))?;

    let mut extra_files = Vec::new();
    for (name, source) in libraries {
        reject_ctl(name, "--include")?;
        if name.eq_ignore_ascii_case(&exe_name) || name.eq_ignore_ascii_case(&ico_name)
            || name.eq_ignore_ascii_case("Uninstall.exe") || name.eq_ignore_ascii_case("ThirdPartyNotices.txt")
            || name.eq_ignore_ascii_case(&format!("{}.nsi", meta.slug)) || name.contains(['/', '\\', '*', '?', '"'])
        {
            return Err(format!("invalid or reserved NSIS payload name `{name}`"));
        }
        fs::copy(source, stage.join(name))
            .map_err(|e| format!("failed to stage {}: {e}", source.display()))?;
        extra_files.push(name.clone());
    }

    let notices = dependencies::notices_with_project(libraries, meta.project_dir.as_deref())?;
    let mut extra_bytes = 0u64;
    for name in &extra_files {
        extra_bytes += fs::metadata(stage.join(name)).map(|m| m.len()).unwrap_or(0);
    }
    if !notices.is_empty() {
        let filename = "ThirdPartyNotices.txt";
        fs::write(stage.join(filename), &notices).map_err(|e| format!("cannot include library notices: {e}"))?;
        extra_bytes += notices.len() as u64;
        extra_files.push(filename.to_owned());
    }
    let estimated_kb = ((bin.len() + ico.len()) as u64 + extra_bytes).div_ceil(1024);

    let installer_name = format!("{}-{}-{}-setup.exe", meta.slug, meta.version, meta.arch);
    let installer_path = out_dir.join(&installer_name);
    let rel_out = format!("../{installer_name}");
    let nsi_text = render_nsis_script(meta, &exe_name, &ico_name, &extra_files, &rel_out, estimated_kb);
    let nsi_name = format!("{}.nsi", meta.slug);
    let nsi_path = stage.join(&nsi_name);
    let script_sha256 = slime_pkg::sha256_hex(nsi_text.as_bytes());
    fs::write(&nsi_path, nsi_text)
        .map_err(|e| format!("failed to write `{}`: {e}", nsi_path.display()))?;
    let extras_json = extra_files
        .iter()
        .map(|f| format!("\"{}\"", json_escape(f)))
        .collect::<Vec<_>>()
        .join(",");
    let manifest_json = format!(
        "{{\n  \"schema_version\": 1,\n  \"format\": \"nsis\",\n  \"app_id\": \"{}\",\n  \"state_id\": \"{}\",\n  \"name\": \"{}\",\n  \"version\": \"{}\",\n  \"arch\": \"{}\",\n  \"estimated_kb\": {estimated_kb},\n  \"script\": \"{nsi_name}\",\n  \"executable\": \"{exe_name}\",\n  \"icon\": \"{ico_name}\",\n  \"installer\": \"{installer_name}\",\n  \"installer_sha256\": null,\n  \"extras\": [{extras_json}],\n  \"executable_sha256\": \"{}\",\n  \"script_sha256\": \"{script_sha256}\"\n}}\n",
        json_escape(&meta.id),
        json_escape(&meta.state_id),
        json_escape(&meta.name),
        json_escape(&meta.version),
        json_escape(&meta.arch),
        slime_pkg::sha256_hex(bin),
    );
    let manifest_path = stage.join("manifest.json");
    fs::write(&manifest_path, manifest_json)
        .map_err(|e| format!("failed to write `{}`: {e}", manifest_path.display()))?;

    let makensis = find_on_path("makensis")
        .ok_or_else(|| format!("Windows installer requires `makensis` (NSIS); generated `{}` (manifest `{}`)", nsi_path.display(), manifest_path.display()))?;
    let output = Command::new(makensis)
        .current_dir(&stage)
        .arg(&nsi_name)
        .output()
        .map_err(|e| format!("failed to run makensis: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "makensis failed ({}):\n{}{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(ProducedArtifact::new(PackageFormat::Nsis, installer_path))
}

fn render_nsis_script(
    meta: &AppMeta,
    exe_name: &str,
    ico_name: &str,
    extra_files: &[String],
    out_file: &str,
    estimated_kb: u64,
) -> String {
    let n_name = escape_nsis(&meta.name);
    let win_dir: String = meta
        .name
        .chars()
        .filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        .collect();
    let n_dir = escape_nsis(if win_dir.trim().is_empty() { &meta.slug } else { win_dir.trim() });
    let n_id = escape_nsis(&meta.id);
    let n_state_id = escape_nsis(&meta.state_id);
    let n_ver = escape_nsis(&meta.version);
    let n_vi_ver = win_four_part_version(&meta.version);
    let n_desc = escape_nsis(&meta.description);
    let n_exe = escape_nsis(exe_name);
    let n_ico = escape_nsis(ico_name);
    let n_out = escape_nsis(out_file);
    let mut inst_extras = String::new();
    let mut uninst_extras = String::new();
    for f in extra_files {
        let nf = escape_nsis(f);
        inst_extras.push_str(&format!("  File \"{nf}\"\n"));
        uninst_extras.push_str(&format!("  Delete \"$INSTDIR\\{nf}\"\n"));
    }
    format!(
        r#"Unicode True
!include "MUI2.nsh"

Name "{n_name}"
OutFile "{n_out}"
InstallDir "$LOCALAPPDATA\Programs\{n_dir}"
InstallDirRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{n_id}" "InstallLocation"
RequestExecutionLevel user
SetCompressor /SOLID zlib

VIProductVersion "{n_vi_ver}"
VIAddVersionKey "ProductName" "{n_name}"
VIAddVersionKey "FileDescription" "{n_desc}"
VIAddVersionKey "ProductVersion" "{n_ver}"
VIAddVersionKey "FileVersion" "{n_ver}"

!define MUI_ICON "{n_ico}"
!define MUI_UNICON "{n_ico}"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; Code signing hook (set SLIME_SIGN_CMD or --sign-cmd to sign with your certificate):
; !finalize 'signtool sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 "%1"'

Section "Install"
  SetOutPath "$INSTDIR"
  ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{n_id}" "DisplayVersion"
  StrCmp $0 "" +2 0
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{n_id}" "PreviousVersion" "$0"
  File "{n_exe}"
  File "{n_ico}"
{inst_extras}  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateDirectory "$SMPROGRAMS\{n_dir}"
  CreateShortcut "$SMPROGRAMS\{n_dir}\{n_dir}.lnk" "$INSTDIR\{n_exe}" "--slime-request-desktop" "$INSTDIR\{n_ico}" 0
  CreateShortcut "$SMPROGRAMS\{n_dir}\Uninstall {n_dir}.lnk" "$INSTDIR\Uninstall.exe" "" "$INSTDIR\{n_ico}" 0
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{n_id}" "DisplayName" "{n_name}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{n_id}" "DisplayVersion" "{n_ver}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{n_id}" "Publisher" "Slime"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{n_id}" "Comments" "{n_desc}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{n_id}" "DisplayIcon" "$INSTDIR\{n_ico}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{n_id}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{n_id}" "UninstallString" "$\"$INSTDIR\Uninstall.exe$\""
  WriteRegStr HKCU "Software\Slime\Apps\{n_id}" "StateId" "{n_state_id}"
  WriteRegStr HKCU "Software\Slime\Apps\{n_id}" "InstallLocation" "$INSTDIR"
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{n_id}" "EstimatedSize" {estimated_kb}
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{n_id}" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{n_id}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  Delete "$INSTDIR\{n_exe}"
  Delete "$INSTDIR\{n_ico}"
{uninst_extras}  Delete "$INSTDIR\Uninstall.exe"
  Delete "$SMPROGRAMS\{n_dir}\{n_dir}.lnk"
  Delete "$SMPROGRAMS\{n_dir}\Uninstall {n_dir}.lnk"
  RMDir "$SMPROGRAMS\{n_dir}"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\Slime\Apps\{n_id}"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\{n_id}"
SectionEnd
"#
    )
}

// ---------------------------------------------------------------------------
// macOS `.app` bundle (Stage F)
// ---------------------------------------------------------------------------

fn build_macos_app(
    out_dir: &Path,
    meta: &AppMeta,
    source: &Path,
    icns: &[u8],
    includes: &[PathBuf],
    ad_hoc_sign: bool,
) -> Result<ProducedArtifact, String> {
    let app_dir = out_dir.join(format!("{}.app", meta.name));
    let _ = fs::remove_dir_all(&app_dir);
    let macos_dir = app_dir.join("Contents/MacOS");
    let res_dir = app_dir.join("Contents/Resources");
    fs::create_dir_all(&macos_dir)
        .map_err(|e| format!("failed to create `{}`: {e}", macos_dir.display()))?;
    fs::create_dir_all(&res_dir)
        .map_err(|e| format!("failed to create `{}`: {e}", res_dir.display()))?;
    let exe_path = macos_dir.join(&meta.slug);
    let libraries = macos::stage_executable(source, &exe_path, &app_dir.join("Contents/Frameworks"), includes)?;
    let sibling_dsym = PathBuf::from(format!("{}.dSYM", source.display()));
    if cfg!(target_os = "macos") && (sibling_dsym.is_dir() || macos::macho_has_dwarf(&exe_path)) {
        let out_dsym = out_dir
            .join("symbols")
            .join(format!("{}-{}-{}.app.dSYM", meta.slug, meta.version, meta.arch));
        let dsym_src = sibling_dsym.is_dir().then_some(sibling_dsym.as_path());
        let report = symbols::split_macho_symbols(&exe_path, dsym_src, &out_dsym)?;
        if let Some(sidecar) = &report.sidecar_path {
            let archive = out_dir
                .join("symbols")
                .join(format!("{}-{}-{}-symbols.tar.gz", meta.slug, meta.version, meta.arch));
            let _ = symbols::write_symbols_archive(sidecar, &archive)?;
        }
    }
    let mut notices = dependencies::notices_with_project(&libraries, meta.project_dir.as_deref())?;
    if libraries.keys().any(|name| name.starts_with("libSDL3.")) {
        notices.push_str(&macos::accesskit_notices()?);
    }
    if !notices.is_empty() {
        fs::write(res_dir.join("ThirdPartyNotices.txt"), notices).map_err(|e| format!("cannot include library notices: {e}"))?;
    }
    fs::write(res_dir.join(format!("{}.icns", meta.slug)), icns)
        .map_err(|e| format!("failed to write .icns: {e}"))?;
    fs::write(app_dir.join("Contents/PkgInfo"), b"APPL????")
        .map_err(|e| format!("failed to write PkgInfo: {e}"))?;
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>{name}</string>
  <key>CFBundleDisplayName</key><string>{name}</string>
  <key>CFBundleIdentifier</key><string>{id}</string>
  <key>CFBundleExecutable</key><string>{slug}</string>
  <key>CFBundleIconFile</key><string>{slug}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>{ver}</string>
  <key>CFBundleVersion</key><string>{ver}</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSEnvironment</key>
  <dict>
    <key>SLIME_DESKTOP_PROMPT</key><string>1</string>
    <key>SLIME_DESKTOP_APP_ID</key><string>{state_id}</string>
  </dict>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
"#,
        name = escape_xml(&meta.name),
        id = escape_xml(&meta.id),
        slug = escape_xml(&meta.slug),
        ver = escape_xml(&meta.version),
        state_id = escape_xml(&meta.state_id),
    );
    fs::write(app_dir.join("Contents/Info.plist"), plist)
        .map_err(|e| format!("failed to write Info.plist: {e}"))?;
    if ad_hoc_sign && cfg!(target_os = "macos") {
        let out = Command::new("codesign")
            .args(["--force", "--deep", "--sign", "-"])
            .arg(&app_dir)
            .output()
            .map_err(|e| format!("failed to run ad-hoc codesign: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "ad-hoc codesign failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        macos::verify_signature(&app_dir)?;
    }
    Ok(ProducedArtifact::new(PackageFormat::App, app_dir))
}

// ---------------------------------------------------------------------------
// Low-level archive, compression, and escaping helpers
// ---------------------------------------------------------------------------

struct TarBuilder(Vec<u8>);

impl TarBuilder {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn add_dir(&mut self, path: &str) -> Result<(), String> {
        self.write_header(path, 0, 0o755, b'5')
    }

    fn add_file(&mut self, path: &str, data: &[u8], mode: u32) -> Result<(), String> {
        self.write_header(path, data.len(), mode, b'0')?;
        self.0.extend_from_slice(data);
        let rem = data.len() % 512;
        if rem != 0 {
            self.0.resize(self.0.len() + (512 - rem), 0);
        }
        Ok(())
    }

    fn write_header(&mut self, path: &str, size: usize, mode: u32, typeflag: u8) -> Result<(), String> {
        let mut hdr = [0u8; 512];
        let (prefix, name) = split_ustar_path(path)?;
        hdr[..name.len()].copy_from_slice(name.as_bytes());
        write_octal(&mut hdr[100..108], mode as u64);
        write_octal(&mut hdr[108..116], 0);
        write_octal(&mut hdr[116..124], 0);
        write_octal(&mut hdr[124..136], size as u64);
        write_octal(&mut hdr[136..148], 0);
        hdr[148..156].fill(b' ');
        hdr[156] = typeflag;
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        hdr[265..269].copy_from_slice(b"root");
        hdr[297..301].copy_from_slice(b"root");
        if !prefix.is_empty() {
            hdr[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        }
        let chksum: u32 = hdr.iter().map(|&b| u32::from(b)).sum();
        let chk = format!("{chksum:06o}\0 ");
        hdr[148..156].copy_from_slice(chk.as_bytes());
        self.0.extend_from_slice(&hdr);
        Ok(())
    }

    fn finish(mut self) -> Vec<u8> {
        self.0.resize(self.0.len() + 1024, 0);
        self.0
    }
}

fn split_ustar_path(path: &str) -> Result<(&str, &str), String> {
    if path.len() <= 100 {
        return Ok(("", path));
    }
    if let Some(pos) = path.rfind('/') {
        let (prefix, rest) = path.split_at(pos);
        let name = &rest[1..];
        if prefix.len() <= 155 && name.len() <= 100 {
            return Ok((prefix, name));
        }
    }
    Err(format!("archive path too long for ustar header: `{path}`"))
}

fn write_octal(dst: &mut [u8], value: u64) {
    let width = dst.len() - 1;
    let text = format!("{value:0width$o}");
    dst[..width].copy_from_slice(&text.as_bytes()[text.len() - width..]);
    dst[width] = 0;
}

fn write_ar_member(out: &mut Vec<u8>, name: &str, data: &[u8]) {
    let header = format!("{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n", 0, 0, 0, 100644, data.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(b'\n');
    }
}

fn write_stored_deflate_blocks(out: &mut Vec<u8>, data: &[u8]) {
    let chunks = if data.is_empty() { vec![&[][..]] } else { data.chunks(65_535).collect() };
    for (idx, chunk) in chunks.iter().enumerate() {
        out.push(if idx + 1 == chunks.len() { 0x01 } else { 0x00 });
        let len = chunk.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
}

fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 32);
    out.extend_from_slice(&[0x78, 0x01]);
    write_stored_deflate_blocks(&mut out, data);
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    crc
}

fn adler32(data: &[u8]) -> u32 {
    let (mut s1, mut s2) = (1u32, 0u32);
    for &b in data {
        s1 = (s1 + u32::from(b)) % 65_521;
        s2 = (s2 + s1) % 65_521;
    }
    (s2 << 16) | s1
}

fn write_file_mode(path: &Path, data: &[u8], mode: u32) -> Result<(), String> {
    fs::write(path, data).map_err(|e| format!("failed to write `{}`: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(|e| format!("failed to chmod `{}`: {e}", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    Ok(())
}

fn find_on_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    let dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();
    find_in_dirs(&dirs, bin, std::env::consts::EXE_SUFFIX)
}

fn find_in_dirs(dirs: &[PathBuf], bin: &str, exe_suffix: &str) -> Option<PathBuf> {
    for dir in dirs {
        let cand = dir.join(bin);
        if is_executable_file(&cand) {
            return Some(cand);
        }
        if !exe_suffix.is_empty() && Path::new(bin).extension().is_none() {
            let with_ext = dir.join(format!("{bin}{exe_suffix}"));
            if with_ext.is_file() {
                return Some(with_ext);
            }
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.is_file() && fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn escape_desktop(s: &str) -> String {
    s.replace('\\', "\\\\").replace(['\n', '\r'], " ")
}

fn escape_nsis(s: &str) -> String {
    s.replace('$', "$$").replace('"', "$\\\"")
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_metadata_and_escapes_scripts() {
        assert_eq!(make_deb_slug("My Notes!").expect("valid desktop name"), "my-notes");
        assert!(make_deb_slug("x").is_err());
        assert!(validate_app_id("dev.slime.notes").is_ok());
        assert!(validate_app_id("../evil").is_err());
        assert!(validate_app_id("a..b").is_err());
        assert!(validate_version("1.2.3-rc1").is_ok());
        assert!(validate_version("1.0\nEvil: 1").is_err());
        assert_eq!(escape_nsis("A$B\"C"), "A$$B$\\\"C");
        assert_eq!(escape_xml("A&<B>\"C"), "A&amp;&lt;B&gt;&quot;C");
        assert_eq!(sanitize_state_id("dev.slime.notes"), "dev-slime-notes");
        assert_ne!(sanitize_state_id("dev.slime.notes"), sanitize_state_id("dev-slime-notes"));
        assert_ne!(sanitize_state_id("dev.slime.notes"), sanitize_state_id("dev.slime-notes"));
        assert_ne!(sanitize_state_id("dev.slime.notes"), sanitize_state_id(".dev.slime.notes"));
        assert_ne!(sanitize_state_id("dev.slime.notes"), sanitize_state_id("dev..slime.notes"));
        assert_ne!(sanitize_state_id("dev.slime.notes"), sanitize_state_id("dev.slime.notes."));
        assert_ne!(sanitize_state_id("dev.slime.notes"), sanitize_state_id("dev.slime.dispatch"));
        let long_a = format!("dev.slime.{}.notes", "a".repeat(40));
        let long_b = format!("dev.slime.{}.dispatch", "a".repeat(40));
        assert_ne!(sanitize_state_id(&long_a), sanitize_state_id(&long_b));
        assert!(sanitize_state_id(&long_a).len() <= 48);
        assert_eq!(win_four_part_version("0.1.0"), "0.1.0.0");
        assert_eq!(win_four_part_version("1.2.3-rc1"), "1.2.3.0");
    }

    #[test]
    fn desktop_entry_and_nsis_preserve_identity_and_user_docs() {
        let meta = AppMeta {
            name: "Notes".to_owned(),
            slug: "notes".to_owned(),
            id: "dev.slime.notes".to_owned(),
            state_id: sanitize_state_id("dev.slime.notes"),
            version: "0.1.0".to_owned(),
            description: "Notes app".to_owned(),
            categories: "Utility;TextEditor;".to_owned(),
            arch: "amd64".to_owned(),
            project_dir: None,
        };
        let desktop = desktop_entry(&meta, "notes");
        assert!(desktop.contains("StartupWMClass=notes\n"));
        assert!(desktop.contains("X-Slime-App-Id=dev.slime.notes\n"));
        assert!(desktop.contains("X-AppImage-Version=0.1.0\n"));
        let nsi = render_nsis_script(&meta, "notes.exe", "notes.ico", &[], "../notes.exe", 512);
        assert!(nsi.contains("InstallDirRegKey HKCU"));
        assert!(nsi.contains("VIProductVersion \"0.1.0.0\""));
        assert!(nsi.contains("EstimatedSize\" 512"));
        assert!(nsi.contains("PreviousVersion"));
        assert!(!nsi.contains("RMDir /r"));
    }

    #[test]
    fn default_png_ico_icns_have_valid_headers() {
        let png = generate_default_icon_png("notes");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        let ico = encode_png_ico(&png, 256, 256);
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(ico[6], 0); // 256px encoded as 0 in ICO directory
        let icns = encode_png_icns(&png);
        assert_eq!(&icns[..4], b"icns");
        assert_eq!(&icns[8..12], b"ic08");
    }

    #[test]
    fn find_in_dirs_resolves_exe_suffix_and_exec_bit() -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("slime_pkg_find_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir)?;
        let win_bin = dir.join("makensis.exe");
        fs::write(&win_bin, b"MZ")?;
        assert_eq!(find_in_dirs(std::slice::from_ref(&dir), "makensis", ".exe"), Some(win_bin));
        assert_eq!(find_in_dirs(std::slice::from_ref(&dir), "makensis", ""), None);
        #[cfg(unix)]
        {
            let non_exec = dir.join("tool");
            write_file_mode(&non_exec, b"#!/bin/sh\n", 0o644)?;
            assert_eq!(find_in_dirs(std::slice::from_ref(&dir), "tool", ""), None);
            write_file_mode(&non_exec, b"#!/bin/sh\n", 0o755)?;
            assert_eq!(find_in_dirs(std::slice::from_ref(&dir), "tool", ""), Some(non_exec));
        }
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
