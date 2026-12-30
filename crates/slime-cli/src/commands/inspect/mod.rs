//! `slime inspect` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"inspect"##,
    about: r##"Inspect draw bindings/shaders or source type layout"##,
    help: &[
        HelpBlock { order: 90, text: r##"  inspect layout <file|pkg> --type NAME [--target native|web] [--json]"## },
        HelpBlock { order: 92, text: r##"  inspect draw <file> [--json]                   Inspect SoA draw bindings & Naga shaders"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--type"##], value: Some(r##"NAME"##), help: r##"Type name for layout inspection"## },
        OptionSpec { flags: &[r##"--target"##], value: Some(r##"native|web"##), help: r##"Layout target"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON output"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "manifest,shaders,upload_100k_bytes | layout JSON" },
    agent: None,
    run,
};

/// `slime inspect draw <file> [--json]`
pub fn cmd_inspect_draw(file: &str, json: bool) -> Result<i32, String> {
    let source = read_source(file)?;
    let gpu_mod = compile_gpu_source(file, &source, json)?;
    let bundle = compile_gpu_module(&gpu_mod, &BackendLimits::default(), &CompileOptions::default())
        .map_err(|e| format!("GPU compile failed: {e}"))?;
    let manifest_json = bundle.manifest.to_json();
    let wgsl_bytes = bundle.shaders.wgsl.len();
    let spv_words = bundle.shaders.spirv_words.len();
    let msl_bytes = bundle.shaders.msl.len();
    let hlsl_bytes = bundle.shaders.hlsl.len();
    let upload_100k = bundle.manifest.logical_vertex_upload_bytes(100_000);

    if json {
        println!(
            "{{\"manifest\":{manifest_json},\"shaders\":{{\"wgsl_bytes\":{wgsl_bytes},\"spirv_words\":{spv_words},\"msl_bytes\":{msl_bytes},\"hlsl_bytes\":{hlsl_bytes}}},\"upload_100k_bytes\":{upload_100k}}}"
        );
    } else {
        println!("Draw Inspection: {} ({file})", bundle.manifest.module_name);
        println!(
            "  Shaders: WGSL {wgsl_bytes} B | SPIR-V {spv_words} words | MSL {msl_bytes} B | HLSL {hlsl_bytes} B"
        );
        println!(
            "  Active vertex row stride: {} B ({:.2} MB per 100k instances)",
            bundle.manifest.active_vertex_row_bytes(),
            upload_100k as f64 / 1_000_000.0
        );
        for u in &bundle.manifest.uniforms {
            println!(
                "  @uniform {} (@group({}) @binding({})): {} B (align {})",
                u.name, u.group, u.binding, u.byte_size, u.align
            );
        }
        for c in &bundle.manifest.vertex_columns {
            let state = if c.active { "active" } else { "PRUNED" };
            let loc = c
                .location
                .map(|l| format!("@location({l})"))
                .unwrap_or_else(|| "-".to_owned());
            println!(
                "  SoA {}.{} [{state}] {loc} {} ({} B)",
                c.table_name,
                c.column_name,
                c.format.unwrap_or("-"),
                c.stride_bytes
            );
        }
    }
    Ok(0)
}

enum InspectArgs {
    Layout { file: String, name: String, target: String, json: bool },
    Draw { file: String, json: bool },
}

fn parse_inspect(args: &[String]) -> Result<InspectArgs, String> {
    let Some(kind) = args.first() else {
        return Err("missing inspect subcommand (expected `draw` or `layout`)".to_owned());
    };
    if kind == "layout" {
        let (mut file, mut name, mut target, mut json)=(None,None,String::from("native"),false);
        let mut i=1;
        while i<args.len() {
            match args[i].as_str() {
                "--type"=>name=Some(next_arg(args,&mut i,"--type")?),
                "--target"=>target=next_arg(args,&mut i,"--target")?,
                "--json"=>json=true,
                path if !path.starts_with('-') && file.is_none()=>file=Some(path.to_owned()),
                bad=>return Err(format!("unexpected layout argument `{bad}`")),
            }
            i+=1;
        }
        return Ok(InspectArgs::Layout{file:file.ok_or("missing file")?, name:name.ok_or("missing --type")?,target,json});
    }
    if kind != "draw" {
        return Err(format!("unknown inspect target `{kind}` (expected `draw` or `layout`)"));
    }
    let mut file = None;
    let mut json = false;
    for a in &args[1..] {
        match a.as_str() {
            "--json" => json = true,
            f if f.starts_with('-') => {
                return Err(format!("unknown option `{f}` for `slime inspect draw`"));
            }
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
    }
    Ok(InspectArgs::Draw {
        file: file.ok_or_else(|| "missing <file> for `slime inspect draw`".to_owned())?,
        json,
    })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    use slime_db::costs::Program;
    match parse_inspect(args).map_err(CliError::usage)? {
        InspectArgs::Layout { file, name, target, json } => Program::load(&file, None, &target)
            .and_then(|p| p.layout(&name, json))
            .map(|report| { println!("{report}"); 0 })
            .map_err(CliError::runtime),
        InspectArgs::Draw { file, json } => cmd_inspect_draw(&file, json).map_err(CliError::runtime),
    }
}
