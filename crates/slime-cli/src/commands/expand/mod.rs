//! `slime expand` command declaration and implementation (`L08`).

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"expand"##,
    about: r##"Expand @derive_fn derivations into standalone formatted Slime source"##,
    help: &[
        HelpBlock {
            order: 34,
            text: r##"  expand <file> [--target native|web] [--origins] [--sizes] [--json] [--out FILE]
                                                 Expand @derive_fn derivations into standalone source"##,
        },
    ],
    options: &[
        OptionSpec { flags: &[r##"--target"##], value: Some(r##"native|web"##), help: r##"Target pointer width (native=64, web=32)"## },
        OptionSpec { flags: &[r##"--origins"##], value: None, help: r##"Include origin map entries"## },
        OptionSpec { flags: &[r##"--sizes"##], value: None, help: r##"Include expansion size and cache stats"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON output with source, origins, and sizes"## },
        OptionSpec { flags: &[r##"--out"##], value: Some(r##"FILE"##), help: r##"Write expanded source to FILE"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "source,expanded,origins,stats" },
    agent: None,
    run,
};

struct ExpandArgs {
    file: String,
    target: String,
    origins: bool,
    sizes: bool,
    json: bool,
    out: Option<String>,
}

fn parse_expand(args: &[String]) -> Result<ExpandArgs, String> {
    let mut file = None;
    let mut target = "native".to_owned();
    let mut origins = false;
    let mut sizes = false;
    let mut json = false;
    let mut out = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--target" => {
                target = next_arg(args, &mut i, "--target")?;
                if !matches!(target.as_str(), "native" | "web" | "wasm" | "wasm32") {
                    return Err(format!("unknown target `{target}` (expected native|web)"));
                }
            }
            "--origins" => origins = true,
            "--sizes" => sizes = true,
            "--json" => json = true,
            "--out" => out = Some(next_arg(args, &mut i, "--out")?),
            f if f.starts_with('-') => {
                return Err(format!("unknown option `{f}` for `slime expand`"));
            }
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    Ok(ExpandArgs {
        file: file.ok_or_else(|| "missing <file> for `slime expand`".to_owned())?,
        target,
        origins,
        sizes,
        json,
        out,
    })
}

fn format_expand_json(res: &slime_lower::expand::ExpandedSource) -> String {
    let mut origins_json = Vec::with_capacity(res.origins.len());
    for o in &res.origins {
        let field_json = match (&o.field_name, o.field_span) {
            (Some(name), Some(sp)) => format!(
                r#"{{"name":"{}","start":{},"end":{}}}"#,
                json_escape(name),
                sp.start,
                sp.end
            ),
            _ => "null".to_owned(),
        };
        origins_json.push(format!(
            r#"{{"derive":"{}","target":"{}","item":"{}","decl_span":[{},{}],"attr_span":[{},{}],"field":{field_json},"expanded_span":[{},{}],"depth":{},"steps":{},"memory_bytes":{},"output_bytes":{},"cache_key":"{}","cache_hit":{}}}"#,
            json_escape(&o.derive_name),
            json_escape(&o.target_type),
            json_escape(&o.generated_item),
            o.decl_span.start,
            o.decl_span.end,
            o.attr_span.start,
            o.attr_span.end,
            o.expanded_start,
            o.expanded_end,
            o.depth,
            o.steps,
            o.memory_bytes,
            o.output_bytes,
            json_escape(&o.cache_key),
            o.cache_hit,
        ));
    }
    let s = &res.stats;
    format!(
        r#"{{"expanded":{},"source":"{}","origins":[{}],"stats":{{"evaluations":{},"cache_hits":{},"total_steps":{},"peak_memory_bytes":{},"max_depth":{},"total_output_bytes":{},"expanded_items":{}}}}}"#,
        res.expanded,
        json_escape(&res.source),
        origins_json.join(","),
        s.evaluations,
        s.cache_hits,
        s.total_steps,
        s.peak_memory_bytes,
        s.max_depth,
        s.total_output_bytes,
        s.expanded_items,
    )
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let parsed = parse_expand(args).map_err(CliError::usage)?;
    let source = read_source(&parsed.file).map_err(CliError::runtime)?;
    let manifest_info = Manifest::for_source(Path::new(&parsed.file)).map_err(CliError::runtime)?;
    let edition = manifest_info
        .as_ref()
        .and_then(|(_, m)| m.package.as_ref())
        .map(|p| p.edition)
        .unwrap_or(slime_syntax::Edition::V05);
    let embed_root = manifest_info.as_ref().map(|(dir, _)| dir.as_path());
    let declared_resources = manifest_info.as_ref().map(|(_, m)| {
        m.resources
            .iter()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect::<std::collections::BTreeSet<_>>()
    });
    let width = match parsed.target.as_str() {
        "web" | "wasm" | "wasm32" => slime_check::PointerWidth::W32,
        _ => slime_check::PointerWidth::W64,
    };
    let expanded = slime_lower::expand::expand_source(
        &source,
        width,
        edition,
        embed_root,
        declared_resources.as_ref(),
        slime_lower::comptime_eval::ComptimeLimits::default(),
    )
    .map_err(|diags| {
        eprint!("{}", render_diags(&parsed.file, &source, &diags, parsed.json));
        CliError::runtime("expand failed")
    })?;
    if let Some(out_path) = &parsed.out {
        fs::write(out_path, &expanded.source)
            .map_err(|e| CliError::runtime(format!("failed to write {out_path}: {e}")))?;
    }
    if parsed.json {
        println!("{}", format_expand_json(&expanded));
    } else {
        if parsed.out.is_none() {
            print!("{}", expanded.source);
        }
        if parsed.origins {
            for o in &expanded.origins {
                eprintln!(
                    "origin: derive({}) on {} -> {} (decl {}..{}, out {}..{}, depth {}, {} B, cache_hit={})",
                    o.derive_name,
                    o.target_type,
                    o.generated_item,
                    o.decl_span.start,
                    o.decl_span.end,
                    o.expanded_start,
                    o.expanded_end,
                    o.depth,
                    o.output_bytes,
                    o.cache_hit,
                );
            }
        }
        if parsed.sizes {
            let s = &expanded.stats;
            eprintln!(
                "sizes: items={} bytes={} evaluations={} cache_hits={} steps={} peak_mem={}B max_depth={}",
                s.expanded_items,
                s.total_output_bytes,
                s.evaluations,
                s.cache_hits,
                s.total_steps,
                s.peak_memory_bytes,
                s.max_depth,
            );
        }
    }
    Ok(0)
}
