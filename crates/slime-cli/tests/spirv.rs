//! Vulkan binding and coordinate contracts from Slime source.
use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_lower::{compile_source, compile_to_gpu};
use slime_vm::gpu_oracle::{run_fragment, OracleValue};
use spirv::{Decoration, GLOp, Op, StorageClass};
use std::process::{Command, Stdio};
use std::{fs, io::Write};

fn ops(words: &[u32], op: Op) -> Vec<&[u32]> {
    let mut result = Vec::new();
    let mut rest = &words[5..];
    while let Some(header) = rest.first() {
        let (w, tail) = rest.split_at((header >> 16) as usize);
        if header & 0xffff == op as u32 {
            result.push(w);
        }
        rest = tail;
    }
    result
}

fn validate(bytes: &[u8], env: &str) {
    let mut validator = match Command::new("spirv-val")
        .args(["--target-env", env, "-"])
        .stdin(Stdio::piped())
        .spawn()
    {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        result => result.expect("launch spirv-val"),
    };
    validator
        .stdin
        .take()
        .expect("validator input")
        .write_all(bytes)
        .expect("write SPIR-V");
    assert!(validator.wait().expect("wait for validator").success());
}

#[test]
fn default_y_up_negates_only_position_y_for_positive_viewport() {
    let src = "@gpu(vertex) pub fn point(@location(0) p: vec4) -> @builtin(position) vec4 { p }";
    let module = compile_to_gpu("point", src).expect("vertex shader");
    let compile = |options| {
        compile_gpu_module(&module, &BackendLimits::default(), &options)
            .expect("compile vertex shader")
            .shaders
    };
    let up = compile(CompileOptions::default());
    let down = compile(CompileOptions {
        spv_adjust_coordinate_space: false,
        ..Default::default()
    });
    assert_eq!(up.msl, down.msl);
    assert_eq!(up.wgsl, down.wgsl);
    assert!(up.msl.contains("return pointOutput { p }"));
    let words = &up.spirv_words;
    let position = ops(words, Op::Decorate)
        .into_iter()
        .find(|w| w[2] == Decoration::BuiltIn as u32 && w[3] == spirv::BuiltIn::Position as u32)
        .expect("vertex position")[1];
    let y = ops(words, Op::Constant)
        .into_iter()
        .find(|w| w[3] == 1)
        .expect("lane one")[2];
    let field = ops(words, Op::AccessChain)[0];
    assert_eq!(&field[3..], &[position, y]);
    let load = ops(words, Op::Load)
        .into_iter()
        .find(|w| w[3] == field[2])
        .expect("load y");
    let neg = ops(words, Op::FNegate);
    assert_eq!(neg.len(), 1);
    assert_eq!(neg[0][3], load[2]);
    assert!(ops(words, Op::Store)
        .iter()
        .any(|w| w[1..] == [field[2], neg[0][2]]));
    assert!(ops(&down.spirv_words, Op::FNegate).is_empty());
    // Apply the emitted sign operations to an asymmetric CCW triangle.
    // Model both standard viewport transforms into top-left pixel coordinates.
    let triangle = [(-0.5, -0.25), (0.75, -0.5), (-0.125, 0.75)];
    let metal = triangle.map(|(x, y)| (320.0 * (1.0 + x), 240.0 * (1.0 - y)));
    let vulkan = |shader: &[u32]| {
        triangle.map(|(x, y)| {
            let clip_y = ops(shader, Op::FNegate).iter().fold(y, |value, _| -value);
            (320.0 * (1.0 + x), 240.0 * (1.0 + clip_y))
        })
    };
    let area = |[a, b, c]: [(f32, f32); 3]| (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
    let adjusted = vulkan(words);
    assert_eq!(adjusted, metal);
    assert!(area(adjusted) < 0.0);
    assert_eq!(area(vulkan(&down.spirv_words)), -area(metal));
    validate(&up.spirv_bytes(), "vulkan1.1");
    validate(&down.spirv_bytes(), "vulkan1.1");
}

const BLIT: &str = r#"
@gpu(fragment)
pub fn blit(@location(0) uv: vec2, @binding(2, 0) tex: texture2d<f32>,
    @binding(2, 1) s: sampler) -> @location(0) vec4 {
    tex.sample(s, uv)
}
"#;

#[test]
fn cli_combines_at_texture_binding_without_changing_other_backends() {
    let dir = std::env::temp_dir().join(format!("slime-spv-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("mkdir");
    fs::write(dir.join("blit.slime"), BLIT).expect("write shader");
    let build = |out: &str, extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&dir)
            .args([
                "build",
                "blit.slime",
                "--lib",
                "--target",
                "web",
                "--emit-shaders",
                "--out",
                out,
            ])
            .args(extra)
            .output()
            .expect("run slime")
    };
    for (out, flags) in [
        ("separate", &[][..]),
        ("combined", &["--spirv-combined-samplers", "--spirv-y-down"]),
    ] {
        let result = build(out, flags);
        assert!(result.status.success(), "{result:?}");
    }
    assert!(!build("invalid", &["--spirv-y-up", "--spirv-y-down"])
        .status
        .success());
    let read = |out: &str, extension: &str| {
        fs::read(dir.join(out).join(format!("blit.{extension}"))).expect("shader")
    };
    for ext in ["msl", "wgsl", "hlsl"] {
        assert_eq!(read("combined", ext), read("separate", ext));
    }
    let bytes = read("combined", "spv");
    validate(&bytes, "vulkan1.1");
    let (chunks, tail) = bytes.as_chunks::<4>();
    assert!(tail.is_empty());
    let words: Vec<_> = chunks.iter().copied().map(u32::from_le_bytes).collect();
    let descriptors: Vec<_> = ops(&words, Op::Variable)
        .into_iter()
        .filter(|w| w[3] == StorageClass::UniformConstant as u32)
        .collect();
    assert_eq!(descriptors.len(), 1);
    let descriptor = descriptors[0];
    let sampled = ops(&words, Op::TypeSampledImage)[0][1];
    assert!(ops(&words, Op::TypePointer)
        .iter()
        .any(|w| w[1] == descriptor[1] && w[3] == sampled));
    for (dec, value) in [(Decoration::DescriptorSet, 2), (Decoration::Binding, 0)] {
        assert!(ops(&words, Op::Decorate)
            .iter()
            .any(|w| w[1..] == [descriptor[2], dec as u32, value]));
    }
    assert!(ops(&words, Op::SampledImage).is_empty());
    assert_eq!(ops(&words, Op::ImageSampleImplicitLod).len(), 1);
    let manifest = String::from_utf8(read("combined", "manifest.json")).expect("manifest");
    assert!(manifest.contains(r#""spirv_combined_samplers":[{"group":2,"binding":0,"sampler_group":2,"sampler_binding":1}]"#));
    assert!(!String::from_utf8_lossy(&read("separate", "manifest.json"))
        .contains("spirv_combined_samplers"));
    fs::remove_dir_all(dir).expect("cleanup");
}

#[test]
fn helpers_gradients_fetches_depth_and_ambiguous_samplers() {
    let src = include_str!("../../../tools/slimefall/resources/typed.slime");
    let gpu = compile_to_gpu("typed", src).expect("lower resource fixture");
    let mut opts = CompileOptions {
        spv_combined_samplers: true,
        ..Default::default()
    };
    for (version, env) in [((1, 3), "vulkan1.1"), ((1, 5), "vulkan1.2")] {
        opts.spv_version = version;
        let bundle = compile_gpu_module(&gpu, &BackendLimits::default(), &opts).expect("compile");
        validate(&bundle.shaders.spirv_bytes(), env);
        assert_eq!(bundle.manifest.spirv_combined_samplers.len(), 2);
        let words = &bundle.shaders.spirv_words;
        for op in [
            Op::ImageFetch,
            Op::Image,
            Op::ImageSampleExplicitLod,
            Op::ImageSampleDrefExplicitLod,
        ] {
            assert!(!ops(words, op).is_empty(), "{op:?}");
        }
    }
    let ambiguous = BLIT
        .replace("s: sampler", "s: sampler, @binding(2, 2) other: sampler")
        .replace(
            "tex.sample(s, uv)",
            "tex.sample(s, uv) + tex.sample(other, uv)",
        );
    let gpu = compile_to_gpu("ambiguous", &ambiguous).expect("lower");
    let limits = BackendLimits::default();
    compile_gpu_module(&gpu, &limits, &CompileOptions::default()).expect("separate bindings");
    let err = compile_gpu_module(&gpu, &limits, &opts).expect_err("ambiguous physical descriptor");
    assert!(err.message.contains("multiple samplers"), "{err}");
}

#[test]
fn shader_math_reaches_all_backends_and_oracle() {
    let src = r#"
fn tone(t: f32) -> f32 {
    let a = pow(t, 2.2)
    let b = exp2(log2(t))
    fma(mix(a, b, t), smoothstep(0.0, 1.0, t), atan2(a, b))
}
@gpu(fragment)
pub fn shade(@location(0) c: vec4) -> @location(0) vec4 {
    fma(c, vec4(tone(c.x)), vec4(0.1))
}
"#;
    let gpu = compile_to_gpu("shade", src).expect("lower shader math");
    // M01 defaults to portable exact arithmetic. Native transcendental
    // instructions are only valid when the caller requests a tolerance.
    let compile = |options| {
        let shaders = compile_gpu_module(&gpu, &BackendLimits::default(), &options)
            .expect("compile math")
            .shaders;
        validate(&shaders.spirv_bytes(), "vulkan1.1");
        shaders
    };
    let exact = compile(CompileOptions::default());
    let exact_ops = ops(&exact.spirv_words, Op::ExtInst);
    for (op, helper) in [
        (GLOp::Pow, "slime_exact_pow"),
        (GLOp::Exp2, "slime_exact_exp2"),
        (GLOp::Log2, "slime_exact_log2"),
        (GLOp::Atan2, "slime_exact_atan2"),
        (GLOp::Fma, "slime_exact_fma"),
    ] {
        assert!(!exact_ops.iter().any(|w| w[4] == op as u32), "{op:?}");
        for source in [&exact.wgsl, &exact.msl, &exact.hlsl] {
            assert!(source.contains(helper), "missing {helper}");
        }
    }
    let shaders = compile(CompileOptions::default().with_within_ulps(4));
    for op in [
        GLOp::Pow,
        GLOp::Exp2,
        GLOp::Log2,
        GLOp::Atan2,
        GLOp::Fma,
        GLOp::SmoothStep,
        GLOp::FMix,
    ] {
        assert!(
            ops(&shaders.spirv_words, Op::ExtInst)
                .iter()
                .any(|w| w[4] == op as u32),
            "{op:?}"
        );
    }
    assert!(shaders.wgsl.contains("fma("));
    assert!(shaders.msl.contains("metal::fma("));
    assert!(shaders.hlsl.contains("mad("));
    let input = [1.0_f32, 0.5, 0.25, 0.0];
    let actual = run_fragment(
        &gpu,
        "shade",
        vec![OracleValue::vec_f32(&input)],
        &Default::default(),
    )
    .expect("run shader");
    let expected = input.map(|c| c.mul_add(1.0 + 1.0_f32.atan2(1.0), 0.1));
    assert_eq!(actual, Some(OracleValue::vec_f32(&expected)));
    for invalid in [
        "fn main() -> f32 { fma(1.0, 2.0, 3.0) }",
        "@gpu(fragment) fn bad() -> @location(0) f32 { fma(1.0, 2.0) }",
        "@gpu(fragment) fn bad() -> @location(0) f32 { fma(1.0, vec2(2.0), 3.0) }",
    ] {
        assert!(compile_source(invalid).is_err(), "{invalid}");
    }
}

#[test]
fn combined_descriptors_keep_distinct_entry_bindings() {
    let src = r#"
fn lookup(tex: texture2d<f32>, s: sampler, uv: vec2) -> vec4 { tex.sample(s, uv) }
@gpu(fragment)
fn day(@location(0) uv: vec2, @binding(0, 0) scene: texture2d<f32>,
       @binding(1, 0) edge: sampler) -> @location(0) vec4 { scene.sample(edge, uv) }
@gpu(fragment)
fn night(@location(0) uv: vec2, @binding(0, 0) other: texture2d<f32>,
         @binding(1, 1) repeat_tex: sampler) -> @location(0) vec4 { lookup(other, repeat_tex, uv) }
"#;
    let gpu = compile_to_gpu("aliased", src).expect("aliased fragment bindings");
    for (version, env) in [((1, 3), "vulkan1.1"), ((1, 5), "vulkan1.2")] {
        let opts = CompileOptions {
            spv_combined_samplers: true,
            spv_version: version,
            ..Default::default()
        };
        let bundle =
            compile_gpu_module(&gpu, &BackendLimits::default(), &opts).expect("combined samplers");
        validate(&bundle.shaders.spirv_bytes(), env);
        let pairs = &bundle.manifest.spirv_combined_samplers;
        assert_eq!(pairs.len(), 2);
        for (slot, entry) in [(0, "day"), (1, "night")] {
            let pair = pairs
                .iter()
                .find(|p| p.sampler_binding == slot)
                .expect("aliased pair");
            assert_eq!((pair.group, pair.binding, pair.sampler_group), (0, 0, 1));
            assert_eq!(pair.entries, [entry]);
        }
    }
}
