//! Exercise WebGL2 translation and reflected host bindings from Slime source.
use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions, CompiledGpuBundle};
use slime_lower::compile_to_gpu;
use slime_lsp::json::{parse_json, JsonValue};
use std::{fs, process::Command};

const DRAW: &str = r#"
@copy
struct Varying {
    @builtin(position) position: vec4,
    @location(0) uv: vec2,
}

@gpu(vertex)
pub fn project(@location(0) p: vec4) -> Varying {
    Varying { position: p, uv: p.xy }
}

@gpu(fragment)
pub fn blit(i: Varying,
    @binding(2, 3) tex: texture2d<f32>,
    @binding(1, 4) edge: sampler) -> @location(0) vec4 {
    tex.sample(edge, i.uv)
}
"#;

fn compile(src: &str) -> CompiledGpuBundle {
    let module = compile_to_gpu("draw", src).expect("lower Slime shaders");
    compile_gpu_module(
        &module,
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .expect("compile shaders")
}

fn array<'a>(value: &'a JsonValue, name: &str) -> &'a [JsonValue] {
    value
        .get(name)
        .and_then(JsonValue::as_array)
        .expect("manifest array")
}

fn string<'a>(value: &'a JsonValue, name: &str) -> &'a str {
    value
        .get(name)
        .and_then(JsonValue::as_str)
        .expect("manifest string")
}

#[test]
fn webgl2_cli_draw_stages_preserve_clip_space_and_reflect_the_linked_sampler() {
    let dir = std::env::temp_dir().join(format!("slime-webgl2-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("fixture directory");
    fs::write(dir.join("draw.slime"), DRAW).expect("draw shader");
    let build = |out: &str, extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&dir)
            .args([
                "build",
                "draw.slime",
                "--lib",
                "--target",
                "web",
                "--json",
                "--out",
                out,
            ])
            .args(extra)
            .output()
            .expect("launch slime")
    };
    let default = build("default", &["--emit-shaders"]);
    assert!(default.status.success(), "{default:?}");
    let web = build("web", &["--emit-shaders", "--emit-glsl-es"]);
    assert!(web.status.success(), "{web:?}");
    let report =
        parse_json(std::str::from_utf8(&web.stdout).expect("CLI output")).expect("build JSON");
    let manifest = |out: &str| {
        let raw = fs::read_to_string(dir.join(out).join("draw.manifest.json")).expect("manifest");
        parse_json(&raw).expect("valid manifest JSON")
    };
    assert!(manifest("default").get("glsl_es").is_none());
    for ext in ["wgsl", "msl", "hlsl", "spv"] {
        let read =
            |folder: &str| fs::read(dir.join(folder).join(format!("draw.{ext}"))).expect("shader");
        assert_eq!(read("default"), read("web"));
    }
    let manifest = manifest("web");
    let gl = manifest.get("glsl_es").expect("GLSL ES metadata");
    assert_eq!(gl.get("version").and_then(JsonValue::as_u64), Some(300));
    assert_eq!(string(gl, "clip_space"), "preserve");
    let entries = array(gl, "entry_points");
    assert_eq!(entries.len(), 2);
    for entry in entries {
        let file = string(entry, "file");
        assert_eq!(string(entry, "entry"), "main");
        assert!(array(&report, "artifacts").iter().any(|v| {
            v.as_str()
                .is_some_and(|s| std::path::Path::new(s).ends_with(file))
        }));
        let path = dir.join("web").join(file);
        let src = fs::read_to_string(&path).expect("read reflected shader");
        assert!(src.starts_with("#version 300 es\n"), "{src}");
        assert!(src.contains("void main("), "{src}");
        let stage = match string(entry, "source_name") {
            "project" => {
                assert_eq!(string(entry, "stage"), "vertex");
                assert!(array(entry, "textures").is_empty());
                assert!(src.contains("gl_Position = "), "{src}");
                assert!(
                    !src.contains("gl_Position."),
                    "unexpected clip-space adjustment: {src}"
                );
                "vert"
            }
            "blit" => {
                assert_eq!(string(entry, "stage"), "fragment");
                let textures = array(entry, "textures");
                assert_eq!(textures.len(), 1);
                let binding = &textures[0];
                let name = string(binding, "name");
                assert!(src.contains(&format!("sampler2D {name};")), "{src}");
                assert!(src.contains(&format!("texture({name},")), "{src}");
                for (key, n) in [
                    ("group", 2),
                    ("binding", 3),
                    ("sampler_group", 1),
                    ("sampler_binding", 4),
                ] {
                    assert_eq!(binding.get(key).and_then(JsonValue::as_u64), Some(n));
                }
                "frag"
            }
            other => panic!("unknown entry {other}"),
        };
        // Independent GLSL validation when the Khronos tools are installed.
        match Command::new("glslangValidator")
            .args(["-S", stage])
            .arg(&path)
            .output()
        {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            result => {
                let result = result.expect("launch glslangValidator");
                assert!(result.status.success(), "{result:?}\n{src}");
            }
        }
    }
    let missing = build("missing", &["--emit-glsl-es"]);
    assert!(!missing.status.success());
    fs::remove_dir_all(dir).expect("cleanup WebGL fixture");
}

#[test]
fn slots_are_per_entry_and_fetch_only_textures_have_no_sampler() {
    let src = format!(
        r#"{DRAW}
@copy
struct Frame {{ tint: vec4, }}

@gpu(fragment)
pub fn read_pixel(@binding(2, 3) other: texture2d<f32>,
    @binding(0, 0) @uniform frame: Frame) -> @location(0) vec4 {{
    other.load(vec2i(1, 0), 0) * frame.tint
}}
"#
    );
    let mut bundle = compile(&src);
    let outputs = bundle
        .emit_glsl_es("draw")
        .expect("emit two fragment entries");
    assert_eq!(outputs.len(), 3);
    let entry = &bundle.manifest.glsl_es[2];
    assert_eq!(entry.source_name, "read_pixel");
    assert_eq!(entry.textures.len(), 1);
    let fetch = &entry.textures[0];
    assert_eq!((fetch.slot.group, fetch.slot.binding), (2, 3));
    assert!(fetch.sampler.is_none());
    assert!(outputs[2]
        .source
        .contains(&format!("texelFetch({}", fetch.name)));
    assert_eq!(entry.uniform_blocks.len(), 1);
    let block = &entry.uniform_blocks[0];
    assert_eq!((block.slot.group, block.slot.binding), (0, 0));
    assert!(outputs[2].source.contains(&block.name));
    let original = bundle.manifest.to_json();
    assert_eq!(
        outputs,
        bundle.emit_glsl_es("draw").expect("repeat translation")
    );
    assert_eq!(original, bundle.manifest.to_json());
}

#[test]
fn compute_only_and_ambiguous_samplers_do_not_publish_webgl_metadata() {
    let compute = r#"
@gpu(compute)
@workgroup_size(1)
fn fill(@builtin(global_invocation_id) gid: vec3u, @binding(0, 6) @storage(read_write) out: [u32]) {
    if gid.x == 0u32 && gid.y == 0u32 && gid.z == 0u32 { out[0u32] = 1u32 }
}
"#;
    let mut bundle = compile(compute);
    let error = bundle.emit_glsl_es("compute").expect_err("compute-only");
    assert!(error.message.contains("vertex or fragment"), "{error}");
    assert!(bundle.manifest.glsl_es.is_empty());
    let mut mixed = compile(&format!("{DRAW}{compute}"));
    assert_eq!(mixed.emit_glsl_es("mixed").expect("mixed module").len(), 2);
    assert_eq!(mixed.manifest.entry_points.len(), 3);
    let ambiguous = DRAW
        .replace(
            "edge: sampler",
            "edge: sampler, @binding(1, 5) second: sampler",
        )
        .replace(
            "tex.sample(edge, i.uv)",
            "tex.sample(edge, i.uv) + tex.sample(second, i.uv)",
        );
    let mut bundle = compile(&ambiguous);
    let error = bundle
        .emit_glsl_es("bad")
        .expect_err("multiple samplers per texture");
    assert_eq!(error.context.as_deref(), Some("blit"));
    assert!(bundle.manifest.glsl_es.is_empty());
}
