//! `slime catalog` command declaration and implementation (Y10).

use std::collections::BTreeSet;
use std::path::PathBuf;

use slime_pkg::{
    build_local_catalog, check_install_eligibility, load_advisory_feed, search_catalog,
    CatalogOptions, CatalogQuery, Edition, TargetKind,
};

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"catalog"##,
    about: r##"Search, inspect, trust-check, and audit the local package catalog"##,
    help: &[
        HelpBlock {
            order: 127,
            text: r##"  catalog <list|search|info|trust|audit> [QUERY|PKG] [--root DIR]... [--registry DIR]
          [--advisories FILE] [--target native|web] [--grant CAP]... [--allow-trusted]
          [--grant-free] [--exclude-trusted] [--exclude-yanked] [--offline] [--json]
                                                 Search, inspect, trust-check & audit offline packages"##,
        },
    ],
    options: &[
        OptionSpec { flags: &[r##"--root"##], value: Some(r##"DIR"##), help: r##"Local package root directory (repeatable)"## },
        OptionSpec { flags: &[r##"--registry"##], value: Some(r##"DIR"##), help: r##"Verified local directory registry"## },
        OptionSpec { flags: &[r##"--advisories"##], value: Some(r##"FILE"##), help: r##"Optional advisory feed JSON file"## },
        OptionSpec { flags: &[r##"--advisory-sig"##], value: Some(r##"FILE"##), help: r##"Optional Ed25519 signature for advisory feed"## },
        OptionSpec { flags: &[r##"--advisory-pubkey"##], value: Some(r##"HEX"##), help: r##"Optional Ed25519 pubkey hex for advisory feed"## },
        OptionSpec { flags: &[r##"--min-seq"##], value: Some(r##"N"##), help: r##"Reject advisory feeds older than sequence N"## },
        OptionSpec { flags: &[r##"--compile-interfaces"##], value: None, help: r##"Type-check packages to measure MIR instruction counts"## },
        OptionSpec { flags: &[r##"--target"##], value: Some(r##"TARGET"##), help: r##"Target filter/host native|web"## },
        OptionSpec { flags: &[r##"--version"##], value: Some(r##"VER"##), help: r##"Package version for `catalog trust`"## },
        OptionSpec { flags: &[r##"--grant"##], value: Some(r##"CAP"##), help: r##"Granted capability for `catalog trust` (repeatable)"## },
        OptionSpec { flags: &[r##"--allow-trusted"##], value: None, help: r##"Allow trusted/foreign modules in `catalog trust`"## },
        OptionSpec { flags: &[r##"--allow-host-tools"##], value: Some(r##"CSV"##), help: r##"Allowed host build tools (comma-separated)"## },
        OptionSpec { flags: &[r##"--allow-links"##], value: Some(r##"CSV"##), help: r##"Allowed native link libraries (comma-separated)"## },
        OptionSpec { flags: &[r##"--grant-free"##], value: None, help: r##"Filter search hits to grant-free packages"## },
        OptionSpec { flags: &[r##"--exclude-trusted"##], value: None, help: r##"Exclude trusted/foreign packages from search"## },
        OptionSpec { flags: &[r##"--max-caps"##], value: Some(r##"CSV"##), help: r##"Allow only listed capabilities in search"## },
        OptionSpec { flags: &[r##"--license"##], value: Some(r##"SPDX"##), help: r##"Filter search hits by exact declared license"## },
        OptionSpec { flags: &[r##"--edition"##], value: Some(r##"ED"##), help: r##"Filter search hits by language edition"## },
        OptionSpec { flags: &[r##"--exclude-yanked"##], value: None, help: r##"Exclude yanked registry versions from search"## },
        OptionSpec { flags: &[r##"--exclude-blocking-advisories"##], value: None, help: r##"Exclude packages with high/critical advisories"## },
        OptionSpec { flags: &[r##"--offline"##], value: None, help: r##"Reject remote URLs and stay strictly offline"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON output"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,registry_status,entries,failures" },
    agent: None,
    run,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Subcmd {
    List,
    Search,
    Info,
    Trust,
    Audit,
}

struct CatalogArgs {
    sub: Subcmd,
    positional: Option<String>,
    roots: Vec<PathBuf>,
    registry: Option<PathBuf>,
    advisories: Option<PathBuf>,
    advisory_sig: Option<PathBuf>,
    advisory_pubkey: Option<String>,
    min_seq: Option<u64>,
    compile_interfaces: bool,
    target: Option<TargetKind>,
    version: Option<String>,
    grants: BTreeSet<String>,
    allow_trusted: bool,
    allow_host_tools: BTreeSet<String>,
    allow_links: BTreeSet<String>,
    grant_free: bool,
    exclude_trusted: bool,
    max_caps: Option<BTreeSet<String>>,
    license: Option<String>,
    edition: Option<Edition>,
    exclude_yanked: bool,
    exclude_blocking_advisories: bool,
    json: bool,
}

fn has_url_scheme(val: &str) -> bool {
    let s = val.trim_start();
    let Some(colon) = s.find("://") else {
        return false;
    };
    let mut chars = s[..colon].chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn reject_remote(val: &str, flag: &str) -> Result<(), String> {
    if has_url_scheme(val) {
        return Err(format!("`{flag}` must be a local path (`slime catalog` is offline; got `{val}`)"));
    }
    Ok(())
}

fn parse_target(s: &str) -> Result<TargetKind, String> {
    match s {
        "native" => Ok(TargetKind::Native),
        "web" => Ok(TargetKind::Web),
        other => Err(format!("invalid --target `{other}` (expected native or web)")),
    }
}

fn parse_edition(s: &str) -> Result<Edition, String> {
    match s {
        "0.4" | "2026" => Ok(Edition::V04),
        "0.5" => Ok(Edition::V05),
        other => Err(format!("invalid --edition `{other}` (expected 0.4 or 0.5)")),
    }
}

fn parse_csv_set(csv: &str) -> BTreeSet<String> {
    csv.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn parse_catalog(args: &[String]) -> Result<CatalogArgs, String> {
    let Some(first) = args.first().map(String::as_str) else {
        return Err("usage: slime catalog <list|search|info|trust|audit> [QUERY|PKG] [OPTIONS]".to_owned());
    };
    let sub = match first {
        "list" => Subcmd::List,
        "search" => Subcmd::Search,
        "info" => Subcmd::Info,
        "trust" => Subcmd::Trust,
        "audit" => Subcmd::Audit,
        other => return Err(format!("unknown `slime catalog` subcommand `{other}` (expected list|search|info|trust|audit)")),
    };
    let mut positional = None;
    let mut roots = Vec::new();
    let mut registry = None;
    let mut advisories = None;
    let mut advisory_sig = None;
    let mut advisory_pubkey = None;
    let mut min_seq = None;
    let mut compile_interfaces = false;
    let mut target = None;
    let mut version = None;
    let mut grants = BTreeSet::new();
    let mut allow_trusted = false;
    let mut allow_host_tools = BTreeSet::new();
    let mut allow_links = BTreeSet::new();
    let mut grant_free = false;
    let mut exclude_trusted = false;
    let mut max_caps = None;
    let mut license = None;
    let mut edition = None;
    let mut exclude_yanked = false;
    let mut exclude_blocking_advisories = false;
    let mut json = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                let v = next_arg(args, &mut i, "--root")?;
                reject_remote(&v, "--root")?;
                roots.push(PathBuf::from(v));
            }
            "--registry" => {
                let v = next_arg(args, &mut i, "--registry")?;
                reject_remote(&v, "--registry")?;
                registry = Some(PathBuf::from(v));
            }
            "--advisories" => {
                let v = next_arg(args, &mut i, "--advisories")?;
                reject_remote(&v, "--advisories")?;
                advisories = Some(PathBuf::from(v));
            }
            "--advisory-sig" => {
                let v = next_arg(args, &mut i, "--advisory-sig")?;
                reject_remote(&v, "--advisory-sig")?;
                advisory_sig = Some(PathBuf::from(v));
            }
            "--advisory-pubkey" => advisory_pubkey = Some(next_arg(args, &mut i, "--advisory-pubkey")?),
            "--min-seq" => {
                let raw = next_arg(args, &mut i, "--min-seq")?;
                min_seq = Some(
                    raw.parse::<u64>()
                        .map_err(|_| format!("invalid --min-seq `{raw}` (expected non-negative integer)"))?,
                );
            }
            "--compile-interfaces" => compile_interfaces = true,
            "--target" => target = Some(parse_target(&next_arg(args, &mut i, "--target")?)?),
            "--version" => version = Some(next_arg(args, &mut i, "--version")?),
            "--grant" => {
                grants.insert(next_arg(args, &mut i, "--grant")?);
            }
            "--allow-trusted" => allow_trusted = true,
            "--allow-host-tools" => allow_host_tools.extend(parse_csv_set(&next_arg(args, &mut i, "--allow-host-tools")?)),
            "--allow-links" => allow_links.extend(parse_csv_set(&next_arg(args, &mut i, "--allow-links")?)),
            "--grant-free" => grant_free = true,
            "--exclude-trusted" => exclude_trusted = true,
            "--max-caps" => {
                max_caps = Some(parse_csv_set(&next_arg(args, &mut i, "--max-caps")?));
            }
            "--license" => license = Some(next_arg(args, &mut i, "--license")?),
            "--edition" => edition = Some(parse_edition(&next_arg(args, &mut i, "--edition")?)?),
            "--exclude-yanked" => exclude_yanked = true,
            "--exclude-blocking-advisories" => exclude_blocking_advisories = true,
            "--offline" => {}
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime catalog`")),
            pos => {
                if positional.is_some() {
                    return Err(format!("unexpected extra argument `{pos}` for `slime catalog`"));
                }
                positional = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    if matches!(sub, Subcmd::Search | Subcmd::Info | Subcmd::Trust) && positional.is_none() {
        return Err(format!("`slime catalog {first}` requires a query or package name"));
    }
    if matches!(sub, Subcmd::List | Subcmd::Audit) && positional.is_some() {
        return Err(format!("`slime catalog {first}` does not accept a positional argument"));
    }
    if advisories.is_none() && (advisory_sig.is_some() || advisory_pubkey.is_some()) {
        return Err("`--advisory-sig` and `--advisory-pubkey` require `--advisories FILE`".to_owned());
    }
    if roots.is_empty() && registry.is_none() {
        let default_pkgs = PathBuf::from("packages");
        roots.push(if default_pkgs.is_dir() { default_pkgs } else { PathBuf::from(".") });
    }
    Ok(CatalogArgs {
        sub,
        positional,
        roots,
        registry,
        advisories,
        advisory_sig,
        advisory_pubkey,
        min_seq,
        compile_interfaces,
        target,
        version,
        grants,
        allow_trusted,
        allow_host_tools,
        allow_links,
        grant_free,
        exclude_trusted,
        max_caps,
        license,
        edition,
        exclude_yanked,
        exclude_blocking_advisories,
        json,
    })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_catalog(args).map_err(CliError::usage)?;
    let advisory_feed = match &a.advisories {
        Some(path) => Some(
            load_advisory_feed(
                path,
                a.advisory_sig.as_deref(),
                a.advisory_pubkey.as_deref(),
                a.min_seq,
            )
                .map_err(CliError::runtime)?,
        ),
        None => None,
    };
    let catalog = build_local_catalog(&CatalogOptions {
        roots: a.roots,
        registry: a.registry,
        advisory_feed,
        compile_interfaces: a.compile_interfaces,
        host_target: a.target.unwrap_or(TargetKind::Native),
    })
    .map_err(CliError::runtime)?;

    match a.sub {
        Subcmd::List => {
            if a.json {
                println!("{}", catalog.to_json());
            } else {
                print!("{}", catalog.to_human());
            }
            Ok(0)
        }
        Subcmd::Search => {
            let hits = search_catalog(
                &catalog,
                &CatalogQuery {
                    text: a.positional.unwrap_or_default(),
                    target: a.target,
                    grant_free_only: a.grant_free,
                    exclude_trusted: a.exclude_trusted,
                    max_capabilities: a.max_caps,
                    license: a.license,
                    edition: a.edition,
                    exclude_yanked: a.exclude_yanked,
                    exclude_blocking_advisories: a.exclude_blocking_advisories,
                },
            );
            if a.json {
                let items: Vec<String> = hits.iter().map(|h| h.to_json()).collect();
                println!(r#"{{"schema_version":1,"hits":[{}]}}"#, items.join(","));
            } else if hits.is_empty() {
                println!("no matching packages");
            } else {
                for h in &hits {
                    println!(
                        "{}@{} (score={}, target_ok={}, reasons=[{}])",
                        h.name,
                        h.version,
                        h.score,
                        h.supported_on_target,
                        h.reasons.join("; ")
                    );
                }
            }
            Ok(0)
        }
        Subcmd::Info => {
            let name = a.positional.unwrap_or_default();
            let entry = catalog
                .entries
                .iter()
                .find(|e| e.name == name)
                .ok_or_else(|| CliError::runtime(format!("package `{name}` not found in catalog")))?;
            if a.json {
                println!("{}", entry.to_json());
            } else {
                print!("{}", entry.to_human());
            }
            Ok(0)
        }
        Subcmd::Trust => {
            let name = a.positional.unwrap_or_default();
            let entry = catalog
                .entries
                .iter()
                .find(|e| e.name == name)
                .ok_or_else(|| CliError::runtime(format!("package `{name}` not found in catalog")))?;
            let pre = check_install_eligibility(
                entry,
                a.target.unwrap_or(TargetKind::Native),
                a.version.as_deref(),
                &a.grants,
                a.allow_trusted,
                &a.allow_host_tools,
                Some(&a.allow_links),
            );
            if a.json {
                println!("{}", pre.to_json());
            } else {
                print!("{}", pre.to_human());
            }
            Ok(if pre.allowed { 0 } else { 1 })
        }
        Subcmd::Audit => {
            let mut blocked = 0usize;
            let mut reports = Vec::new();
            for entry in &catalog.entries {
                let pre = check_install_eligibility(
                    entry,
                    a.target.unwrap_or(TargetKind::Native),
                    a.version.as_deref(),
                    &a.grants,
                    a.allow_trusted,
                    &a.allow_host_tools,
                    Some(&a.allow_links),
                );
                if !pre.allowed {
                    blocked += 1;
                }
                reports.push(pre);
            }
            let failed_pkgs = catalog.failures.len();
            if a.json {
                let items: Vec<String> = reports.iter().map(|r| r.to_json()).collect();
                println!(
                    r#"{{"schema_version":1,"total":{},"blocked":{blocked},"failures":{failed_pkgs},"packages":[{}]}}"#,
                    reports.len(),
                    items.join(",")
                );
            } else {
                println!(
                    "catalog audit: {} package(s), {blocked} blocked, {failed_pkgs} failure(s)",
                    reports.len()
                );
                for r in &reports {
                    print!("{}", r.to_human());
                }
            }
            Ok(if blocked == 0 && failed_pkgs == 0 { 0 } else { 1 })
        }
    }
}
