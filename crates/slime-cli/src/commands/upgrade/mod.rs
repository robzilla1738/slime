//! `slime upgrade` command declaration and implementation.
//!
//! Offline-first advisory check against a machine-readable security feed
//! (`docs/security/advisories/index.json` by default), with optional detached
//! Ed25519 signature verification and `--min-seq` anti-rollback enforcement,
//! plus offline signed release manifest + SHA-256 self-update verification
//! matching `tools/redteam/sign_release.py` (`slime-release-sig-v1`).

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use slime_lsp::json::{parse_json, JsonValue};

use crate::cli::*;

const RELEASE_DOMAIN: &str = "slime-release-sig-v1";

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"upgrade"##,
    about: r##"Check toolchain and lockfile against a signed security advisory feed"##,
    help: &[
        HelpBlock {
            order: 129,
            text: r##"  upgrade [<dir>] [--advisories FILE] [--advisory-sig FILE] [--advisory-pubkey HEX] [--min-seq N]
                  [--manifest FILE --manifest-sig FILE --manifest-pubkey HEX] [--artifact FILE]
                  [--tag TAG] [--current-version VER] [--check] [--json]
                                                 Check advisories or verify a signed offline release manifest"##,
        },
    ],
    options: &[
        OptionSpec { flags: &[r##"--advisories"##], value: Some(r##"FILE"##), help: r##"Advisory feed JSON (default: docs/security/advisories/index.json)"## },
        OptionSpec { flags: &[r##"--advisory-sig"##], value: Some(r##"FILE"##), help: r##"Detached Ed25519 signature envelope JSON"## },
        OptionSpec { flags: &[r##"--advisory-pubkey"##], value: Some(r##"HEX"##), help: r##"Pinned 32-byte Ed25519 public key (64 hex chars)"## },
        OptionSpec { flags: &[r##"--min-seq"##], value: Some(r##"N"##), help: r##"Reject advisory feeds or manifests older than sequence N"## },
        OptionSpec { flags: &[r##"--manifest"##], value: Some(r##"FILE"##), help: r##"Release manifest JSON (schema_version=1) for offline self-update verify"## },
        OptionSpec { flags: &[r##"--manifest-sig"##], value: Some(r##"FILE"##), help: r##"Detached Ed25519 release signature envelope JSON"## },
        OptionSpec { flags: &[r##"--manifest-pubkey"##], value: Some(r##"HEX"##), help: r##"Pinned 32-byte Ed25519 release public key (64 hex chars)"## },
        OptionSpec { flags: &[r##"--artifact"##], value: Some(r##"FILE"##), help: r##"Verify a local update artifact's exact size and SHA-256 against the manifest"## },
        OptionSpec { flags: &[r##"--tag"##], value: Some(r##"TAG"##), help: r##"Require the signed release manifest to match TAG"## },
        OptionSpec { flags: &[r##"--current-version"##], value: Some(r##"VER"##), help: r##"Override current version for anti-downgrade check"## },
        OptionSpec { flags: &[r##"--check"##], value: None, help: r##"Exit 1 when any high/critical advisory matches or update verify fails"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag {
        flag: "--json",
        schema: "schema_version,feed_seq,feed_sha256,signature_verified,verified_pubkey,compiler_version,packages_checked,blocking,matches",
    },
    agent: None,
    run,
};

struct UpgradeFeedArgs {
    dir: Option<String>,
    advisories: Option<String>,
    sig: Option<String>,
    pubkey: Option<String>,
    min_seq: Option<u64>,
    manifest: Option<String>,
    manifest_sig: Option<String>,
    manifest_pubkey: Option<String>,
    artifact: Option<String>,
    tag: Option<String>,
    current_version: Option<String>,
    check: bool,
    json: bool,
}

fn next_val(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| format!("`{flag}` requires a value"))
}

fn parse_args(args: &[String]) -> Result<UpgradeFeedArgs, String> {
    let mut dir = None;
    let mut advisories = None;
    let mut sig = None;
    let mut pubkey = None;
    let mut min_seq = None;
    let mut manifest = None;
    let mut manifest_sig = None;
    let mut manifest_pubkey = None;
    let mut artifact = None;
    let mut tag = None;
    let mut current_version = None;
    let mut check = false;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--advisories" => advisories = Some(next_val(args, &mut i, "--advisories")?),
            "--advisory-sig" => sig = Some(next_val(args, &mut i, "--advisory-sig")?),
            "--advisory-pubkey" => pubkey = Some(next_val(args, &mut i, "--advisory-pubkey")?),
            "--manifest" => manifest = Some(next_val(args, &mut i, "--manifest")?),
            "--manifest-sig" => manifest_sig = Some(next_val(args, &mut i, "--manifest-sig")?),
            "--manifest-pubkey" => manifest_pubkey = Some(next_val(args, &mut i, "--manifest-pubkey")?),
            "--artifact" => artifact = Some(next_val(args, &mut i, "--artifact")?),
            "--tag" => tag = Some(next_val(args, &mut i, "--tag")?),
            "--current-version" => current_version = Some(next_val(args, &mut i, "--current-version")?),
            "--min-seq" => {
                let raw = next_val(args, &mut i, "--min-seq")?;
                min_seq = Some(
                    raw.parse::<u64>()
                        .map_err(|_| format!("invalid `--min-seq` value `{raw}`"))?,
                );
            }
            "--check" => check = true,
            "--json" => json = true,
            f if f.starts_with('-') => {
                return Err(format!("unknown option `{f}` for `slime upgrade`"));
            }
            p => {
                if dir.is_some() {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                dir = Some(p.to_owned());
            }
        }
        i += 1;
    }
    Ok(UpgradeFeedArgs {
        dir,
        advisories,
        sig,
        pubkey,
        min_seq,
        manifest,
        manifest_sig,
        manifest_pubkey,
        artifact,
        tag,
        current_version,
        check,
        json,
    })
}

fn parse_release_version(raw: &str) -> Result<(u64, u64, u64, Option<String>), String> {
    let trimmed = raw.strip_prefix('v').unwrap_or(raw);
    let no_build = trimmed.split('+').next().unwrap_or(trimmed);
    let (core, pre) = match no_build.split_once('-') {
        Some((c, p)) if !p.is_empty() => (c, Some(p.to_owned())),
        Some(_) => return Err(format!("invalid release version `{raw}`")),
        None => (no_build, None),
    };
    let mut parts = core.split('.');
    let major = parts
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(|| format!("invalid release version `{raw}`"))?;
    let minor = parts
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(|| format!("invalid release version `{raw}`"))?;
    let patch = parts
        .next()
        .map(|s| s.parse::<u64>().map_err(|_| format!("invalid release version `{raw}`")))
        .transpose()?
        .unwrap_or(0);
    if parts.next().is_some() {
        return Err(format!("invalid release version `{raw}`"));
    }
    Ok((major, minor, patch, pre))
}

fn cmp_release_versions(a: &str, b: &str) -> Result<std::cmp::Ordering, String> {
    use std::cmp::Ordering;
    let (am, an, ap, apre) = parse_release_version(a)?;
    let (bm, bn, bp, bpre) = parse_release_version(b)?;
    let base = (am, an, ap).cmp(&(bm, bn, bp));
    if base != Ordering::Equal {
        return Ok(base);
    }
    Ok(match (apre, bpre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => {
            let mut xi = x.split('.');
            let mut yi = y.split('.');
            loop {
                match (xi.next(), yi.next()) {
                    (None, None) => break Ordering::Equal,
                    (None, Some(_)) => break Ordering::Less,
                    (Some(_), None) => break Ordering::Greater,
                    (Some(xs), Some(ys)) => {
                        let ord = match (xs.parse::<u64>(), ys.parse::<u64>()) {
                            (Ok(xn), Ok(yn)) => xn.cmp(&yn),
                            (Ok(_), Err(_)) => Ordering::Less,
                            (Err(_), Ok(_)) => Ordering::Greater,
                            (Err(_), Err(_)) => xs.cmp(ys),
                        };
                        if ord != Ordering::Equal {
                            break ord;
                        }
                    }
                }
            }
        }
    })
}

fn validate_asset_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.bytes().any(|b| b < 0x20 || b == 0x7F)
    {
        return Err(format!("unsafe asset name `{name}` in release manifest"));
    }
    Ok(())
}

fn verify_signed_manifest(a: &UpgradeFeedArgs) -> Result<i32, String> {
    let manifest_path = Path::new(a.manifest.as_deref().expect("checked"));
    let sig_path = a
        .manifest_sig
        .as_deref()
        .map(Path::new)
        .ok_or_else(|| "`--manifest` requires `--manifest-sig <file>` (fail-closed)".to_owned())?;
    let expected_pubkey = a
        .manifest_pubkey
        .as_deref()
        .ok_or_else(|| "`--manifest` requires `--manifest-pubkey <hex>` (fail-closed)".to_owned())?;
    let manifest_bytes = fs::read(manifest_path)
        .map_err(|e| format!("failed to read release manifest {}: {e}", manifest_path.display()))?;
    let sig_bytes = fs::read(sig_path)
        .map_err(|e| format!("failed to read signature envelope {}: {e}", sig_path.display()))?;
    let sig_text = std::str::from_utf8(&sig_bytes)
        .map_err(|e| format!("signature envelope is not UTF-8: {e}"))?;
    let manifest_text = std::str::from_utf8(&manifest_bytes)
        .map_err(|e| format!("release manifest is not UTF-8: {e}"))?;
    let env = parse_json(sig_text).map_err(|e| format!("invalid signature envelope JSON: {e}"))?;
    let man = parse_json(manifest_text).map_err(|e| format!("invalid release manifest JSON: {e}"))?;

    if env.get("schema_version").and_then(JsonValue::as_u64) != Some(1) {
        return Err("unsupported release signature envelope schema_version".to_owned());
    }
    if env.get("domain").and_then(JsonValue::as_str) != Some(RELEASE_DOMAIN) {
        return Err(format!("invalid release signature domain (expected `{RELEASE_DOMAIN}`)"));
    }
    let env_tag = env
        .get("tag")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "signature envelope missing string `tag`".to_owned())?;
    let man_tag = man
        .get("tag")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "release manifest missing string `tag`".to_owned())?;
    if man.get("schema_version").and_then(JsonValue::as_u64) != Some(1) {
        return Err("unsupported release manifest schema_version".to_owned());
    }
    if env_tag != man_tag {
        return Err(format!("manifest tag `{man_tag}` does not match signature tag `{env_tag}`"));
    }
    if let Some(want_tag) = a.tag.as_deref() {
        if man_tag != want_tag {
            return Err(format!("release tag mismatch: expected `{want_tag}`, got `{man_tag}`"));
        }
    }
    let manifest_sha256 = slime_pkg::sha256_hex(&manifest_bytes);
    let env_sha = env
        .get("manifest_sha256")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "signature envelope missing `manifest_sha256`".to_owned())?;
    if !env_sha.eq_ignore_ascii_case(&manifest_sha256) {
        return Err(format!(
            "release manifest SHA-256 mismatch: expected `{env_sha}`, got `{manifest_sha256}`"
        ));
    }
    let env_pubkey = env
        .get("ed25519_pubkey")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "signature envelope missing `ed25519_pubkey`".to_owned())?;
    if !env_pubkey.eq_ignore_ascii_case(expected_pubkey) {
        return Err("signature public key does not match pinned `--manifest-pubkey`".to_owned());
    }
    let sig_hex = env
        .get("ed25519_sig")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "signature envelope missing `ed25519_sig`".to_owned())?;
    let pk = slime_pkg::decode_hex_exact::<32>(expected_pubkey)
        .map_err(|e| format!("invalid pinned `--manifest-pubkey`: {e}"))?;
    let sig = slime_pkg::decode_hex_exact::<64>(sig_hex)
        .map_err(|e| format!("invalid release Ed25519 signature: {e}"))?;
    let msg = format!("{RELEASE_DOMAIN}\n{env_tag}\n{manifest_sha256}");
    if !slime_pkg::ed25519_verify(&pk, msg.as_bytes(), &sig) {
        return Err("release manifest Ed25519 signature verification failed".to_owned());
    }

    if let Some(floor) = a.min_seq {
        let seq = man
            .get("seq")
            .and_then(JsonValue::as_u64)
            .ok_or_else(|| "`--min-seq` requires integer `seq` in release manifest".to_owned())?;
        if seq < floor {
            return Err(format!("release manifest rollback rejected: seq {seq} < min_seq {floor}"));
        }
    }
    let current_ver = a.current_version.as_deref().unwrap_or(env!("CARGO_PKG_VERSION"));
    let target_ver = man
        .get("version")
        .and_then(JsonValue::as_str)
        .unwrap_or(man_tag);
    let cmp = cmp_release_versions(target_ver, current_ver)?;
    if cmp == std::cmp::Ordering::Less {
        return Err(format!(
            "release downgrade rejected: manifest version `{target_ver}` < current `{current_ver}`"
        ));
    }

    let assets = man
        .get("assets")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| "release manifest missing `assets` array".to_owned())?;
    let mut verified_artifact = None;
    let mut verified_bytes = None;
    let mut verified_sha = None;
    if let Some(art_raw) = a.artifact.as_deref() {
        let art_path = Path::new(art_raw);
        let art_name = art_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("invalid artifact path `{art_raw}`"))?;
        validate_asset_name(art_name)?;
        let entry = assets
            .iter()
            .find(|item| item.get("name").and_then(JsonValue::as_str) == Some(art_name))
            .ok_or_else(|| format!("artifact `{art_name}` is not listed in signed release manifest"))?;
        let expected_size = entry
            .get("bytes")
            .and_then(JsonValue::as_u64)
            .ok_or_else(|| format!("manifest entry `{art_name}` missing integer `bytes`"))?;
        let expected_sha = entry
            .get("sha256")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| format!("manifest entry `{art_name}` missing string `sha256`"))?;
        let meta = fs::symlink_metadata(art_path)
            .map_err(|e| format!("failed to stat artifact {}: {e}", art_path.display()))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(format!("artifact `{}` must be a regular non-symlink file", art_path.display()));
        }
        let file = File::open(art_path)
            .map_err(|e| format!("failed to open artifact {}: {e}", art_path.display()))?;
        let (actual_size, actual_sha) = slime_pkg::sha256_reader(file)
            .map_err(|e| format!("failed to hash artifact {}: {e}", art_path.display()))?;
        if actual_size != expected_size {
            return Err(format!(
                "artifact `{art_name}` size mismatch: expected {expected_size} B, got {actual_size} B"
            ));
        }
        if !actual_sha.eq_ignore_ascii_case(expected_sha) {
            return Err(format!(
                "artifact `{art_name}` SHA-256 mismatch: expected `{expected_sha}`, got `{actual_sha}`"
            ));
        }
        verified_artifact = Some(art_name.to_owned());
        verified_bytes = Some(actual_size);
        verified_sha = Some(actual_sha);
    } else {
        for item in assets {
            let name = item
                .get("name")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| "manifest asset entry missing string `name`".to_owned())?;
            validate_asset_name(name)?;
        }
    }

    let upgrade_available = cmp == std::cmp::Ordering::Greater;
    if a.json {
        let art_json = verified_artifact
            .as_deref()
            .map_or("null".to_owned(), |s| format!("\"{}\"", crate::commands::json_escape(s)));
        let bytes_json = verified_bytes.map_or("null".to_owned(), |n| n.to_string());
        let sha_json = verified_sha
            .as_deref()
            .map_or("null".to_owned(), |s| format!("\"{s}\""));
        println!(
            "{{\"schema_version\":1,\"ok\":true,\"signature_verified\":true,\"verified_pubkey\":\"{}\",\"tag\":\"{}\",\"manifest_sha256\":\"{manifest_sha256}\",\"current_version\":\"{}\",\"manifest_version\":\"{}\",\"upgrade_available\":{upgrade_available},\"artifact\":{art_json},\"artifact_bytes\":{bytes_json},\"artifact_sha256\":{sha_json},\"assets_listed\":{}}}",
            expected_pubkey.to_ascii_lowercase(),
            crate::commands::json_escape(man_tag),
            crate::commands::json_escape(current_ver),
            crate::commands::json_escape(target_ver),
            assets.len(),
        );
    } else {
        println!(
            "ok: verified signed release `{man_tag}` ({}) — current={current_ver}, manifest={target_ver}, upgrade_available={upgrade_available}",
            &manifest_sha256[..12],
        );
        if let (Some(name), Some(sz), Some(sha)) = (&verified_artifact, verified_bytes, &verified_sha) {
            println!("artifact verified: {name} ({sz} B, sha256={sha})");
        }
    }
    Ok(0)
}

fn default_feed_path() -> Result<PathBuf, String> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(root) = exe.parent().and_then(Path::parent) {
            let bundled = root.join("share/slime/security/advisories/index.json");
            if bundled.is_file() {
                return Ok(bundled);
            }
        }
    }
    let local = PathBuf::from("docs/security/advisories/index.json");
    if local.is_file() {
        return Ok(local);
    }
    Err("no advisory feed found; pass `--advisories <file>` (expected docs/security/advisories/index.json)".to_owned())
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_args(args).map_err(CliError::usage)?;
    if a.manifest.is_some()
        || a.manifest_sig.is_some()
        || a.manifest_pubkey.is_some()
        || a.artifact.is_some()
    {
        if a.manifest.is_none() {
            return Err(CliError::usage(
                "`--manifest-sig`, `--manifest-pubkey`, and `--artifact` require `--manifest <file>`",
            ));
        }
        if a.advisories.is_some() || a.sig.is_some() || a.pubkey.is_some() {
            return Err(CliError::usage(
                "`--manifest` cannot be combined with `--advisories`, `--advisory-sig`, or `--advisory-pubkey`",
            ));
        }
        return verify_signed_manifest(&a).map_err(CliError::runtime);
    }
    let feed_path = match a.advisories {
        Some(p) => PathBuf::from(p),
        None => default_feed_path().map_err(CliError::runtime)?,
    };
    let feed = slime_pkg::load_advisory_feed(
        &feed_path,
        a.sig.as_deref().map(Path::new),
        a.pubkey.as_deref(),
        a.min_seq,
    )
    .map_err(CliError::runtime)?;

    let project_dir = PathBuf::from(a.dir.as_deref().unwrap_or("."));
    let lock_path = project_dir.join("slime.lock");
    let lockfile = if lock_path.is_file() {
        Some(slime_pkg::Lockfile::load(&lock_path).map_err(CliError::runtime)?)
    } else if a.dir.is_some() && !project_dir.is_dir() {
        return Err(CliError::runtime(format!(
            "project directory does not exist: {}",
            project_dir.display()
        )));
    } else {
        None
    };

    let report = slime_pkg::check_advisories(&feed, env!("CARGO_PKG_VERSION"), lockfile.as_ref())
        .map_err(CliError::runtime)?;
    if a.json {
        print!("{}", slime_pkg::format_advisory_json(&report));
    } else {
        print!("{}", slime_pkg::format_advisory_human(&report));
    }
    if a.check && report.has_blocking() {
        Ok(1)
    } else {
        Ok(0)
    }
}
